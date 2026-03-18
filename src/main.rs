mod http;
mod smtp;
mod store;

use std::net::TcpListener;

use std::io;

fn main() -> io::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() == 2 && (args[1] == "-V" || args[1] == "--version") {
        println!("smtp-server {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }

    let smtp_addr = std::env::var("SMTP_ADDR").unwrap_or_else(|_| "127.0.0.1:2525".into());
    let http_addr = std::env::var("HTTP_ADDR").unwrap_or_else(|_| find_available_addr(10000));
    let store = store::Store::new();

    let s = store.clone();
    let a = smtp_addr.clone();
    let smtp_thread = std::thread::spawn(move || smtp::listen(&a, s));

    let s = store.clone();
    let a = http_addr.clone();
    let http_thread = std::thread::spawn(move || http::listen(&a, s));

    eprintln!("smtp-server running\n  SMTP: {smtp_addr}\n  HTTP: http://{http_addr}");

    smtp_thread.join().expect("smtp thread panicked")?;
    http_thread.join().expect("http thread panicked")?;
    Ok(())
}

fn find_available_addr(start_port: u16) -> String {
    for port in start_port..=u16::MAX {
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return format!("127.0.0.1:{port}");
        }
    }
    "127.0.0.1:0".to_string()
}
