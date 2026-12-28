//! Sharing: the network listener that `share` turns on, through which
//! remote clients (isoscope on a phone) watch and drive sessions as
//! macroscope does over stdio. The same protocol, carried over HTTP:
//!
//! - **The stream:** `GET /v1/stream` opens a long-lived response of JSON
//!   lines: first a `client` line with the client's id, then everything the
//!   hub sends the client except the replies to its requests (`hello`, the
//!   broadcasts, its sessions' events); a blank line every `KEEPALIVE` when
//!   nothing else is said. A dropped stream is a silent drop: the hub's grace
//!   applies, and `GET /v1/stream?client=ID` within it brings the client back
//! - **The log:** every stream line but `client`, `hello` and `output-ticks`
//!   is numbered and kept, up to `LOG_BYTES`, whether a stream is open or
//!   not (a client counts neither `hello` nor a tick). A client
//!   coming back with `&received=N` (the lines it has had) is resent from
//!   line `N` with no catch-up (`caught_up: "queued"`), since lines written
//!   into a connection that was already dead are lost unnoticed; without
//!   `received`, or with line `N` gone from the log, it gets the full
//!   catch-up (`caught_up: "replay"`)
//! - **Requests:** `POST /v1/request?client=ID`, the body one request; the
//!   response is its reply. The request's `req` is swapped for one of the
//!   listener's own, so its reply can be picked out of the client's lines,
//!   then given back on the reply. `input`, which has no reply unless it
//!   fails, is followed by a `ping`: a `pong` with no error before it is a
//!   `204`
//! - **Goodbye:** `DELETE /v1/stream?client=ID`: the client leaves cleanly
//! - **The token:** every request carries `Authorization: Bearer TOKEN`,
//!   compared in constant time, once its head is in and before its body is
//!   read; a request without it is refused and its connection closed
//! - **Limits** (204960): a head has `HEAD_DEADLINE`, a body
//!   `BODY_DEADLINE`, and the connections have caps (`gate`), so a peer
//!   without the token can hold neither a thread nor memory for long
//! - **Threads:** one accepting connections, one per connection, and one
//!   per remote client (its pump) sorting the hub's lines into replies and
//!   the stream; a stream's connection has a second, reading it only to
//!   hear the peer close it, so a drop is noticed at once, not at the next
//!   write

mod gate;
mod http;

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::hub::{ClientInput, HubHandle, Network};
use gate::{Caps, Gate, Slot};
use http::{HeadTime, Request, Response, Timed};
use macroharness_wire::kind::ClientId;
use macroharness_wire::wire::Outbound;

/// the stream's path: `GET` opens it, `DELETE` says goodbye
pub const STREAM_PATH: &str = "/v1/stream";
/// the requests' path: `POST`, one request per body
pub const REQUEST_PATH: &str = "/v1/request";
/// how often a quiet stream gets a blank line, so a dead peer is found out
pub const KEEPALIVE: Duration = Duration::from_secs(15);
/// how long a request waits for its reply
pub const REPLY_TIMEOUT: Duration = Duration::from_secs(10);
/// how long a `queue-start` waits for its reply: the hub answers when the
/// new MICA announces its conversation, within its start timeout (180 s),
/// and this is that and 15 s more
pub const START_REPLY_TIMEOUT: Duration = Duration::from_secs(195);
/// how long a request that starts or joins a session waits for its reply: a
/// ceiling for the hub's backlog, not an expected wait (220049). A plain
/// `start` is answered at spawn, so its wait is the hub's queue lag plus the
/// spawn work; a hub silent for 10 minutes is hung, not slow. The same
/// ceiling as FXMacroscope's wait after 175830
pub const START_OR_JOIN_REPLY_TIMEOUT: Duration = Duration::from_secs(600);
/// the kinds of request that start or join a session, and so wait
/// `START_OR_JOIN_REPLY_TIMEOUT`. The home of this list is `docs/protocol.md`,
/// "The reply over HTTP"; scki's `startOrJoinKinds` is a copy of it (two
/// languages in two repos), and a kind added here is not caught there
pub const START_OR_JOIN_KINDS: [&str; 4] =
    ["start", "attach", "scratch-new", "scratch-note-new"];
