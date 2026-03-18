use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command};
use std::time::Duration;

struct Server {
    child: Child,
    smtp_port: u16,
    http_port: u16,
}

impl Server {
    fn start() -> Self {
        let smtp_port = 19025;
        let http_port = 19080;

        let mut child = Command::new(env!("CARGO_BIN_EXE_smtp-server"))
            .env("SMTP_ADDR", format!("127.0.0.1:{}", smtp_port))
            .env("HTTP_ADDR", format!("127.0.0.1:{}", http_port))
            .spawn()
            .expect("failed to start server");

        for _ in 0..50 {
            if TcpStream::connect(format!("127.0.0.1:{}", smtp_port)).is_ok() {
                return Self {
                    child,
                    smtp_port,
                    http_port,
                };
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        child.kill().ok();
        child.wait().ok();
        panic!("server did not start in time");
    }

    fn smtp_send(&self, from: &str, to: &[&str], subject: &str, body: &str) -> String {
        let mut stream =
            TcpStream::connect(format!("127.0.0.1:{}", self.smtp_port)).expect("connect smtp");
        stream.set_read_timeout(Some(Duration::from_secs(2))).ok();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut response = String::new();
        let mut line = String::new();

        // Read greeting
        reader.read_line(&mut line).unwrap();
        response.push_str(&line);

        // Helper: send command and read response
        fn send_cmd(
            stream: &mut TcpStream,
            reader: &mut BufReader<TcpStream>,
            response: &mut String,
            line: &mut String,
            cmd: &str,
        ) {
            stream.write_all(cmd.as_bytes()).unwrap();
            stream.write_all(b"\r\n").unwrap();
            line.clear();
            reader.read_line(line).unwrap();
            response.push_str(line);
        }

        send_cmd(
            &mut stream,
            &mut reader,
            &mut response,
            &mut line,
            "EHLO localhost",
        );
        send_cmd(
            &mut stream,
            &mut reader,
            &mut response,
            &mut line,
            &format!("MAIL FROM:<{}>", from),
        );
        for recipient in to {
            send_cmd(
                &mut stream,
                &mut reader,
                &mut response,
                &mut line,
                &format!("RCPT TO:<{}>", recipient),
            );
        }
        send_cmd(&mut stream, &mut reader, &mut response, &mut line, "DATA");

        // Send headers + body
        let data = format!("Subject: {}\r\n\r\n{}\r\n.\r\n", subject, body);
        stream.write_all(data.as_bytes()).unwrap();
        line.clear();
        reader.read_line(&mut line).unwrap();
        response.push_str(&line);

        send_cmd(&mut stream, &mut reader, &mut response, &mut line, "QUIT");

        response
    }

    fn http_request(&self, method: &str, path: &str) -> (u16, String) {
        let mut stream =
            TcpStream::connect(format!("127.0.0.1:{}", self.http_port)).expect("connect http");
        stream.set_read_timeout(Some(Duration::from_secs(2))).ok();

        let request = format!("{} {} HTTP/1.1\r\nHost: localhost\r\n\r\n", method, path);
        stream.write_all(request.as_bytes()).unwrap();
        stream.shutdown(std::net::Shutdown::Write).ok();

        let mut buf = String::new();
        stream.read_to_string(&mut buf).ok();

        let status = buf
            .split_whitespace()
            .nth(1)
            .unwrap_or("0")
            .parse()
            .unwrap_or(0);
        let body = buf.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
        (status, body)
    }

    fn http_get(&self, path: &str) -> (u16, String) {
        self.http_request("GET", path)
    }

    fn http_delete(&self, path: &str) -> (u16, String) {
        self.http_request("DELETE", path)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.child.kill().ok();
        self.child.wait().ok();
    }
}

#[test]
fn full_round_trip() {
    let server = Server::start();

    // Inbox starts empty
    let (status, body) = server.http_get("/api/emails");
    assert_eq!(status, 200);
    assert_eq!(body, "[]");

    // Send an email via SMTP
    let smtp_output = server.smtp_send(
        "alice@example.com",
        &["bob@example.com"],
        "Integration Test",
        "This is the body.",
    );
    assert!(smtp_output.contains("220"));
    assert!(smtp_output.contains("250"));
    assert!(smtp_output.contains("221"));

    // Verify via HTTP API
    let (status, body) = server.http_get("/api/emails");
    assert_eq!(status, 200);
    assert!(body.contains("alice@example.com"));
    assert!(body.contains("bob@example.com"));
    assert!(body.contains("Integration Test"));
    assert!(body.contains("This is the body."));

    // Fetch single email
    let (status, body) = server.http_get("/api/emails/1");
    assert_eq!(status, 200);
    assert!(body.contains("alice@example.com"));

    // Send a second email
    server.smtp_send(
        "charlie@example.com",
        &["dave@example.com", "eve@example.com"],
        "Second Email",
        "Multiple recipients.",
    );

    let (status, body) = server.http_get("/api/emails");
    assert_eq!(status, 200);
    assert!(body.contains("charlie@example.com"));
    assert!(body.contains("dave@example.com"));
    assert!(body.contains("eve@example.com"));

    // Delete first email
    let (status, _) = server.http_delete("/api/emails/1");
    assert_eq!(status, 200);

    let (_, body) = server.http_get("/api/emails");
    assert!(!body.contains("alice@example.com"));
    assert!(body.contains("charlie@example.com"));

    // Delete nonexistent
    let (status, _) = server.http_delete("/api/emails/999");
    assert_eq!(status, 404);

    // Clear all
    let (status, _) = server.http_delete("/api/emails");
    assert_eq!(status, 200);

    let (_, body) = server.http_get("/api/emails");
    assert_eq!(body, "[]");

    // HTML page
    let (status, body) = server.http_get("/");
    assert_eq!(status, 200);
    assert!(body.contains("<!DOCTYPE html>"));

    // 404
    let (status, _) = server.http_get("/nonexistent");
    assert_eq!(status, 404);
}
