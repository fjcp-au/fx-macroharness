//! The little of HTTP/1.1 the listener speaks, over a blocking socket:
//! requests with a `Content-Length` body (heads parsed by `httparse`),
//! kept alive between requests; plain responses; and one chunked response
//! that streams JSON lines, each flushed as it is written. A request is
//! read in two steps, its head and then its body, so the listener can turn
//! it away before reading a byte of the body.

use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

/// the most a request's head may take
pub const MAX_HEAD: usize = 64 * 1024;
/// the most a request's body may take
pub const MAX_BODY: usize = 8 * 1024 * 1024;
const MAX_HEADERS: usize = 64;

/// a connection whose reads can be given a timeout, so a request is read
/// against a deadline
pub trait Timed: Read + Write {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()>;
}

/// how long a request's head may take to come
#[derive(Debug, Clone, Copy)]
pub enum HeadTime {
    /// all of it by then (a new connection's: from its accept)
    By(Instant),
    /// its first byte within `idle`, then the rest within `head` of it (the
    /// next request on a kept-alive connection)
    After { idle: Duration, head: Duration },
}

/// one request: its head, then its body once `read_body` has read it
#[derive(Debug)]
pub struct Request {
    pub method: String,
    /// the path, without its query
    pub path: String,
    /// the query's `name=value` pairs, as sent (no percent-decoding)
    pub query: BTreeMap<String, String>,
    /// by lowercased name
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
    /// the body's length, as the head says
    pub content_length: usize,
    /// the connection carries on after the response
    pub keep_alive: bool,
}

/// a whole response
#[derive(Debug, Clone, PartialEq)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    /// `status` with a JSON body
    pub fn json(status: u16, body: &Value) -> Self {
        Self {
            status,
            headers: vec![("Content-Type".into(), "application/json".into())],
            body: body.to_string().into_bytes(),
        }
    }

    /// `status` with nothing in it
    pub fn empty(status: u16) -> Self {
        Self {
            status,
            headers: vec![],
            body: vec![],
        }
    }

    /// a refusal: `status`, with the harness's `error` line saying why
    pub fn error(status: u16, message: impl Into<String>) -> Self {
        Self::json(status, &json!({"type":"error","message":message.into()}))
    }

    pub fn with_header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    pub fn write(&self, conn: &mut impl Write, keep_alive: bool) -> io::Result<()> {
        let mut out = format!("HTTP/1.1 {} {}\r\n", self.status, reason(self.status));
        for (name, value) in &self.headers {
            out.push_str(&format!("{name}: {value}\r\n"));
        }
        out.push_str(&format!(
            "Content-Length: {}\r\nCache-Control: no-store\r\nConnection: {}\r\n\r\n",
            self.body.len(),
            if keep_alive { "keep-alive" } else { "close" }
        ));
        let mut bytes = out.into_bytes();
        bytes.extend_from_slice(&self.body);
        conn.write_all(&bytes)?;
        conn.flush()
    }
}

/// the next request's head on `conn`, within `time` (`buf` holds what was
/// read past the last request, and keeps what is read past this head): the
/// request without its body, which `read_body` reads; `None` once the
/// connection closes, breaks or runs out of time, between or within heads;
/// a response to send back (then close) for a head that can't be read
pub fn read_head(
    conn: &mut impl Timed,
    buf: &mut Vec<u8>,
    time: HeadTime,
) -> Result<Option<Request>, Response> {
    let (mut by, idle, head) = match time {
        HeadTime::By(at) => (Some(at), Duration::ZERO, Duration::ZERO),
        HeadTime::After { idle, head } => {
            ((!buf.is_empty()).then(|| Instant::now() + head), idle, head)
        }
    };
    loop {
        if let Some((head_len, request)) = parse_head(buf)? {
            buf.drain(..head_len);
            return Ok(Some(request));
        }
        if buf.len() > MAX_HEAD {
            return Err(Response::error(431, "the request's head is too big"));
        }
        let wait = match by {
            Some(at) => match until(at) {
                Some(wait) => wait,
                None => return Ok(None),
            },
            None => idle,
        };
        if conn.set_read_timeout(Some(wait)).is_err() || !fill(conn, buf) {
            return Ok(None);
        }
        by.get_or_insert_with(|| Instant::now() + head);
    }
}