/// how long a kept-alive connection may sit idle between requests
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// how long a request's head may take: from the accept, or on a kept-alive
/// connection from the next request's first byte
pub const HEAD_DEADLINE: Duration = Duration::from_secs(10);
/// how long a request's body may take, from the end of its head
pub const BODY_DEADLINE: Duration = Duration::from_secs(30);
/// how long a refused connection is drained before it closes, so the peer
/// reads the refusal rather than a reset
const DRAIN_TIME: Duration = Duration::from_secs(1);
/// the most a refused connection is drained of
const DRAIN_BYTES: usize = 64 * 1024;
/// how long a write may block before the peer counts as gone
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
/// the most a client's log keeps, in bytes of its lines: the oldest go first
pub const LOG_BYTES: usize = 4 * 1024 * 1024;

/// the listener, as the hub drives it (`Network`)
pub struct Sharing {
    hub: HubHandle,
    live: Option<Live>,
}

/// a listener that is on
struct Live {
    port: u16,
    /// where to connect to wake the accepting thread
    wake: SocketAddr,
    state: Arc<State>,
    accept: JoinHandle<()>,
}

/// where a listener binds
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bind {
    /// every interface, IPv6 and IPv4 both where the system has IPv6 (what `share` does)
    All,
    /// IPv4 loopback alone (the headless harness's: a tunnel is the way in)
    Loopback,
}

impl Sharing {
    pub fn new(hub: HubHandle) -> Self {
        Self { hub, live: None }
    }

    /// listen on `port` (with none, any free one) as `bind` says, or keep
    /// listening if already on it, with `token` from now on; returns the port
    pub fn listen(&mut self, bind: Bind, port: Option<u16>, token: &str) -> Result<u16, String> {
        if let Some(live) = &self.live {
            if port.is_none_or(|port| port == live.port) {
                *live
                    .state
                    .token
                    .write()
                    .unwrap_or_else(PoisonError::into_inner) = token.into();
                return Ok(live.port);
            }
            return Err(format!(
                "already sharing on port {}: unshare first",
                live.port
            ));
        }
        let listener = bind_to(bind, port.unwrap_or(0))?;
        let local = listener
            .local_addr()
            .map_err(|err| format!("no address for the listener: {err}"))?;
        let wake = match local {
            SocketAddr::V6(_) => SocketAddr::from((Ipv6Addr::LOCALHOST, local.port())),
            SocketAddr::V4(_) => SocketAddr::from((Ipv4Addr::LOCALHOST, local.port())),
        };
        let state = Arc::new(State::for_bind(self.hub.clone(), token, bind));
        let accept = {
            let state = state.clone();
            thread::spawn(move || accept(listener, state))
        };
        self.live = Some(Live {
            port: local.port(),
            wake,
            state,
            accept,
        });
        Ok(local.port())
    }
}

impl Network for Sharing {
    fn share(&mut self, port: Option<u16>, token: &str) -> Result<u16, String> {
        self.listen(Bind::All, port, token)
    }

    fn unshare(&mut self) {
        let Some(live) = self.live.take() else {
            return;
        };
        live.state.stop();
        // the accepting thread wakes for this connection, sees it is stopping, and ends
        if TcpStream::connect_timeout(&live.wake, Duration::from_secs(1)).is_ok() {
            let _ = live.accept.join();
        }
    }
}

/// a connection the listener serves: a TCP stream (a Unix socket in the
/// tests, where the sandbox won't let them listen)
trait Connection: Timed + Send + Sized + 'static {
    fn try_clone(&self) -> io::Result<Self>;
    fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()>;
    fn shutdown(&self) -> io::Result<()>;
    /// the write side alone, so the peer reads to the end of a refusal
    fn shutdown_write(&self) -> io::Result<()>;
    /// the peer's address, for an `access` `refused`
    fn peer(&self) -> String;
}

impl Timed for TcpStream {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        TcpStream::set_read_timeout(self, timeout)
    }
}

impl Connection for TcpStream {
    fn try_clone(&self) -> io::Result<Self> {
        TcpStream::try_clone(self)
    }

    fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        TcpStream::set_write_timeout(self, timeout)
    }

    fn shutdown(&self) -> io::Result<()> {
        TcpStream::shutdown(self, Shutdown::Both)
    }

    fn shutdown_write(&self) -> io::Result<()> {
        TcpStream::shutdown(self, Shutdown::Write)
    }

    fn peer(&self) -> String {
        self.peer_addr()
            .map_or_else(|_| "unknown".to_owned(), |addr| addr.to_string())
    }
}

fn bind_to(bind: Bind, port: u16) -> Result<TcpListener, String> {
    match bind {
        // every interface: IPv6 and IPv4 both, where the system has IPv6
        Bind::All => TcpListener::bind((Ipv6Addr::UNSPECIFIED, port))
            .or_else(|_| TcpListener::bind((Ipv4Addr::UNSPECIFIED, port))),
        Bind::Loopback => TcpListener::bind((Ipv4Addr::LOCALHOST, port)),
    }
    .map_err(|err| format!("can't listen on port {port}: {err}"))
}

fn accept(listener: TcpListener, state: Arc<State>) {
    for conn in listener.incoming() {
        if state.stopping.load(Ordering::SeqCst) {
            break;
        }
        match conn {
            Ok(conn) => {
                let _ = conn.set_nodelay(true);
                if let Ok(peer) = conn.peer_addr() {
                    state.admit(conn, peer.ip());
                }
            }
            // out of descriptors, say: don't spin
            Err(_) => thread::sleep(Duration::from_millis(50)),
        }
    }
}

/// what one listener shares among its threads
struct State {
    hub: HubHandle,
    token: RwLock<String>,
    stopping: AtomicBool,
    remotes: Mutex<BTreeMap<ClientId, Remote>>,
    /// for the listener's own `req`s, and the streams' generations
    next_tag: AtomicU64,
    /// the caps on its connections
    gate: Arc<Gate>,
    limits: Limits,
    /// a loopback client may `queue-start`: not on the headless harness,
    /// whose every client (a tunnel's too) arrives as loopback
    queue_start: bool,
}

/// how long a request may take to come in (the tests' are shorter)
#[derive(Debug, Clone, Copy)]
struct Limits {
    head: Duration,
    body: Duration,
    /// a request's reply, a `queue-start`'s, and a start-or-join kind's
    reply: Duration,
    start_reply: Duration,
    start_or_join_reply: Duration,
}

impl Limits {
    const SHARE: Self = Self {
        head: HEAD_DEADLINE,
        body: BODY_DEADLINE,
        reply: REPLY_TIMEOUT,
        start_reply: START_REPLY_TIMEOUT,
        start_or_join_reply: START_OR_JOIN_REPLY_TIMEOUT,
    };
}

/// one remote client
struct Remote {
    input: ClientInput,
    /// its stream, while one is open
    stream: Option<Stream>,
    /// requests waiting for their replies, by the listener's `req`
    pending: HashMap<String, Sender<Value>>,
    /// the client's `hello`, said again on a resume from the log
    hello: Option<String>,
    /// its stream lines, numbered from `base`, for a resume
    log: VecDeque<String>,
    base: u64,
    log_bytes: usize,
    /// it came from this Mac's loopback (and `queue-start` is on): only a
    /// peer on loopback may speak for it
    loopback: bool,
}

impl Remote {
    fn new(input: ClientInput, stream: Stream, loopback: bool) -> Self {
        Self {
            loopback,
            input,
            stream: Some(stream),
            pending: HashMap::new(),
            hello: None,
            log: VecDeque::new(),
            base: 0,
            log_bytes: 0,
        }
    }

    /// one more stream line, kept; the oldest go past `LOG_BYTES`
    fn record(&mut self, line: String) {
        self.log_bytes += line.len();
        self.log.push_back(line);
        while self.log_bytes > LOG_BYTES {
            let Some(old) = self.log.pop_front() else {
                break;
            };
            self.log_bytes -= old.len();
            self.base += 1;
        }
    }

    /// the lines after the first `received`, if the log still has them all
    fn since(&self, received: u64) -> Option<Vec<String>> {
        let skip = usize::try_from(received.checked_sub(self.base)?).ok()?;
        (skip <= self.log.len()).then(|| self.log.iter().skip(skip).cloned().collect())
    }
}

