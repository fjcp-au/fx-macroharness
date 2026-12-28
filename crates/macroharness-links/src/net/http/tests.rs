//! The HTTP subset on an in-memory connection.

use std::io::{Cursor, Read, Write};

use super::*;

/// a connection: what the peer sent, and what was written back
struct Conn {
    incoming: Cursor<Vec<u8>>,
    written: Vec<u8>,
}

impl Conn {
    fn new(bytes: &[u8]) -> Self {
        Self {
            incoming: Cursor::new(bytes.to_vec()),
            written: vec![],
        }
    }

    fn written(&self) -> String {
        String::from_utf8(self.written.clone()).unwrap()
    }
}

impl Read for Conn {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        // a few bytes at a time, as a network delivers them
        let n = buf.len().min(7);
        self.incoming.read(&mut buf[..n])
    }
}

impl Write for Conn {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.written.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Timed for Conn {
    fn set_read_timeout(&self, _: Option<Duration>) -> io::Result<()> {
        Ok(())
    }
}

/// a whole request, head and body, as the listener reads one it lets in
fn read_request(conn: &mut Conn, buf: &mut Vec<u8>) -> Result<Option<Request>, Response> {
    let soon = Instant::now() + Duration::from_secs(5);
    let Some(mut request) = read_head(conn, buf, HeadTime::By(soon))? else {
        return Ok(None);
    };
    Ok(read_body(conn, buf, &mut request, soon).then_some(request))
}

/// the head alone: the body is left where it is, and not asked for
#[test]
fn a_head_is_read_without_its_body() {
    let mut conn = Conn::new(
        b"POST /v1/request HTTP/1.1\r\nExpect: 100-continue\r\nContent-Length: 15\r\n\r\n\
          {\"type\":\"list\"}",
    );
    let mut buf = Vec::new();
    let soon = Instant::now() + Duration::from_secs(5);
    let mut request = read_head(&mut conn, &mut buf, HeadTime::By(soon))
        .unwrap()
        .unwrap();
    assert_eq!(request.content_length, 15);
    assert!(request.body.is_empty());
    assert!(buf.len() < 15, "no more read than the head's last chunk");
    assert!(conn.written.is_empty(), "no 100 Continue");
    assert!(read_body(&mut conn, &mut buf, &mut request, soon));
    assert_eq!(request.body, br#"{"type":"list"}"#);
    assert!(buf.is_empty());
}

/// a deadline passed ends the head, and the body, without a word
#[test]
fn a_deadline_passed_is_no_request() {
    let past = Instant::now();
    let mut buf = Vec::new();
    let mut conn = Conn::new(b"GET / HTTP/1.1\r\n\r\n");
    assert!(read_head(&mut conn, &mut buf, HeadTime::By(past))
        .unwrap()
        .is_none());
    // a kept-alive connection's next head: its first byte has `idle`
    let after = HeadTime::After {
        idle: Duration::from_secs(5),
        head: Duration::from_secs(5),
    };
    assert!(read_head(&mut conn, &mut buf, after).unwrap().is_some());
    let mut conn = Conn::new(b"POST / HTTP/1.1\r\nContent-Length: 20\r\n\r\nab");
    let mut buf = Vec::new();
    let mut request = read_head(&mut conn, &mut buf, after).unwrap().unwrap();
    assert!(!read_body(&mut conn, &mut buf, &mut request, past));
    assert!(request.body.is_empty());
}

#[test]
fn requests_are_read_one_after_another_on_one_connection() {
    let mut conn = Conn::new(
        b"POST /v1/request?client=7&x HTTP/1.1\r\nHost: h\r\nAuthorization: Bearer abc\r\n\
          Content-Length: 15\r\n\r\n{\"type\":\"list\"}\
          GET /v1/stream HTTP/1.1\r\nConnection: close\r\n\r\n",
    );
    let mut buf = Vec::new();
    let first = read_request(&mut conn, &mut buf).unwrap().unwrap();
    assert_eq!(first.method, "POST");
    assert_eq!(first.path, "/v1/request");
    assert_eq!(first.query.get("client").map(String::as_str), Some("7"));
    assert_eq!(first.query.get("x").map(String::as_str), Some(""));
    assert_eq!(
        first.headers.get("authorization").map(String::as_str),
        Some("Bearer abc")
    );
    assert_eq!(first.body, br#"{"type":"list"}"#);
    assert!(first.keep_alive);

    let second = read_request(&mut conn, &mut buf).unwrap().unwrap();
    assert_eq!(second.method, "GET");
    assert_eq!(second.path, "/v1/stream");
    assert!(second.body.is_empty());
    assert!(!second.keep_alive, "Connection: close");

    assert!(read_request(&mut conn, &mut buf).unwrap().is_none());
    assert!(conn.written.is_empty());
}

#[test]
fn http_1_0_closes_unless_asked_to_keep_alive() {
    let mut buf = Vec::new();
    let mut conn = Conn::new(b"GET / HTTP/1.0\r\n\r\n");
    assert!(
        !read_request(&mut conn, &mut buf)
            .unwrap()
            .unwrap()
            .keep_alive
    );
    let mut conn = Conn::new(b"GET / HTTP/1.0\r\nConnection: Keep-Alive\r\n\r\n");
    assert!(
        read_request(&mut conn, &mut buf)
            .unwrap()
            .unwrap()
            .keep_alive
    );
}

#[test]
fn a_body_waiting_for_100_continue_is_told_to_come() {
    let mut conn = Conn::new(
        b"POST /v1/request HTTP/1.1\r\nExpect: 100-continue\r\nContent-Length: 2\r\n\r\n",
    );
    // the peer closes instead of sending its body: nothing to serve
    assert!(read_request(&mut conn, &mut Vec::new()).unwrap().is_none());
    assert_eq!(conn.written(), "HTTP/1.1 100 Continue\r\n\r\n");
}

#[test]
fn unreadable_requests_are_refused() {
    let refused = |bytes: &[u8]| {
        let mut conn = Conn::new(bytes);
        read_request(&mut conn, &mut Vec::new()).unwrap_err().status
    };
    assert_eq!(refused(b"\x00\x01 nonsense\r\n\r\n"), 400);
    assert_eq!(
        refused(b"POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n"),
        411
    );
    assert_eq!(
        refused(b"POST / HTTP/1.1\r\nContent-Length: x\r\n\r\n"),
        400
    );
    let too_big = format!(
        "POST / HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
        MAX_BODY + 1
    );
    assert_eq!(refused(too_big.as_bytes()), 413);
    let mut huge = b"GET / HTTP/1.1\r\nX: ".to_vec();
    huge.extend(std::iter::repeat_n(b'a', MAX_HEAD + 10));
    assert_eq!(refused(&huge), 431);
}

#[test]
fn a_closed_connection_is_no_request() {
    let mut buf = Vec::new();
    assert!(read_request(&mut Conn::new(b""), &mut buf)
        .unwrap()
        .is_none());
    assert!(read_request(&mut Conn::new(b"GET / HT"), &mut buf)
        .unwrap()
        .is_none());
}

#[test]
fn responses_say_their_length_and_whether_the_connection_stays() {
    let mut out = Vec::new();
    Response::error(401, "no")
        .with_header("WWW-Authenticate", "Bearer")
        .write(&mut out, false)
        .unwrap();
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\n\
         WWW-Authenticate: Bearer\r\nContent-Length: 31\r\nCache-Control: no-store\r\n\
         Connection: close\r\n\r\n{\"type\":\"error\",\"message\":\"no\"}"
    );
    let mut out = Vec::new();
    Response::empty(204).write(&mut out, true).unwrap();
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nCache-Control: no-store\r\n\
         Connection: keep-alive\r\n\r\n"
    );
}

#[test]
fn a_stream_is_chunked_one_line_a_chunk() {
    let mut out = Vec::new();
    start_stream(&mut out).unwrap();
    chunk(&mut out, b"{\"type\":\"pong\"}\n").unwrap();
    chunk(&mut out, b"\n").unwrap();
    end_stream(&mut out).unwrap();
    let text = String::from_utf8(out).unwrap();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    assert!(head.contains("Transfer-Encoding: chunked"));
    assert!(head.contains("Content-Type: application/jsonl"));
    assert_eq!(body, "10\r\n{\"type\":\"pong\"}\n\r\n1\r\n\n\r\n0\r\n\r\n");
}
