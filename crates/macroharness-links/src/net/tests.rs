//! The listener end to end: a hub (with a shell-script fake mover for a
//! session), and a test client speaking HTTP to the listener's state.
//! MICA's sandbox won't let a test listen on a port, so most tests hand
//! the state one end of a Unix socket pair, as accepting a connection
//! would; the one test that listens for real runs outside the sandbox (an
//! `outside_` name, the nextest profile `outside`).

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::sync::mpsc::Receiver;

use super::*;
use crate::hub::{ClientHandle, Hub, Settings};
use macroharness_process::ProcessSpawner;
use macroharness_wire::wire::EndReason;

const WAIT: Duration = Duration::from_secs(5);
const TOKEN: &str = "s3cret-t0ken";

/// a mover that says hello, then answers each request with an `echo`
const FAKE_MOVER: &str = r#"#!/bin/sh
echo '{"type":"hello","version":"fake"}'
while read -r line; do echo '{"type":"echo"}'; done
"#;

/// where the tests' connections come from, as `Connection::peer` says
const PEER: IpAddr = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 7));

impl Timed for UnixStream {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        UnixStream::set_read_timeout(self, timeout)
    }
}

impl Connection for UnixStream {
    fn try_clone(&self) -> io::Result<Self> {
        UnixStream::try_clone(self)
    }

    fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        UnixStream::set_write_timeout(self, timeout)
    }

    fn shutdown(&self) -> io::Result<()> {
        UnixStream::shutdown(self, Shutdown::Both)
    }

    fn shutdown_write(&self) -> io::Result<()> {
        UnixStream::shutdown(self, Shutdown::Write)
    }

    fn peer(&self) -> String {
        "192.0.2.7:50123".to_owned()
    }
}

/// a running hub that can share, macroscope's client, and a listener's
/// state for the tests' connections
struct Rig {
    handle: HubHandle,
    hub: Option<JoinHandle<()>>,
    mac: ClientHandle,
    state: Arc<State>,
    _root: tempfile::TempDir,
}

impl Rig {
    fn new(grace: Duration) -> Self {
        Self::with(grace, |_| {})
    }

    /// a rig whose listener gives a request `limits` to come in
    fn limited(limits: Limits) -> Self {
        let mut rig = Self::new(Duration::from_secs(60));
        rig.state = Arc::new(State::limited(rig.handle.clone(), TOKEN, limits));
        rig
    }

    /// a rig whose hub keeps an audit log in `dir`, refusals gathered over
    /// a short minute
    fn audited(dir: &std::path::Path) -> Self {
        let dir = dir.to_owned();
        Self::with(Duration::from_secs(60), move |settings| {
            std::fs::create_dir_all(settings.root.join(".macrospace")).unwrap();
            settings.audit_dir = Some(dir);
            settings.stop_timeout = Duration::from_millis(50);
            settings.summary_interval = Duration::ZERO;
            settings.gather = Duration::from_millis(200);
        })
    }