struct Stream {
    /// which of the client's streams it is: only the latest may lose it
    generation: u64,
    lines: Sender<String>,
}

/// what a request comes to
enum Routed {
    Answer(Response),
    /// the client to resume, and how many lines it has had
    Stream(Option<ClientId>, Option<u64>),
}

/// whether a peer address (`ip:port`, as `Connection::peer` gives it) is
/// this Mac's own loopback, an IPv4-mapped IPv6 one included
fn is_loopback(peer: &str) -> bool {
    peer.parse::<SocketAddr>().is_ok_and(|addr| match addr.ip() {
        IpAddr::V6(v6) => v6
            .to_ipv4_mapped()
            .map_or_else(|| v6.is_loopback(), |v4| v4.is_loopback()),
        ip => ip.is_loopback(),
    })
}

impl State {
    fn new(hub: HubHandle, token: &str) -> Self {
        Self::limited(hub, token, Limits::SHARE)
    }

    /// the state of a listener bound as `bind`: only a share on every
    /// interface offers `queue-start`; the headless harness's tunnel makes
    /// every client loopback
    fn for_bind(hub: HubHandle, token: &str, bind: Bind) -> Self {
        let mut state = Self::new(hub, token);
        state.queue_start = bind == Bind::All;
        state
    }

    /// whether a client from `peer` is the queue tool's: on loopback, where
    /// `queue-start` is offered
    fn is_local(&self, peer: &str) -> bool {
        self.queue_start && is_loopback(peer)
    }

    fn limited(hub: HubHandle, token: &str, limits: Limits) -> Self {
        Self {
            hub,
            token: RwLock::new(token.into()),
            stopping: AtomicBool::new(false),
            remotes: Mutex::new(BTreeMap::new()),
            next_tag: AtomicU64::new(1),
            gate: Gate::new(Caps::SHARE),
            limits,
            queue_start: true,
        }
    }

    /// no more requests; every stream ends, and requests waiting for a
    /// reply fail
    fn stop(&self) {
        self.stopping.store(true, Ordering::SeqCst);
        self.remotes().clear();
    }

    fn remotes(&self) -> MutexGuard<'_, BTreeMap<ClientId, Remote>> {
        self.remotes.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn tag(&self) -> u64 {
        self.next_tag.fetch_add(1, Ordering::SeqCst)
    }

    /// a connection accepted from `peer`: served on a thread of its own, or,
    /// past a cap (`Gate`), closed at once; whether it is served
    fn admit(self: &Arc<Self>, conn: impl Connection, peer: IpAddr) -> bool {
        let Some(slot) = self.gate.enter(peer) else {
            return false;
        };
        let state = self.clone();
        thread::spawn(move || state.serve(conn, slot));
        true
    }

    /// one connection: its requests in turn, while it is kept alive, each
    /// head within its deadline, screened, then its body within its own;
    /// `slot` holds the connection's place in the gate until it ends
    fn serve(self: Arc<Self>, mut conn: impl Connection, mut slot: Slot) {
        let _ = conn.set_write_timeout(Some(WRITE_TIMEOUT));
        let mut buf = Vec::new();
        let peer = conn.peer();
        let mut time = HeadTime::By(Instant::now() + self.limits.head);
        loop {
            let mut request = match http::read_head(&mut conn, &mut buf, time) {
                Ok(Some(request)) => request,
                Ok(None) => return,
                Err(refusal) => return refuse(conn, &refusal),
            };
            if self.stopping.load(Ordering::SeqCst) {
                return;
            }
            if let Some(refusal) = self.screen(&request, &peer) {
                return refuse(conn, &refusal);
            }
            slot.authenticate();
            let by = Instant::now() + self.limits.body;
            if !http::read_body(&mut conn, &mut buf, &mut request, by) {
                return;
            }
            let keep_alive = request.keep_alive;
            let local = self.is_local(&peer);
            match self.route(&request, local) {
                Routed::Stream(client, received) => {
                    return self.stream(conn, client, received, local)
                }
                Routed::Answer(response) => {
                    if response.write(&mut conn, keep_alive).is_err() || !keep_alive {
                        return;
                    }
                }
            }
            time = HeadTime::After {
                idle: IDLE_TIMEOUT,
                head: self.limits.head,
            };
        }
    }

