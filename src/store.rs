use std::fmt::Write;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

#[derive(Clone)]
pub struct Email {
    pub id: u64,
    pub from: String,
    pub to: Vec<String>,
    pub subject: String,
    pub content_type: String,
    pub body: String,
    pub received_at: u64,
}

impl Email {
    pub fn to_json(&self) -> String {
        let to_json: Vec<String> = self
            .to
            .iter()
            .map(|t| format!("\"{}\"", json_escape(t)))
            .collect();
        format!(
            r#"{{"id":{},"from":"{}","to":[{}],"subject":"{}","content_type":"{}","body":"{}","received_at":{}}}"#,
            self.id,
            json_escape(&self.from),
            to_json.join(","),
            json_escape(&self.subject),
            json_escape(&self.content_type),
            json_escape(&self.body),
            self.received_at,
        )
    }
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

#[derive(Clone)]
pub struct Store {
    inner: Arc<Mutex<StoreInner>>,
}

struct StoreInner {
    emails: Vec<Email>,
    next_id: u64,
}

impl Store {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(StoreInner {
                emails: Vec::new(),
                next_id: 1,
            })),
        }
    }

    pub fn add(&self, from: String, to: Vec<String>, data: String) {
        let subject = extract_header(&data, "subject").unwrap_or("").to_string();
        let top_ct = extract_header(&data, "content-type").unwrap_or("text/plain");
        let top_enc = extract_header(&data, "content-transfer-encoding").unwrap_or("");
        let raw_body = extract_body(&data);
        let (content_type, body) = resolve_body(top_ct, top_enc, raw_body);

        let received_at = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);

        let mut inner = self.inner.lock().unwrap();
        let id = inner.next_id;
        inner.next_id += 1;
        inner.emails.push(Email {
            id,
            from,
            to,
            subject,
            content_type,
            body,
            received_at,
        });
    }

    pub fn list(&self) -> Vec<Email> {
        self.inner.lock().unwrap().emails.clone()
    }

    pub fn get(&self, id: u64) -> Option<Email> {
        self.inner
            .lock()
            .unwrap()
            .emails
            .iter()
            .find(|e| e.id == id)
            .cloned()
    }

    pub fn delete(&self, id: u64) -> bool {
        let mut inner = self.inner.lock().unwrap();
        let before = inner.emails.len();
        inner.emails.retain(|e| e.id != id);
        inner.emails.len() < before
    }

    pub fn clear(&self) {
        self.inner.lock().unwrap().emails.clear();
    }
}

// --- header/body extraction (zero-alloc) ---

fn extract_header<'a>(data: &'a str, name: &str) -> Option<&'a str> {
    for line in data.lines() {
        if line.is_empty() {
            break;
        }
        if line.len() > name.len()
            && line.as_bytes()[name.len()] == b':'
            && line[..name.len()].eq_ignore_ascii_case(name)
        {
            return Some(line[name.len() + 1..].trim());
        }
    }
    None
}

fn extract_body(data: &str) -> &str {
    if let Some(pos) = data.find("\n\n") {
        &data[pos + 2..]
    } else if let Some(pos) = data.find("\r\n\r\n") {
        &data[pos + 4..]
    } else {
        data
    }
}

// --- MIME ---

fn resolve_body(content_type: &str, encoding: &str, raw_body: &str) -> (String, String) {
    if content_type.to_ascii_lowercase().contains("multipart/") {
        if let Some(boundary) = extract_boundary(content_type) {
            let parts = parse_multipart(raw_body, &boundary);
            let best = parts
                .iter()
                .find(|p| p.0.contains("text/html"))
                .or_else(|| parts.iter().find(|p| p.0.contains("text/plain")))
                .or(parts.first());
            if let Some((ct, body)) = best {
                return (ct.clone(), body.clone());
            }
        }
        ("text/plain".into(), raw_body.into())
    } else {
        let ct = content_type.to_ascii_lowercase();
        let ct = ct.split(';').next().unwrap().trim().to_string();
        (ct, decode_transfer(raw_body, encoding))
    }
}