/// `request`'s body, read into it by `by`, with `100 Continue` sent first
/// when the peer waits for it (`buf` as for `read_head`); false when the
/// connection closes, breaks or `by` passes first
pub fn read_body(
    conn: &mut impl Timed,
    buf: &mut Vec<u8>,
    request: &mut Request,
    by: Instant,
) -> bool {
    let len = request.content_length;
    let wants_continue = request
        .headers
        .get("expect")
        .is_some_and(|expect| expect.eq_ignore_ascii_case("100-continue"));
    if wants_continue && buf.len() < len {
        let _ = conn.write_all(b"HTTP/1.1 100 Continue\r\n\r\n");
    }
    while buf.len() < len {
        let Some(wait) = until(by) else {
            return false;
        };
        if conn.set_read_timeout(Some(wait)).is_err() || !fill(conn, buf) {
            return false;
        }
    }
    request.body = buf.drain(..len).collect();
    true
}

/// the time left until `at`; none once it has come
pub fn until(at: Instant) -> Option<Duration> {
    at.checked_duration_since(Instant::now())
        .filter(|left| !left.is_zero())
}

/// read more into `buf`; false when nothing more will come
fn fill(conn: &mut impl Read, buf: &mut Vec<u8>) -> bool {
    let mut chunk = [0u8; 16 * 1024];
    match conn.read(&mut chunk) {
        Ok(0) | Err(_) => false,
        Ok(n) => {
            buf.extend_from_slice(&chunk[..n]);
            true
        }
    }
}

/// the head at the start of `buf`, once it is all there: its length, and
/// the request (without its body)
fn parse_head(buf: &[u8]) -> Result<Option<(usize, Request)>, Response> {
    if buf.is_empty() {
        return Ok(None);
    }
    let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
    let mut parsed = httparse::Request::new(&mut headers);
    let head_len = match parsed.parse(buf) {
        Ok(httparse::Status::Complete(len)) => len,
        Ok(httparse::Status::Partial) => return Ok(None),
        Err(err) => return Err(Response::error(400, format!("not an HTTP request: {err}"))),
    };
    let headers: BTreeMap<String, String> = parsed
        .headers
        .iter()
        .map(|header| {
            (
                header.name.to_ascii_lowercase(),
                String::from_utf8_lossy(header.value).trim().to_owned(),
            )
        })
        .collect();
    if headers.contains_key("transfer-encoding") {
        return Err(Response::error(
            411,
            "a request's body needs a Content-Length (no Transfer-Encoding)",
        ));
    }
    let body_len = match headers.get("content-length") {
        None => 0,
        Some(text) => text
            .parse::<usize>()
            .map_err(|_| Response::error(400, format!("a bad Content-Length: {text:?}")))?,
    };
    if body_len > MAX_BODY {
        return Err(Response::error(413, "the request's body is too big"));
    }
    let connection = headers
        .get("connection")
        .map(|value| value.to_ascii_lowercase())
        .unwrap_or_default();
    let keep_alive = match parsed.version {
        Some(1) => !connection.contains("close"),
        _ => connection.contains("keep-alive"),
    };
    let target = parsed.path.unwrap_or("/");
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let query = query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            (name.to_owned(), value.to_owned())
        })
        .collect();
    let request = Request {
        method: parsed.method.unwrap_or("").to_owned(),
        path: path.to_owned(),
        query,
        headers,
        body: vec![],
        content_length: body_len,
        keep_alive,
    };
    Ok(Some((head_len, request)))
}

/// a streaming response's head: JSON lines, chunked, until the harness ends it
pub fn start_stream(conn: &mut impl Write) -> io::Result<()> {
    conn.write_all(
        b"HTTP/1.1 200 OK\r\n\
          Content-Type: application/jsonl\r\n\
          Transfer-Encoding: chunked\r\n\
          Cache-Control: no-store\r\n\
          Connection: close\r\n\r\n",
    )?;
    conn.flush()
}

/// one chunk of a streaming response, sent at once
pub fn chunk(conn: &mut impl Write, data: &[u8]) -> io::Result<()> {
    let mut bytes = format!("{:x}\r\n", data.len()).into_bytes();
    bytes.extend_from_slice(data);
    bytes.extend_from_slice(b"\r\n");
    conn.write_all(&bytes)?;
    conn.flush()
}

/// a streaming response's end
pub fn end_stream(conn: &mut impl Write) -> io::Result<()> {
    conn.write_all(b"0\r\n\r\n")?;
    conn.flush()
}

fn reason(status: u16) -> &'static str {
    match status {
        100 => "Continue",
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        411 => "Length Required",
        413 => "Content Too Large",
        431 => "Request Header Fields Too Large",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "",
    }
}

#[cfg(test)]
mod tests;