    /// a request turned away on its head, before its body is read: a path
    /// other than the stream's and the requests' is a 404 before the token
    /// is checked, so a tokenless reach check (`GET /`) is neither refused
    /// nor audited; one without the token is a 401, told to the hub
    /// (`HubHandle::refused`): the peer and the path, never the token given
    fn screen(&self, request: &Request, peer: &str) -> Option<Response> {
        let path = request.path.as_str();
        if path != STREAM_PATH && path != REQUEST_PATH {
            return Some(Response::error(404, format!("nothing at {path}")));
        }
        if !self.authorised(request) {
            self.hub.refused(peer, path);
            return Some(
                Response::error(401, "a request needs the share's token, as a bearer token")
                    .with_header("WWW-Authenticate", "Bearer"),
            );
        }
        None
    }

    /// a screened request's answer
    fn route(&self, request: &Request, local: bool) -> Routed {
        let client = match request.query.get("client") {
            None => None,
            Some(text) => match text.parse::<ClientId>() {
                Ok(client) => Some(client),
                Err(_) => {
                    return Routed::Answer(Response::error(
                        400,
                        format!("`client` is a client's id, a number, not {text:?}"),
                    ))
                }
            },
        };
        // a loopback client is spoken for from loopback alone: its id is
        // no secret, and a resume would take over its flag
        let theirs = client.is_some_and(|id| self.remotes().get(&id).is_some_and(|r| r.loopback));
        if theirs && !local {
            return Routed::Answer(Response::error(
                403,
                "that client is the queue tool's: its connection came from loopback",
            ));
        }
        let received = match request.query.get("received") {
            None => None,
            Some(text) => match text.parse::<u64>() {
                Ok(received) => Some(received),
                Err(_) => {
                    return Routed::Answer(Response::error(
                        400,
                        format!("`received` is a count of lines, not {text:?}"),
                    ))
                }
            },
        };
        let answer = match (request.method.as_str(), request.path.as_str()) {
            ("GET", STREAM_PATH) => return Routed::Stream(client, received),
            ("DELETE", STREAM_PATH) => self.goodbye(client),
            ("POST", REQUEST_PATH) => self.request(client, &request.body),
            (_, STREAM_PATH) => {
                Response::error(405, "the stream is GET (open) or DELETE (goodbye)")
                    .with_header("Allow", "GET, DELETE")
            }
            (_, REQUEST_PATH) => {
                Response::error(405, "a request is POSTed").with_header("Allow", "POST")
            }
            (_, path) => unreachable!("{path} is answered 404 by `screen`"),
        };
        Routed::Answer(answer)
    }

    fn authorised(&self, request: &Request) -> bool {
        let Some(given) = request.headers.get("authorization").and_then(|value| {
            let (scheme, token) = value.split_once(' ')?;
            scheme.eq_ignore_ascii_case("bearer").then(|| token.trim())
        }) else {
            return false;
        };
        let token = self.token.read().unwrap_or_else(PoisonError::into_inner);
        same(given.as_bytes(), token.as_bytes())
    }