fn extract_boundary(ct: &str) -> Option<String> {
    let lower = ct.to_ascii_lowercase();
    let idx = lower.find("boundary=")?;
    let after = &ct[idx + 9..];
    if let Some(stripped) = after.strip_prefix('"') {
        let end = stripped.find('"')?;
        Some(stripped[..end].to_string())
    } else {
        let end = after
            .find(|c: char| c.is_whitespace() || c == ';')
            .unwrap_or(after.len());
        Some(after[..end].to_string())
    }
}

/// Returns Vec of (content_type, decoded_body) pairs.
fn parse_multipart(body: &str, boundary: &str) -> Vec<(String, String)> {
    let delim = format!("--{boundary}");
    let end_delim = format!("--{boundary}--");
    let mut parts = Vec::new();
    let mut in_part = false;
    let mut part_lines: Vec<&str> = Vec::new();

    for line in body.lines() {
        if line.starts_with(end_delim.as_str()) {
            if in_part {
                parts.push(decode_part(&part_lines));
            }
            break;
        } else if line.starts_with(delim.as_str()) {
            if in_part {
                parts.push(decode_part(&part_lines));
            }
            in_part = true;
            part_lines.clear();
        } else if in_part {
            part_lines.push(line);
        }
    }
    parts
}

fn decode_part(lines: &[&str]) -> (String, String) {
    let mut ct = "text/plain";
    let mut enc = "";
    let mut body_start = 0;

    for (i, line) in lines.iter().enumerate() {
        if line.is_empty() {
            body_start = i + 1;
            break;
        }
        if line.len() > 13 && line[..13].eq_ignore_ascii_case("content-type:") {
            ct = line[13..].trim();
        } else if line.len() > 26 && line[..26].eq_ignore_ascii_case("content-transfer-encoding:") {
            enc = line[26..].trim();
        }
    }

    let simple_ct = ct.split(';').next().unwrap().trim().to_ascii_lowercase();
    let body = decode_transfer(&lines[body_start..].join("\n"), enc);
    (simple_ct, body)
}

// --- transfer encoding ---

fn decode_transfer(text: &str, encoding: &str) -> String {
    let enc = encoding.trim();
    if enc.eq_ignore_ascii_case("quoted-printable") {
        decode_qp(text)
    } else if enc.eq_ignore_ascii_case("base64") {
        decode_base64(text)
    } else {
        text.to_string()
    }
}

fn decode_qp(input: &str) -> String {
    let mut out = Vec::with_capacity(input.len());
    let b = input.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'=' {
            out.push(b[i]);
            i += 1;
            continue;
        }
        if b.get(i + 1) == Some(&b'\n') {
            i += 2;
        } else if b.get(i + 1..i + 3) == Some(b"\r\n") {
            i += 3;
        } else if let (Some(&hi), Some(&lo)) = (b.get(i + 1), b.get(i + 2)) {
            if let (Some(h), Some(l)) = (hex(hi), hex(lo)) {
                out.push((h << 4) | l);
                i += 3;
            } else {
                out.push(b[i]);
                i += 1;
            }
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'A'..=b'F' => Some(b - b'A' + 10),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    }
}

