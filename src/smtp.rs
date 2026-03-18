use std::io::{self, BufRead, BufReader, Write};
use std::net::TcpListener;

use crate::store::Store;

const GREETING: &str = "220 smtp-server ready";
const OK: &str = "250 OK";
const DATA_START: &str = "354 Start mail input; end with <CRLF>.<CRLF>";
const BYE: &str = "221 Bye";
const ERR: &str = "500 Syntax error";

enum State {
    Greeting,
    Mail,
    Rcpt,
    Data,
}

struct Session {
    state: State,
    sender: String,
    recipients: Vec<String>,
    data: String,
}

fn starts_ci(s: &str, prefix: &str) -> bool {
    s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix)
}

fn strip_brackets(s: &str) -> &str {
    s.trim().trim_start_matches('<').trim_end_matches('>')
}

impl Session {
    fn new() -> Self {
        Self {
            state: State::Greeting,
            sender: String::new(),
            recipients: Vec::new(),
            data: String::new(),
        }
    }

    fn feed(&mut self, line: &str) -> Option<&'static str> {
        // QUIT accepted in any command state (RFC 5321)
        if !matches!(self.state, State::Data) && line.eq_ignore_ascii_case("QUIT") {
            return Some(BYE);
        }
        match self.state {
            State::Greeting => {
                if starts_ci(line, "HELO ") || starts_ci(line, "EHLO ") {
                    self.state = State::Mail;
                    Some(OK)
                } else {
                    Some(ERR)
                }
            }
            State::Mail => {
                if starts_ci(line, "MAIL FROM:") {
                    self.sender = strip_brackets(&line[10..]).to_string();
                    self.state = State::Rcpt;
                    Some(OK)
                } else {
                    Some(ERR)
                }
            }
            State::Rcpt => {
                if starts_ci(line, "RCPT TO:") {
                    self.recipients.push(strip_brackets(&line[8..]).to_string());
                    Some(OK)
                } else if !self.recipients.is_empty() && line.eq_ignore_ascii_case("DATA") {
                    self.state = State::Data;
                    Some(DATA_START)
                } else {
                    Some(ERR)
                }
            }
            State::Data => {
                if line == "." {
                    self.state = State::Mail;
                    Some(OK)
                } else {
                    if !self.data.is_empty() {
                        self.data.push('\n');
                    }
                    let actual = if line.starts_with("..") {
                        &line[1..]
                    } else {
                        line
                    };
                    self.data.push_str(actual);
                    None
                }
            }
        }
    }

    fn take_message(&mut self) -> (String, Vec<String>, String) {
        (
            std::mem::take(&mut self.sender),
            std::mem::take(&mut self.recipients),
            std::mem::take(&mut self.data),
        )
    }
}

fn handle_session(
    reader: &mut impl BufRead,
    writer: &mut impl Write,
    store: &Store,
) -> io::Result<()> {
    writeln!(writer, "{GREETING}\r")?;
    let mut session = Session::new();
    let mut line = String::new();

    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            break;
        }

        let trimmed = line.trim_end_matches(['\n', '\r']);
        let was_data = matches!(session.state, State::Data);

        if let Some(resp) = session.feed(trimmed) {
            writeln!(writer, "{resp}\r")?;
            if resp == BYE {
                break;
            }
        }

        if was_data && matches!(session.state, State::Mail) {
            let (from, to, data) = session.take_message();
            eprintln!("[smtp] received email from {from} to {to:?}");
            store.add(from, to, data);
        }
    }
    Ok(())
}