    /// the stream for `wanted`, if it is still here (resent from its log
    /// after the `received` lines it has had, if it can be); else a new
    /// client's
    fn stream(
        self: Arc<Self>,
        mut conn: impl Connection,
        wanted: Option<ClientId>,
        received: Option<u64>,
        loopback: bool,
    ) {
        let (lines, rx) = mpsc::channel();
        let stream = Stream {
            generation: self.tag(),
            lines,
        };
        let generation = stream.generation;
        let (client, resumed, input, missed) = {
            let mut remotes = self.remotes();
            match wanted.and_then(|id| remotes.get_mut(&id).map(|remote| (id, remote))) {
                Some((client, remote)) => {
                    // what it missed, taken with the stream put in place, so
                    // what comes next follows it
                    let missed =
                        received
                            .and_then(|received| remote.since(received))
                            .map(|lines| {
                                remote
                                    .hello
                                    .iter()
                                    .cloned()
                                    .chain(lines)
                                    .collect::<Vec<_>>()
                            });
                    // a stream it still had ends: its sender goes
                    remote.stream = Some(stream);
                    (client, true, remote.input.clone(), missed)
                }
                None => {
                    let handle = self.hub.connect_remote_from(loopback);
                    let client = handle.id();
                    remotes.insert(client, Remote::new(handle.input.clone(), stream, loopback));
                    let state = self.clone();
                    let output = handle.output;
                    thread::spawn(move || state.pump(client, output));
                    (client, false, handle.input, None)
                }
            }
        };
        if let Ok(mut reader) = conn.try_clone() {
            let state = self.clone();
            thread::spawn(move || {
                let _ = reader.set_read_timeout(None);
                let mut sink = [0u8; 1024];
                // the client sends nothing on its stream: an end is the peer gone
                while matches!(reader.read(&mut sink), Ok(n) if n > 0) {}
                state.lost(client, generation);
            });
        }
        let mut first = json!({"type":"client","client":client,"resumed":resumed});
        if resumed {
            let how = if missed.is_some() { "queued" } else { "replay" };
            first["caught_up"] = how.into();
        }
        let mut said = first.to_string() + "\n";
        for line in missed.iter().flatten() {
            said.push_str(line);
            said.push('\n');
        }
        let mut alive = http::start_stream(&mut conn)
            .and_then(|()| http::chunk(&mut conn, said.as_bytes()))
            .is_ok();
        match (resumed, missed.is_some()) {
            (true, true) => input.resume_without_catch_up(),
            // after the stream is in place, so the catch-up goes down it
            (true, false) => input.resume(),
            (false, _) => {}
        }
        while alive {
            alive = match rx.recv_timeout(KEEPALIVE) {
                Ok(line) => http::chunk(&mut conn, (line + "\n").as_bytes()).is_ok(),
                Err(RecvTimeoutError::Timeout) => http::chunk(&mut conn, b"\n").is_ok(),
                Err(RecvTimeoutError::Disconnected) => {
                    // replaced, said goodbye, unshared, or let go: the response ends cleanly
                    let _ = http::end_stream(&mut conn);
                    break;
                }
            };
        }
        if !alive {
            self.lost(client, generation);
        }
        // the reader's read ends too
        let _ = conn.shutdown();
    }

    /// `client`'s stream `generation` is gone without a word: a silent drop,
    /// unless the client has a newer stream, or has gone
    fn lost(&self, client: ClientId, generation: u64) {
        if let Some(remote) = self.remotes().get_mut(&client) {
            if remote
                .stream
                .as_ref()
                .is_some_and(|stream| stream.generation == generation)
            {
                // its sender goes, so the stream's writer ends too
                remote.stream = None;
                remote.input.lose();
            }
        }
    }

    /// the hub's lines for `client`: replies to the requests waiting for
    /// them, the rest down its stream (dropped while it has none); ends
    /// when the hub lets the client go
    fn pump(self: Arc<Self>, client: ClientId, output: Receiver<Outbound>) {
        for out in output {
            if !self.sort(client, &out) {
                return;
            }
        }
        self.remotes().remove(&client);
    }

    /// one of the hub's lines for `client`: a reply to its waiting request,
    /// else down its stream (and into its log, but `hello` and the ticks);
    /// false once the client is gone
    fn sort(&self, client: ClientId, out: &Outbound) -> bool {
        let mut remotes = self.remotes();
        let Some(remote) = remotes.get_mut(&client) else {
            return false;
        };
        if let Some(waiter) = out.req().and_then(|req| remote.pending.remove(req)) {
            let reply = serde_json::to_value(out).expect("an outbound line always serialises");
            let _ = waiter.send(reply);
        } else {
            let line = out.to_line();
            match out {
                Outbound::Hello { .. } => {
                    remote.hello.get_or_insert_with(|| line.clone());
                }
                // never numbered: a client doesn't count them, and a resume
                // doesn't resend them (a lost tick only loses a spin)
                Outbound::OutputTicks { .. } => {}
                _ => remote.record(line.clone()),
            }
            if let Some(stream) = &remote.stream {
                let _ = stream.lines.send(line);
            }
        }
        true
    }

