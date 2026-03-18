use std::io::{self, BufRead, BufReader, Write};
use std::net::TcpListener;

use crate::store::Store;

const INDEX_HTML: &str = include_str!("index.html");

pub fn listen(addr: &str, store: Store) -> io::Result<()> {
    let listener = TcpListener::bind(addr)?;
    eprintln!("[http] listening on {addr}");

    for stream in listener.incoming() {
        let stream = stream?;
        let store = store.clone();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(match stream.try_clone() {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("[http] error: {e}");
                    return;
                }
            });
            if let Err(e) = handle_request(&mut reader, &mut &stream, &store) {
                eprintln!("[http] error: {e:?}");
            }
        });
    }
    Ok(())
}

fn handle_request(
    reader: &mut impl BufRead,
    writer: &mut impl Write,
    store: &Store,
) -> io::Result<()> {
    let mut request_line = String::new();
    reader.read_line(&mut request_line)?;

    // Skip headers (we close after every response, so body is irrelevant)
    let mut header = String::new();
    loop {
        header.clear();
        reader.read_line(&mut header)?;
        if header.trim().is_empty() {
            break;
        }
    }

    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");

    if method.is_empty() || path.is_empty() {
        return respond(writer, 400, "text/plain", b"Bad Request");
    }

    match (method, path) {
        ("GET", "/") => respond(
            writer,
            200,
            "text/html; charset=utf-8",
            INDEX_HTML.as_bytes(),
        ),
        ("GET", "/api/emails") => {
            let emails = store.list();
            let mut json = String::from("[");
            for (i, e) in emails.iter().enumerate() {
                if i > 0 {
                    json.push(',');
                }
                json.push_str(&e.to_json());
            }
            json.push(']');
            respond(writer, 200, "application/json", json.as_bytes())
        }
        ("GET", p) if p.starts_with("/api/emails/") => match p[12..].parse::<u64>() {
            Ok(id) => match store.get(id) {
                Some(e) => respond(writer, 200, "application/json", e.to_json().as_bytes()),
                None => respond(writer, 404, "application/json", br#"{"error":"not found"}"#),
            },
            Err(_) => respond(
                writer,
                400,
                "application/json",
                br#"{"error":"invalid id"}"#,
            ),
        },
        ("DELETE", p) if p.starts_with("/api/emails/") => match p[12..].parse::<u64>() {
            Ok(id) if store.delete(id) => {
                respond(writer, 200, "application/json", br#"{"ok":true}"#)
            }
            Ok(_) => respond(writer, 404, "application/json", br#"{"error":"not found"}"#),
            Err(_) => respond(
                writer,
                400,
                "application/json",
                br#"{"error":"invalid id"}"#,
            ),
        },
        ("DELETE", "/api/emails") => {
            store.clear();
            respond(writer, 200, "application/json", br#"{"ok":true}"#)
        }
        _ => respond(writer, 404, "text/plain", b"Not Found"),
    }
}

fn respond(
    writer: &mut impl Write,
    status: u16,
    content_type: &str,
    body: &[u8],
) -> io::Result<()> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        _ => "Error",
    };
    write!(
        writer,
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    writer.write_all(body)?;
    writer.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;

    fn request(method: &str, path: &str, store: &Store) -> String {
        let input = format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\n\r\n");
        let mut reader = std::io::BufReader::new(input.as_bytes());
        let mut output = Vec::new();
        handle_request(&mut reader, &mut output, store).unwrap();
        String::from_utf8(output).unwrap()
    }

    fn status(resp: &str) -> u16 {
        resp.split_whitespace().nth(1).unwrap().parse().unwrap()
    }
    fn body(resp: &str) -> &str {
        resp.split("\r\n\r\n").nth(1).unwrap()
    }

    #[test]
    fn get_index() {
        let resp = request("GET", "/", &Store::new());
        assert_eq!(status(&resp), 200);
        assert!(body(&resp).contains("<!DOCTYPE html>"));
    }

    #[test]
    fn get_emails_empty() {
        let resp = request("GET", "/api/emails", &Store::new());
        assert_eq!(status(&resp), 200);
        assert_eq!(body(&resp), "[]");
    }

    #[test]
    fn get_emails_with_data() {
        let store = Store::new();
        store.add(
            "a@b.com".into(),
            vec!["c@d.com".into()],
            "Subject: Hi\n\nbody".into(),
        );
        let resp = request("GET", "/api/emails", &store);
        assert_eq!(status(&resp), 200);
        assert!(body(&resp).contains("a@b.com"));
    }

    #[test]
    fn get_email_by_id() {
        let store = Store::new();
        store.add("a@b.com".into(), vec![], "Subject: X\n\ntext".into());
        assert_eq!(status(&request("GET", "/api/emails/1", &store)), 200);
        assert_eq!(status(&request("GET", "/api/emails/999", &store)), 404);
        assert_eq!(status(&request("GET", "/api/emails/abc", &store)), 400);
    }

    #[test]
    fn delete_email_by_id() {
        let store = Store::new();
        store.add("a@b.com".into(), vec![], "".into());
        assert_eq!(status(&request("DELETE", "/api/emails/1", &store)), 200);
        assert_eq!(store.list().len(), 0);
        assert_eq!(status(&request("DELETE", "/api/emails/999", &store)), 404);
        assert_eq!(status(&request("DELETE", "/api/emails/abc", &store)), 400);
    }

    #[test]
    fn delete_all() {
        let store = Store::new();
        store.add("a@b.com".into(), vec![], "".into());
        store.add("x@y.com".into(), vec![], "".into());
        assert_eq!(status(&request("DELETE", "/api/emails", &store)), 200);
        assert_eq!(store.list().len(), 0);
    }

    #[test]
    fn not_found() {
        assert_eq!(status(&request("GET", "/nope", &Store::new())), 404);
        assert_eq!(status(&request("POST", "/api/emails", &Store::new())), 404);
    }

    #[test]
    fn bad_request() {
        let store = Store::new();
        let mut reader = std::io::BufReader::new("\r\n\r\n".as_bytes());
        let mut output = Vec::new();
        handle_request(&mut reader, &mut output, &store).unwrap();
        assert_eq!(status(&String::from_utf8(output).unwrap()), 400);
    }

    #[test]
    fn response_format() {
        let mut buf = Vec::new();
        respond(&mut buf, 200, "text/plain", b"OK").unwrap();
        let resp = String::from_utf8(buf).unwrap();
        assert!(resp.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(resp.contains("Content-Length: 2\r\n"));
        assert!(resp.contains("Connection: close\r\n"));
        assert!(resp.ends_with("\r\n\r\nOK"));
    }
}
