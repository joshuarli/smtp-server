# smtp-server

Minimal SMTP + HTTP server for local development. Captures emails sent to its SMTP port and displays them in a browser inbox.

## Architecture

```
main.rs
  |
  +-- smtp::listen()    thread 1: accepts SMTP connections
  |     \-- Session     state machine per connection
  |
  +-- http::listen()    thread 2: accepts HTTP connections
  |     \-- index.html  embedded inbox UI (include_str!)
  |
  +-- store::Store      shared via Arc<Mutex<>>, cloned to both threads
```

`main` creates a `Store`, clones it into two threads (SMTP and HTTP), and blocks on both. Each listener spawns a thread per connection. There is no async runtime.

## Modules

### `main.rs`
Entry point. Reads `SMTP_ADDR` and `HTTP_ADDR` from env (defaults: `127.0.0.1:2525`, `127.0.0.1:10000`). HTTP port auto-increments if taken. Spawns SMTP and HTTP listener threads.

### `smtp.rs`
SMTP protocol implementation over raw TCP.

- **`Session`** -- state machine with 4 states: `Greeting -> Mail -> Rcpt -> Data` (cycles back to `Mail` after DATA). QUIT accepted from any command state per RFC 5321. Each `feed(line)` call transitions state and returns an optional response string.
- **`handle_session(reader, writer, store)`** -- drives the session loop over generic `BufRead`/`Write` (testable without TCP).
- **`listen(addr, store)`** -- binds `TcpListener`, spawns a thread per connection.

Supports HELO/EHLO (case-insensitive), bracket stripping on addresses, dot-stuffing in DATA, multiple messages per session.

### `http.rs`
Minimal HTTP/1.1 server from std. No framework.

- **`handle_request(reader, writer, store)`** -- parses request line and headers, routes to handler. Generic over `BufRead`/`Write` for testability.
- **Routes:**
  - `GET /` -- serves embedded `index.html`
  - `GET /api/emails` -- JSON array of all emails
  - `GET /api/emails/:id` -- single email JSON
  - `DELETE /api/emails/:id` -- delete one email
  - `DELETE /api/emails` -- clear all

### `store.rs`
Thread-safe in-memory email store.

- **`Store`** -- `Arc<Mutex<StoreInner>>`, cloneable handle. Methods: `add`, `list`, `get`, `delete`, `clear`.
- **`Store::add`** -- parses raw email data: extracts headers (case-insensitive), separates body, resolves MIME multipart (prefers HTML part), decodes quoted-printable and base64 transfer encodings.
- **`Email`** -- stored struct with `id`, `from`, `to`, `subject`, `content_type`, `body`, `received_at`. Has `to_json()` for hand-rolled JSON serialization.
- **MIME handling:** `resolve_body` detects `multipart/*`, extracts boundary, calls `parse_multipart` to split into parts, picks best part (text/html > text/plain), decodes per-part transfer encoding.

### `src/index.html`
Single-page inbox UI. Plain JS, no dependencies.

- Left panel: email list (reverse chronological), auto-refreshes every 2s via `fetch("/api/emails")`.
- Right panel: email detail. Plain text rendered with `white-space: pre-wrap` and HTML-escaped. HTML emails (`content_type` contains `text/html`) rendered in a `<iframe sandbox="allow-same-origin">` -- scripts are blocked, only same-origin is allowed for iframe height auto-sizing.
- Actions: delete single email, clear all.

## Dependencies

None. Pure std.

## Testing

Tests live in two places:

- **Unit tests** (`#[cfg(test)] mod tests` in each module) -- test internal logic directly. SMTP and HTTP handlers accept generic `BufRead`/`Write` so they're testable without TCP.
- **Integration test** (`tests/integration.rs`) -- starts the real binary as a subprocess, sends SMTP traffic, and verifies HTTP API responses.

Run: `cargo test`

## Configuration

| Env var     | Default           | Description |
|-------------|-------------------|-------------|
| `SMTP_ADDR` | `127.0.0.1:2525`  | SMTP bind address |
| `HTTP_ADDR` | `127.0.0.1:10000` | HTTP bind address (auto-increments if taken) |