pub fn listen(addr: &str, store: Store) -> io::Result<()> {
    let listener = TcpListener::bind(addr)?;
    eprintln!("[smtp] listening on {addr}");

    for stream in listener.incoming() {
        let stream = stream?;
        let store = store.clone();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(match stream.try_clone() {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("[smtp] error: {e}");
                    return;
                }
            });
            if let Err(e) = handle_session(&mut reader, &mut &stream, &store) {
                eprintln!("[smtp] error: {e:?}");
            }
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;

    // --- helpers ---

    #[test]
    fn strip_brackets_cases() {
        assert_eq!(strip_brackets("<user@example.com>"), "user@example.com");
        assert_eq!(strip_brackets("user@example.com"), "user@example.com");
        assert_eq!(strip_brackets(""), "");
    }

    // --- Session state machine ---

    #[test]
    fn greeting_helo_ehlo() {
        let mut s = Session::new();
        assert_eq!(s.feed("HELO localhost"), Some(OK));
        assert!(matches!(s.state, State::Mail));

        let mut s = Session::new();
        assert_eq!(s.feed("ehlo localhost"), Some(OK));
    }

    #[test]
    fn greeting_invalid() {
        let mut s = Session::new();
        assert_eq!(s.feed("BOGUS"), Some(ERR));
        assert!(matches!(s.state, State::Greeting));
    }

    #[test]
    fn mail_from() {
        let mut s = Session::new();
        s.feed("HELO x");
        assert_eq!(s.feed("MAIL FROM:<a@b.com>"), Some(OK));
        assert_eq!(s.sender, "a@b.com");
        assert!(matches!(s.state, State::Rcpt));

        // case insensitive, no brackets
        let mut s = Session::new();
        s.feed("HELO x");
        assert_eq!(s.feed("mail from: a@b.com"), Some(OK));
        assert_eq!(s.sender, "a@b.com");
    }

    #[test]
    fn mail_invalid() {
        let mut s = Session::new();
        s.feed("HELO x");
        assert_eq!(s.feed("BOGUS"), Some(ERR));
        assert!(matches!(s.state, State::Mail));
    }

    #[test]
    fn rcpt_requires_recipient_before_data() {
        let mut s = Session::new();
        s.feed("HELO x");
        s.feed("MAIL FROM:<a@b.com>");
        // DATA before any RCPT is an error
        assert_eq!(s.feed("DATA"), Some(ERR));
        // RCPT then DATA works
        assert_eq!(s.feed("RCPT TO:<c@d.com>"), Some(OK));
        assert_eq!(s.feed("DATA"), Some(DATA_START));
    }

    #[test]
    fn rcpt_multiple() {
        let mut s = Session::new();
        s.feed("HELO x");
        s.feed("MAIL FROM:<a@b.com>");
        s.feed("RCPT TO:<c@d.com>");
        assert_eq!(s.feed("RCPT TO:<e@f.com>"), Some(OK));
        assert_eq!(s.recipients.len(), 2);
    }

    #[test]
    fn rcpt_invalid() {
        let mut s = Session::new();
        s.feed("HELO x");
        s.feed("MAIL FROM:<a@b.com>");
        assert_eq!(s.feed("BOGUS"), Some(ERR));
        assert!(matches!(s.state, State::Rcpt));
    }

    #[test]
    fn data_collection_and_dot_stuffing() {
        let mut s = Session::new();
        s.feed("HELO x");
        s.feed("MAIL FROM:<a@b.com>");
        s.feed("RCPT TO:<c@d.com>");
        s.feed("DATA");
        assert_eq!(s.feed("Hello world"), None);
        assert_eq!(s.feed("..leading dot"), None);
        assert_eq!(s.data, "Hello world\n.leading dot");
    }

    #[test]
    fn data_end_dot() {
        let mut s = Session::new();
        s.feed("HELO x");
        s.feed("MAIL FROM:<a@b.com>");
        s.feed("RCPT TO:<c@d.com>");
        s.feed("DATA");
        s.feed("body");
        assert_eq!(s.feed("."), Some(OK));
        assert!(matches!(s.state, State::Mail));
    }

    #[test]
    fn second_message() {
        let mut s = Session::new();
        s.feed("HELO x");
        s.feed("MAIL FROM:<a@b.com>");
        s.feed("RCPT TO:<c@d.com>");
        s.feed("DATA");
        s.feed(".");

        assert_eq!(s.feed("MAIL FROM:<x@y.com>"), Some(OK));
        assert_eq!(s.sender, "x@y.com");
        assert!(matches!(s.state, State::Rcpt));
    }

    #[test]
    fn quit() {
        let mut s = Session::new();
        s.feed("HELO x");
        s.feed("MAIL FROM:<a@b.com>");
        s.feed("RCPT TO:<c@d.com>");
        s.feed("DATA");
        s.feed(".");
        assert_eq!(s.feed("QUIT"), Some(BYE));
    }

    #[test]
    fn quit_early() {
        let mut s = Session::new();
        assert_eq!(s.feed("QUIT"), Some(BYE));
    }

    #[test]
    fn after_data_invalid() {
        let mut s = Session::new();
        s.feed("HELO x");
        s.feed("MAIL FROM:<a@b.com>");
        s.feed("RCPT TO:<c@d.com>");
        s.feed("DATA");
        s.feed(".");
        assert_eq!(s.feed("BOGUS"), Some(ERR));
        assert!(matches!(s.state, State::Mail));
    }

    #[test]
    fn take_message_returns_and_clears() {
        let mut s = Session::new();
        s.feed("HELO x");
        s.feed("MAIL FROM:<a@b.com>");
        s.feed("RCPT TO:<c@d.com>");
        s.feed("DATA");
        s.feed("line1");
        s.feed("line2");
        s.feed(".");
        let (from, to, data) = s.take_message();
        assert_eq!(from, "a@b.com");
        assert_eq!(to, vec!["c@d.com"]);
        assert_eq!(data, "line1\nline2");
        assert!(s.sender.is_empty());
        assert!(s.recipients.is_empty());
        assert!(s.data.is_empty());
    }

    // --- full session ---

    fn run_session(input: &str) -> (String, Store) {
        let store = Store::new();
        let mut reader = std::io::BufReader::new(input.as_bytes());
        let mut output = Vec::new();
        handle_session(&mut reader, &mut output, &store).unwrap();
        (String::from_utf8(output).unwrap(), store)
    }

    #[test]
    fn session_single_message() {
        let (output, store) = run_session(
            "HELO localhost\r\nMAIL FROM:<test@example.com>\r\nRCPT TO:<admin@localhost>\r\n\
             DATA\r\nSubject: Test\r\n\r\nHello!\r\n.\r\nQUIT\r\n",
        );
        assert!(output.contains("220") && output.contains("250") && output.contains("221"));
        let emails = store.list();
        assert_eq!(emails.len(), 1);
        assert_eq!(emails[0].from, "test@example.com");
        assert_eq!(emails[0].subject, "Test");
    }

    #[test]
    fn session_two_messages() {
        let (_, store) = run_session(
            "EHLO x\r\nMAIL FROM:<a@b.com>\r\nRCPT TO:<c@d.com>\r\nDATA\r\nSubject: First\r\n\r\nBody 1\r\n.\r\n\
             MAIL FROM:<x@y.com>\r\nRCPT TO:<z@w.com>\r\nDATA\r\nSubject: Second\r\n\r\nBody 2\r\n.\r\nQUIT\r\n",
        );
        let emails = store.list();
        assert_eq!(emails.len(), 2);
        assert_eq!(emails[0].subject, "First");
        assert_eq!(emails[1].subject, "Second");
    }

    #[test]
    fn session_client_disconnect() {
        let (output, store) = run_session("HELO localhost\r\nMAIL FROM:<a@b.com>\r\n");
        assert!(output.contains("220") && output.contains("250"));
        assert_eq!(store.list().len(), 0);
    }

    #[test]
    fn session_syntax_error_recovery() {
        let (output, store) = run_session(
            "BOGUS\r\nHELO x\r\nMAIL FROM:<a@b.com>\r\nRCPT TO:<c@d.com>\r\nDATA\r\nbody\r\n.\r\nQUIT\r\n",
        );
        assert!(output.contains("500"));
        assert_eq!(store.list().len(), 1);
    }

    #[test]
    fn session_multiple_recipients() {
        let (_, store) = run_session(
            "HELO x\r\nMAIL FROM:<a@b.com>\r\nRCPT TO:<c@d.com>\r\nRCPT TO:<e@f.com>\r\nRCPT TO:<g@h.com>\r\n\
             DATA\r\nSubject: Multi\r\n\r\nbody\r\n.\r\nQUIT\r\n",
        );
        assert_eq!(store.list()[0].to, vec!["c@d.com", "e@f.com", "g@h.com"]);
    }
}