fn decode_base64(input: &str) -> String {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf: u32 = 0;
    let mut bits: u32 = 0;
    for b in input.bytes() {
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => continue,
        };
        buf = (buf << 6) | val as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
            buf &= (1 << bits) - 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    // --- json_escape ---

    #[test]
    fn escape_plain_text() {
        assert_eq!(json_escape("hello"), "hello");
    }

    #[test]
    fn escape_special_chars() {
        assert_eq!(
            json_escape("a\"\\\n\r\t\x02b"),
            "a\\\"\\\\\\n\\r\\t\\u0002b"
        );
    }

    // --- Email::to_json ---

    #[test]
    fn email_to_json() {
        let email = Email {
            id: 1,
            from: "a@b.com".into(),
            to: vec!["c@d.com".into(), "e@f.com".into()],
            subject: "say \"hi\"".into(),
            content_type: "text/html".into(),
            body: "line1\nline2".into(),
            received_at: 1000,
        };
        let json = email.to_json();
        assert!(json.contains(r#""id":1"#));
        assert!(json.contains(r#""from":"a@b.com""#));
        assert!(json.contains(r#""to":["c@d.com","e@f.com"]"#));
        assert!(json.contains(r#""subject":"say \"hi\"""#));
        assert!(json.contains(r#""content_type":"text/html""#));
        assert!(json.contains(r#""body":"line1\nline2""#));
        assert!(json.contains(r#""received_at":1000"#));
    }

    // --- extract_header ---

    #[test]
    fn header_found() {
        let data = "Subject: Hello World\nFrom: a@b.com\n\nbody";
        assert_eq!(extract_header(data, "subject"), Some("Hello World"));
        assert_eq!(extract_header(data, "from"), Some("a@b.com"));
    }

    #[test]
    fn header_case_insensitive() {
        let data = "Content-Type: text/html\n\nbody";
        assert_eq!(extract_header(data, "content-type"), Some("text/html"));
        assert_eq!(extract_header(data, "Content-Type"), Some("text/html"));
    }

    #[test]
    fn header_not_found() {
        assert_eq!(extract_header("From: a@b.com\n\nbody", "subject"), None);
    }

    #[test]
    fn header_stops_at_blank_line() {
        assert_eq!(
            extract_header("From: a@b.com\n\nSubject: in body", "subject"),
            None
        );
    }

    #[test]
    fn header_empty() {
        assert_eq!(extract_header("", "subject"), None);
    }

    #[test]
    fn header_no_blank_line() {
        assert_eq!(extract_header("Subject: Test", "subject"), Some("Test"));
    }

    // --- extract_body ---

    #[test]
    fn body_lf() {
        assert_eq!(extract_body("Subject: Test\n\nHello body"), "Hello body");
    }

    #[test]
    fn body_crlf() {
        assert_eq!(
            extract_body("Subject: Test\r\n\r\nHello body"),
            "Hello body"
        );
    }

    #[test]
    fn body_no_blank_line() {
        assert_eq!(extract_body("just raw text"), "just raw text");
    }

    // --- Store ---

    #[test]
    fn store_add_and_list() {
        let store = Store::new();
        store.add(
            "a@b.com".into(),
            vec!["c@d.com".into()],
            "Subject: Hi\n\nHello".into(),
        );
        let emails = store.list();
        assert_eq!(emails.len(), 1);
        assert_eq!(emails[0].id, 1);
        assert_eq!(emails[0].from, "a@b.com");
        assert_eq!(emails[0].subject, "Hi");
        assert_eq!(emails[0].content_type, "text/plain");
        assert_eq!(emails[0].body, "Hello");
        assert!(emails[0].received_at > 0);
    }

    #[test]
    fn store_html_content_type() {
        let store = Store::new();
        store.add(
            "a@b.com".into(),
            vec![],
            "Content-Type: text/html\nSubject: HTML\n\n<h1>Hi</h1>".into(),
        );
        let email = store.get(1).unwrap();
        assert_eq!(email.content_type, "text/html");
        assert_eq!(email.body, "<h1>Hi</h1>");
    }

    #[test]
    fn store_default_content_type() {
        let store = Store::new();
        store.add("a@b.com".into(), vec![], "Subject: Plain\n\ntext".into());
        assert_eq!(store.get(1).unwrap().content_type, "text/plain");
    }

    #[test]
    fn store_increments_ids() {
        let store = Store::new();
        store.add("a@b.com".into(), vec![], "".into());
        store.add("x@y.com".into(), vec![], "".into());
        let emails = store.list();
        assert_eq!(emails[0].id, 1);
        assert_eq!(emails[1].id, 2);
    }

    #[test]
    fn store_get_not_found() {
        assert!(Store::new().get(999).is_none());
    }

    #[test]
    fn store_delete() {
        let store = Store::new();
        store.add("a@b.com".into(), vec![], "".into());
        assert!(store.delete(1));
        assert!(!store.delete(999));
        assert_eq!(store.list().len(), 0);
    }

    #[test]
    fn store_clear() {
        let store = Store::new();
        store.add("a@b.com".into(), vec![], "".into());
        store.add("x@y.com".into(), vec![], "".into());
        store.clear();
        assert_eq!(store.list().len(), 0);
    }

    #[test]
    fn store_clone_shares_state() {
        let store = Store::new();
        let store2 = store.clone();
        store.add("a@b.com".into(), vec![], "".into());
        assert_eq!(store2.list().len(), 1);
    }

    // --- MIME ---

    #[test]
    fn boundary_quoted() {
        assert_eq!(
            extract_boundary(r#"multipart/alternative; boundary="---=_P""#),
            Some("---=_P".into())
        );
    }

    #[test]
    fn boundary_unquoted() {
        assert_eq!(
            extract_boundary("multipart/alternative; boundary=---=_P"),
            Some("---=_P".into())
        );
    }

    #[test]
    fn boundary_missing() {
        assert_eq!(extract_boundary("text/plain"), None);
    }

    #[test]
    fn multipart_prefers_html() {
        let ct = r#"multipart/alternative; boundary="B""#;
        let body = "--B\nContent-Type: text/plain\n\nplain\n--B\nContent-Type: text/html\n\n<b>html</b>\n--B--";
        let (rct, rbody) = resolve_body(ct, "", body);
        assert_eq!(rct, "text/html");
        assert_eq!(rbody, "<b>html</b>");
    }

    #[test]
    fn multipart_falls_back_to_plain() {
        let ct = r#"multipart/alternative; boundary="B""#;
        let body = "--B\nContent-Type: text/plain\n\njust plain\n--B--";
        let (rct, rbody) = resolve_body(ct, "", body);
        assert_eq!(rct, "text/plain");
        assert_eq!(rbody, "just plain");
    }

    #[test]
    fn non_multipart_strips_params() {
        let (ct, body) = resolve_body("text/html; charset=utf-8", "", "<p>hi</p>");
        assert_eq!(ct, "text/html");
        assert_eq!(body, "<p>hi</p>");
    }

    #[test]
    fn multipart_with_qp() {
        let ct = r#"multipart/alternative; boundary="B""#;
        let body = "--B\nContent-Type: text/html\nContent-Transfer-Encoding: quoted-printable\n\n<p>caf=C3=A9</p>\n--B--";
        let (_, rbody) = resolve_body(ct, "", body);
        assert_eq!(rbody, "<p>caf\u{00e9}</p>");
    }

    #[test]
    fn multipart_with_base64() {
        let ct = r#"multipart/alternative; boundary="B""#;
        let body = "--B\nContent-Type: text/plain\nContent-Transfer-Encoding: base64\n\nSGVsbG8gV29ybGQ=\n--B--";
        let (_, rbody) = resolve_body(ct, "", body);
        assert_eq!(rbody, "Hello World");
    }

    #[test]
    fn non_multipart_qp() {
        let (ct, body) = resolve_body(
            "text/html; charset=utf-8",
            "quoted-printable",
            "<p>caf=C3=A9</p>",
        );
        assert_eq!(ct, "text/html");
        assert_eq!(body, "<p>caf\u{00e9}</p>");
    }

    #[test]
    fn store_multipart_email() {
        let store = Store::new();
        let data = "Subject: Test\nContent-Type: multipart/alternative; boundary=\"B\"\n\n--B\nContent-Type: text/plain\n\nplain\n--B\nContent-Type: text/html\n\n<b>html</b>\n--B--";
        store.add("a@b.com".into(), vec!["c@d.com".into()], data.into());
        let email = store.get(1).unwrap();
        assert_eq!(email.content_type, "text/html");
        assert_eq!(email.body, "<b>html</b>");
        assert_eq!(email.subject, "Test");
    }

    // --- quoted-printable ---

    #[test]
    fn qp_passthrough() {
        assert_eq!(decode_qp("hello"), "hello");
    }

    #[test]
    fn qp_hex() {
        assert_eq!(decode_qp("=C3=A9"), "\u{00e9}");
    }

    #[test]
    fn qp_soft_breaks() {
        assert_eq!(decode_qp("hel=\nlo"), "hello");
        assert_eq!(decode_qp("hel=\r\nlo"), "hello");
    }

    #[test]
    fn qp_invalid() {
        assert_eq!(decode_qp("=ZZ"), "=ZZ");
    }

    #[test]
    fn qp_trailing() {
        assert_eq!(decode_qp("test="), "test=");
    }

    // --- base64 ---

    #[test]
    fn base64() {
        assert_eq!(decode_base64("SGVsbG8="), "Hello");
        assert_eq!(decode_base64("SGVs\nbG8="), "Hello");
        assert_eq!(decode_base64("SGVsbG8"), "Hello");
    }
}