    fn with(grace: Duration, adjust: impl FnOnce(&mut Settings)) -> Self {
        let root = tempfile::tempdir().unwrap();
        let mover = root.path().join("fake-mover");
        std::fs::write(&mover, FAKE_MOVER).unwrap();
        std::fs::set_permissions(&mover, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut settings = Settings::new(root.path());
        settings.macromail = mover.display().to_string();
        settings.grace = grace;
        // never the user's own state or config, no sweep of `tmp/`, and no
        // automatic archive or its sweep
        settings.state_dir = root.path().join("state");
        settings.user_config = root.path().join("no-user-config");
        settings.tmp_sweep = macroharness_spaces::sweep::Mode::Off;
        settings.auto_archive = false;
        settings.archive_keep_days = 0;
        adjust(&mut settings);
        let (hub, handle) = Hub::new(settings, Box::new(ProcessSpawner));
        let hub = hub.with_network(Box::new(Sharing::new(handle.clone())));
        let hub = Some(thread::spawn(move || hub.run()));
        let mac = handle.connect();
        assert!(matches!(next(&mac.output), Outbound::Hello { .. }));
        let state = Arc::new(State::new(handle.clone(), TOKEN));
        Self {
            handle,
            hub,
            mac,
            state,
            _root: root,
        }
    }

    /// a new connection to the listener, as if accepted from `PEER`
    fn connect(&self) -> UnixStream {
        let (admitted, ours) = self.connect_from(PEER);
        assert!(admitted, "within the caps");
        ours
    }

    /// a new connection to the listener, as if accepted from `peer`, and
    /// whether it was let in
    fn connect_from(&self, peer: IpAddr) -> (bool, UnixStream) {
        let (ours, theirs) = UnixStream::pair().unwrap();
        (self.state.admit(theirs, peer), ours)
    }

    fn call(&self, method: &str, target: &str, body: &str) -> (u16, String) {
        call(self.connect(), method, target, Some(TOKEN), body)
    }

    /// one request for `client`
    fn request(&self, client: u64, request: Value) -> (u16, String) {
        self.call(
            "POST",
            &format!("{REQUEST_PATH}?client={client}"),
            &request.to_string(),
        )
    }

    /// one request for `client`, and its reply
    fn reply(&self, client: u64, request: Value) -> Value {
        let (status, body) = self.request(client, request);
        assert_eq!(status, 200, "{body}");
        serde_json::from_str(&body).unwrap()
    }

    fn open(&self, client: Option<u64>) -> Remote<UnixStream> {
        Remote::open(
            self.connect(),
            client.map(|client| format!("?client={client}")),
        )
    }

    /// back as `client`, having had `received` lines
    fn reopen(&self, client: u64, received: u64) -> Remote<UnixStream> {
        let query = format!("?client={client}&received={received}");
        let mut remote = Remote::open(self.connect(), Some(query));
        remote.count = received;
        remote
    }
}

impl Rig {
    /// the hub shut down and joined (a shutdown writes the refusals still
    /// gathering)
    fn stop(&mut self) {
        self.handle.shutdown();
        if let Some(hub) = self.hub.take() {
            let _ = hub.join();
        }
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.stop();
    }
}

/// the next line, the pacing, the accounts' figures and the sidebar's tree
/// (told at connect and whenever they change) aside
fn next(output: &Receiver<Outbound>) -> Outbound {
    loop {
        let line = output.recv_timeout(WAIT).expect("a line within the wait");
        if !matches!(
            line,
            Outbound::Pacing(_)
                | Outbound::ClaudeAccounts(_)
                | Outbound::NavRoot { .. }
                | Outbound::NavMicrospace { .. }
        ) {
            return line;
        }
    }
}

/// one request on a connection of its own: the status and the body
fn call(
    mut conn: impl Read + Write,
    method: &str,
    target: &str,
    token: Option<&str>,
    body: &str,
) -> (u16, String) {
    let auth = token.map_or(String::new(), |token| {
        format!("Authorization: Bearer {token}\r\n")
    });
    write!(
        conn,
        "{method} {target} HTTP/1.1\r\nHost: test\r\nConnection: close\r\n{auth}\
         Content-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut response = String::new();
    conn.read_to_string(&mut response).unwrap();
    let status = response[9..12].parse().unwrap();
    let (_, body) = response.split_once("\r\n\r\n").unwrap();
    (status, body.to_owned())
}

/// a remote client's stream, read line by line
struct Remote<C> {
    conn: C,
    buf: Vec<u8>,
    lines: VecDeque<String>,
    client: u64,
    resumed: bool,
    /// how the resume caught up, as the `client` line says
    caught_up: Option<String>,
    /// the lines had, but `client`, `hello` and `output-ticks`, as a client
    /// counts them
    count: u64,
}

impl<C: Read + Write> Remote<C> {
    fn open(mut conn: C, query: Option<String>) -> Self {
        let query = query.unwrap_or_default();
        write!(
            conn,
            "GET {STREAM_PATH}{query} HTTP/1.1\r\nHost: test\r\nAuthorization: Bearer {TOKEN}\r\n\r\n"
        )
        .unwrap();
        let mut remote = Self {
            conn,
            buf: vec![],
            lines: VecDeque::new(),
            client: 0,
            resumed: false,
            caught_up: None,
            count: 0,
        };
        let head = remote.read_until(b"\r\n\r\n");
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        assert!(head.contains("Transfer-Encoding: chunked"), "{head}");
        let first = remote.next().expect("the client line");
        assert_eq!(first["type"], "client", "{first}");
        remote.client = first["client"].as_u64().unwrap();
        remote.resumed = first["resumed"].as_bool().unwrap();
        remote.caught_up = first["caught_up"].as_str().map(str::to_owned);
        remote
    }

    fn read_until(&mut self, end: &[u8]) -> String {
        loop {
            if let Some(at) = self.buf.windows(end.len()).position(|w| w == end) {
                let text = String::from_utf8(self.buf[..at].to_vec()).unwrap();
                self.buf.drain(..at + end.len());
                return text;
            }
            let mut chunk = [0u8; 4096];
            let n = self.conn.read(&mut chunk).expect("more of the stream");
            assert!(n > 0, "the stream ended");
            self.buf.extend_from_slice(&chunk[..n]);
        }
    }

    /// the next line (blank keep-alive lines skipped); `None` when the
    /// stream ends
    fn next(&mut self) -> Option<Value> {
        loop {
            if let Some(line) = self.lines.pop_front() {
                if !line.is_empty() {
                    let line: Value = serde_json::from_str(&line).unwrap();
                    if !matches!(
                        line["type"].as_str(),
                        Some("client" | "hello" | "output-ticks")
                    ) {
                        self.count += 1;
                    }
                    // the pacing, the accounts' figures and the tree aside
                    // (counted)
                    if matches!(
                        line["type"].as_str(),
                        Some("pacing" | "claude-accounts" | "nav-root" | "nav-microspace")
                    ) {
                        continue;
                    }
                    return Some(line);
                }
                continue;
            }
            let size = usize::from_str_radix(&self.read_until(b"\r\n"), 16).unwrap();
            if size == 0 {
                return None;
            }
            let data = self.read_until(b"\r\n");
            assert_eq!(data.len(), size);
            self.lines.extend(data.split('\n').map(str::to_owned));
        }
    }

    fn line(&mut self) -> Value {
        self.next().expect("a line on the stream")
    }
}

#[test]
fn every_request_needs_the_token() {
    let rig = Rig::new(Duration::from_secs(60));
    let refused = |token: Option<&str>| call(rig.connect(), "GET", STREAM_PATH, token, "");
    let (status, body) = refused(None);
    assert_eq!(status, 401);
    assert!(body.contains("bearer token"), "{body}");
    assert_eq!(refused(Some("s3cret-t0kem")).0, 401);
    assert_eq!(refused(Some("s3cret")).0, 401);
    assert_eq!(refused(Some("")).0, 401);
    // with it: an unknown path, or a wrong method, is said so
    assert_eq!(rig.call("GET", "/elsewhere", "").0, 404);
    assert_eq!(rig.call("PUT", STREAM_PATH, "").0, 405);
    assert_eq!(rig.call("GET", REQUEST_PATH, "").0, 405);
}

/// a request without the token is refused once its head is in: its body is
/// neither told to come nor waited for, and the connection closes
#[test]
fn a_tokenless_body_is_refused_after_the_head_unread() {
    let rig = Rig::new(Duration::from_secs(60));
    let mut conn = rig.connect();
    conn.set_read_timeout(Some(WAIT)).unwrap();
    write!(
        conn,
        "POST {REQUEST_PATH} HTTP/1.1\r\nHost: test\r\nExpect: 100-continue\r\n\
         Content-Length: {}\r\n\r\n",
        1024 * 1024
    )
    .unwrap();
    let mut response = String::new();
    conn.read_to_string(&mut response)
        .expect("the refusal, then the end, with none of the body sent");
    assert!(response.starts_with("HTTP/1.1 401"), "{response}");
    assert!(!response.contains("100 Continue"), "{response}");
    assert!(response.contains("Connection: close"), "{response}");
}

/// a request with the token has its body told to come, and read
#[test]
fn an_authorised_body_is_told_to_come() {
    let rig = Rig::new(Duration::from_secs(60));
    let mut phone = rig.open(None);
    phone.line();
    let mut conn = rig.connect();
    conn.set_read_timeout(Some(WAIT)).unwrap();
    let body = r#"{"type":"ping"}"#;
    write!(
        conn,
        "POST {REQUEST_PATH}?client={} HTTP/1.1\r\nHost: test\r\n\
         Authorization: Bearer {TOKEN}\r\nExpect: 100-continue\r\nConnection: close\r\n\
         Content-Length: {}\r\n\r\n",
        phone.client,
        body.len()
    )
    .unwrap();
    let mut said = [0u8; 25];
    conn.read_exact(&mut said).unwrap();
    assert_eq!(&said, b"HTTP/1.1 100 Continue\r\n\r\n");
    conn.write_all(body.as_bytes()).unwrap();
    let mut response = String::new();
    conn.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(response.ends_with(r#"{"type":"pong"}"#), "{response}");
}

const SHORT: Limits = Limits {
    head: Duration::from_millis(300),
    body: Duration::from_millis(300),
    reply: Duration::from_millis(300),
    start_reply: Duration::from_millis(300),
    start_or_join_reply: Duration::from_millis(300),
};

/// `bytes` written to `conn` one at a time, slowly, until it closes
fn dribble(conn: &UnixStream, bytes: Vec<u8>) {
    let mut writer = conn.try_clone().unwrap();
    thread::spawn(move || {
        for byte in bytes {
            if writer.write_all(&[byte]).is_err() {
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
    });
}

/// closed without a word, soon
fn closed_soon(mut conn: UnixStream, since: Instant) {
    conn.set_read_timeout(Some(WAIT)).unwrap();
    let mut said = Vec::new();
    conn.read_to_end(&mut said).expect("closed before the wait ends");
    assert!(said.is_empty(), "{}", String::from_utf8_lossy(&said));
    assert!(since.elapsed() < Duration::from_secs(3), "{:?}", since.elapsed());
}

/// a head sent a byte at a time is closed at its deadline, however it
/// keeps coming
#[test]
fn a_head_that_dribbles_is_closed_at_its_deadline() {
    let rig = Rig::limited(SHORT);
    let conn = rig.connect();
    let since = Instant::now();
    let mut head = format!("GET {STREAM_PATH} HTTP/1.1\r\nX-Slow: ").into_bytes();
    head.extend([b'a'; 200]);
    dribble(&conn, head);
    closed_soon(conn, since);
}

/// an authorised body slower than its deadline is closed at it
#[test]
fn a_body_that_dribbles_is_closed_at_its_deadline() {
    let rig = Rig::limited(SHORT);
    let mut conn = rig.connect();
    write!(
        conn,
        "POST {REQUEST_PATH}?client=1 HTTP/1.1\r\nAuthorization: Bearer {TOKEN}\r\n\
         Content-Length: 400\r\n\r\n"
    )
    .unwrap();
    let since = Instant::now();
    dribble(&conn, vec![b' '; 200]);
    closed_soon(conn, since);
}

/// past an address's cap without the token, a connection is closed as it
/// comes, with no thread to serve it; another address still gets in, and
/// a connection that shows the token makes room
#[test]
fn an_address_without_the_token_is_capped() {
    let rig = Rig::new(Duration::from_secs(60));
    let crowd: IpAddr = "198.51.100.1".parse().unwrap();
    let mut held: Vec<UnixStream> = (0..Caps::SHARE.per_address)
        .map(|_| {
            let (admitted, conn) = rig.connect_from(crowd);
            assert!(admitted);
            conn
        })
        .collect();
    let (admitted, mut turned) = rig.connect_from(crowd);
    assert!(!admitted, "over the address's cap");
    // macOS refuses the option on a socket whose peer has closed it
    let _ = turned.set_read_timeout(Some(WAIT));
    held[0].set_read_timeout(Some(WAIT)).unwrap();
    assert_eq!(turned.read(&mut [0u8; 1]).unwrap(), 0, "closed at once");
    assert!(rig.connect_from("198.51.100.2".parse().unwrap()).0);

    // one shows the token and stays: its place no longer counts
    write!(
        held[0],
        "PUT {STREAM_PATH} HTTP/1.1\r\nAuthorization: Bearer {TOKEN}\r\n\r\n"
    )
    .unwrap();
    let mut answer = [0u8; 12];
    held[0].read_exact(&mut answer).unwrap();
    assert_eq!(&answer, b"HTTP/1.1 405");
    let (admitted, _room) = rig.connect_from(crowd);
    assert!(admitted, "room again");
    assert!(!rig.connect_from(crowd).0);
}

/// the `access` `refused` entries of the audit log in `dir`
fn refusals_in(dir: &std::path::Path) -> Vec<Value> {
    let mut all = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        for line in text.lines() {
            if let Ok(value) = serde_json::from_str::<Value>(line) {
                if value["kind"] == "access" && value["event"] == "refused" {
                    all.push(value);
                }
            }
        }
    }
    all
}

/// a tokenless reach check (`GET /`, as FXIsoscope's offline probe) is a
/// 404, answered before the token is checked: never refused or audited
#[test]
fn an_unknown_path_is_a_404_before_the_token_and_never_audited() {
    let log = tempfile::tempdir().unwrap();
    let mut rig = Rig::audited(log.path());
    for path in ["/", "/elsewhere", "/v1", "/v1/stream/x"] {
        let (status, body) = call(rig.connect(), "GET", path, None, "");
        assert_eq!(status, 404, "{path}: {body}");
        assert_eq!(call(rig.connect(), "POST", path, Some("wr0ng"), "").0, 404);
    }
    // the listener's own paths still need it, and those refusals are audited
    assert_eq!(call(rig.connect(), "GET", STREAM_PATH, None, "").0, 401);
    assert_eq!(call(rig.connect(), "POST", REQUEST_PATH, None, "").0, 401);
    rig.stop();
    let refused = refusals_in(log.path());
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert_eq!(refused[0]["path"], STREAM_PATH);
    assert_eq!(refused[0]["count"], 2);
}

#[test]
fn requests_share_a_kept_alive_connection() {
    let rig = Rig::new(Duration::from_secs(60));
    let mut phone = rig.open(None);
    phone.line();
    let mut conn = rig.connect();
    for req in ["a", "b"] {
        let body = json!({"type":"ping","req":req}).to_string();
        write!(
            conn,
            "POST {REQUEST_PATH}?client={} HTTP/1.1\r\nAuthorization: Bearer {TOKEN}\r\n\
             Content-Length: {}\r\n\r\n{body}",
            phone.client,
            body.len()
        )
        .unwrap();
        let mut response = Remote {
            conn: &mut conn,
            buf: vec![],
            lines: VecDeque::new(),
            client: 0,
            resumed: false,
            caught_up: None,
            count: 0,
        };
        let head = response.read_until(b"\r\n\r\n");
        assert!(head.contains("Connection: keep-alive"), "{head}");
        let expected = json!({"type":"pong","req":req}).to_string();
        while response.buf.len() < expected.len() {
            let mut chunk = [0u8; 256];
            let n = response.conn.read(&mut chunk).unwrap();
            response.buf.extend_from_slice(&chunk[..n]);
        }
        assert_eq!(String::from_utf8(response.buf).unwrap(), expected);
    }
}

#[test]
fn a_remote_client_streams_and_requests() {
    let rig = Rig::new(Duration::from_secs(60));
    let mut phone = rig.open(None);
    assert!(!phone.resumed);
    assert_eq!(phone.line()["type"], "hello");
    let client = phone.client;

    // a reply carries the client's own req, or none
    assert_eq!(
        rig.reply(client, json!({"type":"ping","req":"mine"})),
        json!({"type":"pong","req":"mine"})
    );
    assert_eq!(
        rig.reply(client, json!({"type":"list"})),
        json!({"type":"sessions","sessions":[]})
    );
    assert_eq!(
        rig.reply(client, json!({"type":"share","req":7,"token":"x"})),
        json!({"type":"error","req":7,"message":"a remote client can't share"})
    );
    assert_eq!(
        rig.reply(client, json!({"type":"frobnicate","req":"f"}))["req"],
        "f"
    );
    // what isn't a request at all
    let target = format!("{REQUEST_PATH}?client={client}");
    assert_eq!(rig.call("POST", &target, "[]").0, 400);
    assert_eq!(rig.call("POST", &target, "nope").0, 400);
    assert_eq!(rig.call("POST", REQUEST_PATH, "{}").0, 400);
    assert_eq!(
        rig.call("POST", &format!("{REQUEST_PATH}?client=x"), "{}")
            .0,
        400
    );
    assert_eq!(rig.request(client + 100, json!({"type":"list"})).0, 409);

    // it starts a session; the broadcasts and its events come down the stream
    let started = rig.reply(
        client,
        json!({"type":"start","req":"go","kind":"mover","location":"."}),
    );
    assert_eq!(started["type"], "started", "{started}");
    assert_eq!(started["req"], "go");
    let session = started["session"].as_str().unwrap().to_owned();
    assert_eq!(phone.line()["type"], "session-started");
    let hello = phone.line();
    assert_eq!(hello["type"], "event");
    assert_eq!(hello["payload"]["type"], "hello");
    assert!(matches!(
        next(&rig.mac.output),
        Outbound::SessionStarted { .. }
    ));

    // input: no reply when it goes through, an error when it doesn't
    let input = json!({"type":"input","session":session,"payload":{"type":"collect-deliver"}});
    assert_eq!(rig.request(client, input), (204, String::new()));
    assert_eq!(phone.line()["payload"]["type"], "echo");
    let refused = rig.reply(
        client,
        json!({"type":"input","req":"i","session":session,"payload":{}}),
    );
    assert_eq!(refused["type"], "error");
    assert_eq!(refused["req"], "i");
    assert_eq!(
        rig.reply(client, json!({"type":"input","session":"s99","payload":{}})),
        json!({"type":"error","session":"s99","message":"no session s99"})
    );
    // nothing of those went down the stream: the next line is the session's end
    rig.mac.send(&json!({"type":"stop","session":session}));
    assert!(matches!(next(&rig.mac.output), Outbound::Stopped { .. }));
    assert_eq!(phone.line()["type"], "session-ending");
}

#[test]
fn a_goodbye_ends_the_stream_and_detaches() {
    let rig = Rig::new(Duration::from_secs(60));
    let mut phone = rig.open(None);
    phone.line();
    let client = phone.client;
    rig.reply(
        client,
        json!({"type":"start","kind":"mover","location":"."}),
    );
    assert!(matches!(
        next(&rig.mac.output),
        Outbound::SessionStarted { .. }
    ));
    let target = format!("{STREAM_PATH}?client={client}");
    assert_eq!(rig.call("DELETE", &target, "").0, 204);
    // the stream ends cleanly (what was already on its way may come first)
    while phone.next().is_some() {}
    assert!(matches!(
        next(&rig.mac.output),
        Outbound::SessionEnding {
            reason: EndReason::LastWatcherLeft,
            ..
        }
    ));
    assert_eq!(rig.request(client, json!({"type":"list"})).0, 409);
    assert_eq!(rig.call("DELETE", &target, "").0, 409);
}

#[test]
fn a_dropped_stream_comes_back_within_the_grace_period() {
    let rig = Rig::new(Duration::from_secs(60));
    let mut phone = rig.open(None);
    phone.line();
    let client = phone.client;
    let started = rig.reply(
        client,
        json!({"type":"start","kind":"mover","location":"."}),
    );
    let session = started["session"].as_str().unwrap().to_owned();
    phone.line();
    phone.line();

    // the connection goes, without a goodbye: noticed at once
    drop(phone);
    let dropped = Instant::now();
    while rig.request(client, json!({"type":"ping"})).0 != 409 {
        assert!(dropped.elapsed() < WAIT, "the drop was never noticed");
        thread::sleep(Duration::from_millis(20));
    }
    // back, saying nothing of what it had: the same client, with its
    // sessions' catch-up
    let mut phone = rig.open(Some(client));
    assert_eq!((phone.client, phone.resumed), (client, true));
    assert_eq!(phone.caught_up.as_deref(), Some("replay"));
    assert_eq!(
        phone.line(),
        json!({"type":"attached","session":session,"kind":"mover","location":"."})
    );
    assert_eq!(phone.line()["payload"]["type"], "hello");
    assert_eq!(
        rig.reply(client, json!({"type":"ping"})),
        json!({"type":"pong"})
    );

    // a second stream for it replaces the first, which ends
    let mut again = rig.open(Some(client));
    assert!(again.resumed);
    assert_eq!(phone.next(), None);
    assert_eq!(again.line()["type"], "attached");
    assert_eq!(again.line()["payload"]["type"], "hello");
    assert_eq!(
        rig.reply(client, json!({"type":"ping"})),
        json!({"type":"pong"})
    );
}

#[test]
fn a_dropped_stream_past_the_grace_period_is_a_new_client() {
    let rig = Rig::new(Duration::from_millis(300));
    let mut phone = rig.open(None);
    phone.line();
    let client = phone.client;
    rig.reply(
        client,
        json!({"type":"start","kind":"mover","location":"."}),
    );
    drop(phone);
    // the session ends once the grace period is over: it was its only watcher
    assert!(matches!(
        next(&rig.mac.output),
        Outbound::SessionStarted { .. }
    ));
    assert!(matches!(
        next(&rig.mac.output),
        Outbound::SessionEnding {
            reason: EndReason::LastWatcherLeft,
            ..
        }
    ));
    thread::sleep(Duration::from_millis(100));
    let mut phone = rig.open(Some(client));
    assert!(!phone.resumed);
    assert_ne!(phone.client, client);
    assert_eq!(phone.line()["type"], "hello");
}

#[test]
fn stopping_ends_every_stream_and_refuses_what_comes_after() {
    let rig = Rig::new(Duration::from_secs(60));
    let mut phone = rig.open(None);
    phone.line();
    // a connection open before the stop
    let mut conn = rig.connect();
    rig.state.stop();
    assert_eq!(phone.next(), None);
    write!(
        conn,
        "GET {STREAM_PATH} HTTP/1.1\r\nAuthorization: Bearer {TOKEN}\r\n\r\n"
    )
    .unwrap();
    let mut rest = String::new();
    conn.read_to_string(&mut rest).unwrap();
    assert_eq!(rest, "", "closed without an answer");
}

#[test]
fn a_new_token_replaces_the_old() {
    let rig = Rig::new(Duration::from_secs(60));
    *rig.state.token.write().unwrap() = "n3w".into();
    assert_eq!(rig.call("GET", STREAM_PATH, "").0, 401);
    assert_eq!(
        call(rig.connect(), "PUT", STREAM_PATH, Some("n3w"), "").0,
        405
    );
}

/// over TCP for real: share, a stream and a request, a new token, unshare
#[test]
fn outside_share_listens_on_every_interface_until_unshare() {
    let rig = Rig::new(Duration::from_secs(60));
    rig.mac.send(&json!({"type":"share","token":TOKEN}));
    let port = match next(&rig.mac.output) {
        Outbound::Shared { port, .. } => port,
        other => panic!("not shared: {other:?}"),
    };
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let connect = || {
        let conn = TcpStream::connect(addr).unwrap();
        conn.set_read_timeout(Some(WAIT)).unwrap();
        conn
    };
    let mut phone = Remote::open(connect(), None);
    assert_eq!(phone.line()["type"], "hello");
    let target = format!("{REQUEST_PATH}?client={}", phone.client);
    let (status, body) = call(
        connect(),
        "POST",
        &target,
        Some(TOKEN),
        r#"{"type":"ping"}"#,
    );
    assert_eq!((status, body.as_str()), (200, r#"{"type":"pong"}"#));

    // sharing again with no port, or the same: the same port, a new token
    rig.mac
        .send(&json!({"type":"share","port":port,"token":"n3w"}));
    assert_eq!(next(&rig.mac.output), Outbound::Shared { req: None, port });
    assert_eq!(call(connect(), "PUT", STREAM_PATH, Some(TOKEN), "").0, 401);
    assert_eq!(call(connect(), "PUT", STREAM_PATH, Some("n3w"), "").0, 405);
    assert_eq!(call(connect(), "GET", "/", None, "").0, 404);

    rig.mac.send(&json!({"type":"unshare"}));
    assert!(matches!(next(&rig.mac.output), Outbound::Unshared { .. }));
    assert_eq!(phone.next(), None);
    // `unshared` goes first, and the streams end as the listener stops: the
    // listener itself closes a moment later, once its thread has ended
    let until = std::time::Instant::now() + WAIT;
    while TcpStream::connect(addr).is_ok() {
        assert!(std::time::Instant::now() < until, "still listening");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn tokens_compare_whole() {
    assert!(same(b"abc", b"abc"));
    assert!(same(b"", b""));
    assert!(!same(b"abc", b"abd"));
    assert!(!same(b"abc", b"ab"));
    assert!(!same(b"ab", b"abc"));
    assert!(!same(b"", b"a"));
}

impl<C: Read + Write> Remote<C> {
    /// the next line that `wanted` picks, past any other
    fn until(&mut self, wanted: impl Fn(&Value) -> bool) -> Value {
        loop {
            let line = self.line();
            if wanted(&line) {
                return line;
            }
        }
    }
}

fn echo(line: &Value) -> bool {
    line["type"] == "event" && line["payload"]["type"] == "echo"
}

/// a phone watching a mover, then dropped (noticed): the client, its
/// session, and the count of lines it had
fn dropped_watching_a_mover(rig: &Rig) -> (u64, String, u64) {
    let mut phone = rig.open(None);
    let client = phone.client;
    let started = rig.reply(
        client,
        json!({"type":"start","kind":"mover","location":"."}),
    );
    let session = started["session"].as_str().unwrap().to_owned();
    phone.until(|line| line["payload"]["type"] == "hello");
    let input = json!({"type":"input","session":session,"payload":{"type":"poke"}});
    assert_eq!(rig.request(client, input).0, 204);
    phone.until(echo);
    let had = phone.count;
    drop(phone);
    let dropped = Instant::now();
    while rig.request(client, json!({"type":"ping"})).0 != 409 {
        assert!(dropped.elapsed() < WAIT, "the drop was never noticed");
        thread::sleep(Duration::from_millis(20));
    }
    (client, session, had)
}

/// the mac attaches to `session` and pokes the mover `times`, waiting for
/// each echo
fn poke_from_the_mac(rig: &Rig, session: &str, times: usize) {
    rig.mac
        .input
        .send(&json!({"type":"attach","session":session}));
    for _ in 0..times {
        rig.mac
            .input
            .send(&json!({"type":"input","session":session,"payload":{"type":"poke"}}));
    }
    let mut echoes = 0;
    while echoes < times {
        if let Outbound::Event { payload, .. } = next(&rig.mac.output) {
            echoes += usize::from(payload["type"] == "echo");
        }
    }
}

#[test]
fn a_resume_within_the_grace_period_gets_only_what_it_missed() {
    let rig = Rig::new(Duration::from_secs(60));
    let (client, session, had) = dropped_watching_a_mover(&rig);
    // while it is away, the mover speaks twice
    poke_from_the_mac(&rig, &session, 2);

    let mut phone = rig.reopen(client, had);
    assert_eq!((phone.client, phone.resumed), (client, true));
    assert_eq!(phone.caught_up.as_deref(), Some("queued"));
    assert_eq!(phone.line()["type"], "hello");
    // what it missed, in order, and no catch-up: no `attached`, no replayed hello
    let mut echoes = 0;
    while echoes < 2 {
        let line = phone.line();
        assert_ne!(line["type"], "attached", "{line}");
        assert_ne!(line["payload"]["type"], "hello", "{line}");
        echoes += usize::from(echo(&line));
    }
    // then on as ever: the hub has it back, with nothing more to catch up
    let input = json!({"type":"input","session":session,"payload":{"type":"poke"}});
    assert_eq!(rig.request(client, input).0, 204);
    let line = phone.line();
    assert!(echo(&line), "{line}");
}

#[test]
fn a_resume_past_the_grace_period_gets_the_full_replay() {
    let grace = Duration::from_millis(300);
    let rig = Rig::new(grace);
    let (client, session, had) = dropped_watching_a_mover(&rig);
    // the mac keeps the session going while the phone is away too long
    poke_from_the_mac(&rig, &session, 2);
    thread::sleep(grace + grace / 2);

    // its count is no use now: it is a new client, with nothing held
    let mut phone = rig.reopen(client, had);
    assert!(!phone.resumed);
    assert_ne!(phone.client, client);
    assert_eq!(phone.caught_up, None);
    assert_eq!(phone.line()["type"], "hello");
    // so it attaches again, and gets the session's whole catch-up
    let attached = rig.reply(phone.client, json!({"type":"attach","session":session}));
    assert_eq!(attached["type"], "attached");
    assert_eq!(
        phone.until(|line| line["type"] == "event")["payload"]["type"],
        "hello"
    );
}

#[test]
fn a_count_the_log_cant_serve_falls_back_to_the_catch_up() {
    let rig = Rig::new(Duration::from_secs(60));
    let (client, session, had) = dropped_watching_a_mover(&rig);
    // more than it was ever sent: the log can't say what it missed
    let mut phone = rig.reopen(client, had + 1000);
    assert!(phone.resumed);
    assert_eq!(phone.caught_up.as_deref(), Some("replay"));
    assert_eq!(
        phone.line(),
        json!({"type":"attached","session":session,"kind":"mover","location":"."})
    );
    assert_eq!(phone.line()["payload"]["type"], "hello");
    // and a count that isn't one is refused
    let target = format!("{STREAM_PATH}?client={client}&received=lots");
    assert_eq!(rig.call("GET", &target, "").0, 400);
}

#[test]
fn the_log_keeps_its_newest_lines_within_its_bound() {
    let rig = Rig::new(Duration::from_secs(60));
    let (lines, _) = mpsc::channel();
    let mut remote = super::Remote::new(
        rig.handle.connect().input,
        Stream {
            generation: 0,
            lines,
        },
        false,
    );
    let big = "x".repeat(LOG_BYTES / 3 + 1);
    for _ in 0..4 {
        remote.record(big.clone());
    }
    // the oldest two went, to stay within the bound
    assert_eq!((remote.base, remote.log.len()), (2, 2));
    assert!(remote.log_bytes <= LOG_BYTES);
    assert_eq!(remote.since(1), None, "gone from the log");
    assert_eq!(remote.since(2).map(|lines| lines.len()), Some(2));
    assert_eq!(remote.since(4), Some(vec![]), "had it all");
    assert_eq!(remote.since(5), None, "more than it was sent");
}

#[test]
fn a_tick_goes_down_the_stream_unlogged_and_a_resume_resends_none() {
    let rig = Rig::new(Duration::from_secs(60));
    let mut phone = rig.open(None);
    let client = phone.client;
    phone.until(|line| line["type"] == "hello");
    // what it has had: everything after it is in the log, to be resent
    let had = phone.count;

    // the tick goes down the stream as it comes
    let tick = Outbound::OutputTicks {
        sessions: vec!["s1".into()],
        workers: vec![],
    };
    assert!(rig.state.sort(client, &tick));
    phone.until(|line| *line == json!({"type":"output-ticks","sessions":["s1"]}));

    // a line the log keeps, after it
    rig.reply(
        client,
        json!({"type":"start","kind":"mover","location":"."}),
    );
    phone.until(|line| line["type"] == "session-started");
    drop(phone);
    let dropped = Instant::now();
    while rig.request(client, json!({"type":"ping"})).0 != 409 {
        assert!(dropped.elapsed() < WAIT, "the drop was never noticed");
        thread::sleep(Duration::from_millis(20));
    }

    // resent from the log: the line after `had` is the kept one, no tick
    let mut phone = rig.reopen(client, had);
    assert_eq!(phone.caught_up.as_deref(), Some("queued"));
    assert_eq!(phone.line()["type"], "hello");
    loop {
        let line = phone.line();
        assert_ne!(line["type"], "output-ticks", "{line}");
        if line["type"] == "session-started" {
            break;
        }
    }
}

#[test]
fn only_this_macs_own_loopback_is_loopback() {
    for peer in ["127.0.0.1:50123", "[::1]:50123", "[::ffff:127.0.0.1]:50123"] {
        assert!(is_loopback(peer), "{peer}");
    }
    for peer in ["192.0.2.7:50123", "[2001:db8::1]:50123", "[::ffff:192.0.2.7]:1", "unknown", ""] {
        assert!(!is_loopback(peer), "{peer}");
    }
}

#[test]
fn a_loopback_client_is_spoken_for_from_loopback_alone() {
    let rig = Rig::new(Duration::from_secs(60));
    let (ours, theirs) = UnixStream::pair().unwrap();
    let state = rig.state.clone();
    thread::spawn(move || state.stream(theirs, None, None, true));
    let queue = Remote::open(ours, None);
    let make = |method: &str, path: &str, id: u64| Request {
        method: method.to_owned(),
        path: path.to_owned(),
        query: [("client".to_owned(), id.to_string())].into(),
        headers: BTreeMap::new(),
        body: br#"{"type":"ping"}"#.to_vec(),
        content_length: 0,
        keep_alive: false,
    };
    // from elsewhere (a peer that is not loopback, or a headless
    // listener's tunnel), the id alone gets nothing: no request, no resume
    for (method, path) in [
        ("POST", REQUEST_PATH),
        ("GET", STREAM_PATH),
        ("DELETE", STREAM_PATH),
    ] {
        match rig.state.route(&make(method, path, queue.client), false) {
            Routed::Answer(response) => assert_eq!(response.status, 403, "{method}"),
            Routed::Stream(..) => panic!("{method} resumed a loopback client from elsewhere"),
        }
    }
    // from loopback it is answered
    match rig.state.route(&make("POST", REQUEST_PATH, queue.client), true) {
        Routed::Answer(response) => assert_ne!(response.status, 403),
        Routed::Stream(..) => panic!("a POST is answered"),
    }
    // and a client that is not a loopback one is as before
    match rig.state.route(&make("POST", REQUEST_PATH, 999_999), false) {
        Routed::Answer(response) => assert_ne!(response.status, 403),
        Routed::Stream(..) => panic!("a POST is answered"),
    }
}

/// a request for a remote client the test answers itself (`sort`), after
/// `after`: its status and body
fn slow_request(kind: &str, after: Duration) -> (u16, String) {
    let mut rig = Rig::new(Duration::from_secs(60));
    rig.state = Arc::new(State::limited(
        rig.handle.clone(),
        TOKEN,
        Limits {
            reply: Duration::from_millis(200),
            start_reply: Duration::from_secs(5),
            start_or_join_reply: Duration::from_secs(5),
            ..SHORT
        },
    ));
    let (lines, _keep) = mpsc::channel();
    let input = rig.handle.connect_remote_from(true).input;
    rig.state.remotes().insert(
        77,
        super::Remote::new(input, Stream { generation: 0, lines }, true),
    );
    let state = rig.state.clone();
    let body = json!({"type":kind,"req":"mine","microspace":"ms"}).to_string();
    let asker = thread::spawn(move || {
        let response = state.request(Some(77), body.as_bytes());
        (response.status, String::from_utf8(response.body).unwrap())
    });
    thread::sleep(after);
    let tag = rig.state.remotes()[&77].pending.keys().next().cloned();
    if let Some(tag) = tag {
        rig.state.sort(
            77,
            &Outbound::AgentStarted {
                req: Some(tag),
                address: "ms/scout".into(),
                session: "s1".into(),
            },
        );
    }
    asker.join().unwrap()
}

#[test]
fn a_queue_start_reply_slower_than_a_request_is_waited_for() {
    // past a request's wait (200 ms here, 10 s in the share), within a start's
    let (status, body) = slow_request("queue-start", Duration::from_millis(600));
    assert_eq!(status, 200, "{body}");
    let reply: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(reply["type"], "agent-started", "{reply}");
    assert_eq!(reply["req"], "mine", "the client's own req, not the listener's");
    assert_eq!(reply["address"], "ms/scout");
}

#[test]
fn a_start_or_join_reply_slower_than_a_request_is_waited_for() {
    // 220049: past a request's wait (200 ms here, 10 s in the share)
    for kind in ["start", "attach", "scratch-new", "scratch-note-new"] {
        let (status, body) = slow_request(kind, Duration::from_millis(600));
        assert_eq!(status, 200, "{kind}: {body}");
    }
}

#[test]
fn the_start_or_join_kinds_match_the_protocol_doc() {
    // the doc's line is the home of the list; the Rust list is a copy
    let doc = include_str!("../../../../docs/protocol.md");
    let line = doc
        .lines()
        .find(|line| line.starts_with("- **The reply over HTTP:**"))
        .expect("the reply-over-HTTP line");
    let section = doc
        .split(line)
        .nth(1)
        .unwrap()
        .lines()
        .take(3)
        .collect::<Vec<_>>()
        .join("\n");
    let listed: Vec<&str> = section
        .split("start-or-join kinds:")
        .nth(1)
        .expect("the doc lists `start-or-join kinds:`")
        .lines()
        .next()
        .unwrap()
        .split('`')
        .skip(1)
        .step_by(2)
        .collect();
    assert_eq!(listed, START_OR_JOIN_KINDS);
}

#[test]
fn any_other_request_gives_up_at_the_request_wait() {
    let (status, _) = slow_request("pause", Duration::from_millis(600));
    assert_eq!(status, 504);
}

#[test]
fn only_a_share_on_every_interface_has_a_queue_tool() {
    let rig = Rig::new(Duration::from_secs(60));
    let share = State::for_bind(rig.handle.clone(), TOKEN, Bind::All);
    let headless = State::for_bind(rig.handle.clone(), TOKEN, Bind::Loopback);
    for peer in ["127.0.0.1:50123", "[::1]:50123", "[::ffff:127.0.0.1]:50123"] {
        assert!(share.is_local(peer), "{peer}");
        // a tunnel's clients all arrive as loopback: none is the queue tool
        assert!(!headless.is_local(peer), "{peer}");
    }
    assert!(!share.is_local("192.0.2.7:50123"), "a peer elsewhere");
}

/// 114440: a start under high load took longer than 60 s; the hub's start
/// timeout is at least 180 s, and the HTTP hold stays 15 s above it
#[test]
fn the_queue_start_hold_outlasts_the_hubs_start_timeout() {
    assert!(Settings::DEFAULT_START_TIMEOUT >= Duration::from_secs(180));
    assert_eq!(
        START_REPLY_TIMEOUT,
        Settings::DEFAULT_START_TIMEOUT + Duration::from_secs(15)
    );
}