    /// one request, sent on for `client`; its reply, once it comes
    fn request(&self, client: Option<ClientId>, body: &[u8]) -> Response {
        let Some(client) = client else {
            return Response::error(400, "a request names its client: `?client=ID`");
        };
        let Ok(Value::Object(mut fields)) = serde_json::from_slice::<Value>(body) else {
            return Response::error(400, "a request's body is one request, a JSON object");
        };
        let theirs = fields.remove("req");
        let is_input = fields.get("type").and_then(Value::as_str) == Some("input");
        let kind = fields.get("type").and_then(Value::as_str);
        let is_start = kind == Some("queue-start");
        let starts_or_joins = kind.is_some_and(|kind| START_OR_JOIN_KINDS.contains(&kind));
        let tag = format!("http-{}", self.tag());
        let barrier = is_input.then(|| format!("http-{}", self.tag()));
        fields.insert("req".into(), tag.clone().into());
        let (tx, rx) = mpsc::channel();
        {
            let mut remotes = self.remotes();
            let Some(remote) = remotes.get_mut(&client) else {
                return Response::error(409, format!("no client {client}: open the stream"));
            };
            if remote.stream.is_none() {
                return Response::error(
                    409,
                    format!("client {client}'s stream is closed: open it again"),
                );
            }
            remote.pending.insert(tag.clone(), tx.clone());
            remote.input.send(&Value::Object(fields));
            if let Some(barrier) = &barrier {
                remote.pending.insert(barrier.clone(), tx);
                remote.input.send(&json!({"type":"ping","req":barrier}));
            }
        }
        let wait = if is_start {
            self.limits.start_reply
        } else if starts_or_joins {
            self.limits.start_or_join_reply
        } else {
            self.limits.reply
        };
        let deadline = Instant::now() + wait;
        let mut reply = None;
        loop {
            match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(value) => {
                    let req = value.get("req").and_then(Value::as_str);
                    if barrier.is_some() && req == barrier.as_deref() {
                        break;
                    }
                    reply = Some(value);
                    if barrier.is_none() {
                        break;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {
                    if let Some(remote) = self.remotes().get_mut(&client) {
                        remote.pending.remove(&tag);
                        if let Some(barrier) = &barrier {
                            remote.pending.remove(barrier);
                        }
                    }
                    return Response::error(504, "no reply in time");
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Response::error(503, format!("client {client} is gone"));
                }
            }
        }
        match reply {
            None => Response::empty(204),
            Some(mut reply) => {
                if let Value::Object(fields) = &mut reply {
                    match theirs {
                        Some(req) => fields.insert("req".into(), req),
                        None => fields.remove("req"),
                    };
                }
                Response::json(200, &reply)
            }
        }
    }

    /// `client` leaves cleanly: its stream ends, and it detaches from everything
    fn goodbye(&self, client: Option<ClientId>) -> Response {
        let Some(client) = client else {
            return Response::error(400, "a goodbye names its client: `?client=ID`");
        };
        let Some(remote) = self.remotes().remove(&client) else {
            return Response::error(409, format!("no client {client}"));
        };
        remote.input.close();
        Response::empty(204)
    }
}

/// `refusal` sent, and the connection closed: its write side first, then
/// what the peer still sends drained for at most `DRAIN_TIME` or
/// `DRAIN_BYTES`, so the peer reads the refusal rather than a reset
fn refuse(mut conn: impl Connection, refusal: &Response) {
    if refusal.write(&mut conn, false).is_err() || conn.shutdown_write().is_err() {
        return;
    }
    let by = Instant::now() + DRAIN_TIME;
    let mut drained = 0;
    let mut sink = [0u8; 16 * 1024];
    while drained < DRAIN_BYTES {
        let Some(wait) = http::until(by) else {
            break;
        };
        if conn.set_read_timeout(Some(wait)).is_err() {
            break;
        }
        match conn.read(&mut sink) {
            Ok(0) | Err(_) => break,
            Ok(n) => drained += n,
        }
    }
}

/// `a == b`, taking the same time wherever they differ (their lengths aside)
fn same(a: &[u8], b: &[u8]) -> bool {
    let mut diff = a.len() ^ b.len();
    for i in 0..a.len().max(b.len()) {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        diff |= usize::from(x ^ y);
    }
    std::hint::black_box(diff) == 0
}

#[cfg(test)]
mod tests;
