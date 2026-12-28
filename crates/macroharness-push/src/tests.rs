//! The push module alone: tokens, the key's settings, the provider token,
//! the payloads, what APNs's answers mean; and `ApnsPusher` against a
//! stand-in APNs endpoint (HTTP/2 over a Unix socket in a temporary
//! folder, so they run in MICA's sandbox).

use std::collections::VecDeque;
use std::os::unix::net::UnixListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use p256::ecdsa::signature::Verifier;
use p256::ecdsa::VerifyingKey;
use p256::pkcs8::{EncodePrivateKey, LineEnding};

use super::*;


const PHONE: &str = "a1b2c3d4e5f60718";

fn key() -> SigningKey {
    SigningKey::from_slice(&[7u8; 32]).unwrap()
}

/// the key in the `.p8`'s form, made from the same fixed scalar
fn pem() -> String {
    (*key().to_pkcs8_pem(LineEnding::LF).unwrap()).clone()
}

/// `apns.toml` and the key beside it, in a folder of their own
fn config_dir() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("AuthKey_ABC123DEFG.p8"), pem()).unwrap();
    let file = dir.path().join("apns.toml");
    fs::write(
        &file,
        "key-id = \"ABC123DEFG\"\nteam-id = \"TEAM123456\"\nkey-file = \"AuthKey_ABC123DEFG.p8\"\ntopic = \"au.fjcp.fx-isoscope\"\n",
    )
    .unwrap();
    (dir, file)
}

fn alert(device: Device) -> Push {
    Push {
        device,
        message: Message::Alert {
            text: "tabs needs your approval".into(),
            collapse_id: "s3".into(),
            category: None,
        },
        badge: 2,
        thread_id: "/home/user/dev/fx-agents".into(),
        custom: json!({"session": "s3"}),
    }
}

fn phone(environment: Environment) -> Device {
    Device::new(PHONE.into(), environment)
}

#[test]
fn a_stand_in_endpoint_must_be_http_https_or_unix() {
    assert!(check_endpoint("http://localhost:1").is_ok());
    assert!(check_endpoint("https://example.com").is_ok());
    assert!(check_endpoint("unix:/tmp/x").is_ok());
    for bad in ["ftp://example.com", "localhost:1", "", "file:///tmp/x"] {
        let err = check_endpoint(bad).unwrap_err();
        assert!(err.contains("stand-in endpoint"), "{bad:?}: {err}");
    }
    // (the shipped harness takes no endpoint at all: `start` has none)
}

#[test]
fn a_phones_features_are_kept_and_an_older_record_reads_with_none() {
    let old: Device =
        serde_json::from_value(json!({"token": PHONE, "environment": "sandbox"})).unwrap();
    assert_eq!(old, phone(Environment::Sandbox));
    assert!(!old.offers(ENDED_ALERT));
    assert_eq!(
        serde_json::to_value(&old).unwrap(),
        json!({"token": PHONE, "environment": "sandbox"})
    );
    let new = Device {
        features: vec![ENDED_ALERT.into()],
        ..old
    };
    assert!(new.offers(ENDED_ALERT));
    let again: Device = serde_json::from_value(serde_json::to_value(&new).unwrap()).unwrap();
    assert_eq!(again, new);
}

#[test]
fn a_quiet_end_alert_replaces_the_ask_with_no_sound() {
    let push = Push {
        message: Message::Quiet {
            text: "Answered on the Mac".into(),
            collapse_id: "s3".into(),
        },
        badge: 1,
        ..alert(phone(Environment::Sandbox))
    };
    assert_eq!(
        push.payload(),
        json!({
            "aps": {
                "alert": {"body": "Answered on the Mac"},
                "interruption-level": "passive",
                "badge": 1,
                "thread-id": "/home/user/dev/fx-agents",
            },
            "fx": {"session": "s3"},
        })
    );
    assert_eq!(
        push.headers("t"),
        [
            ("apns-topic", "t".to_owned()),
            ("apns-push-type", "alert".into()),
            ("apns-priority", "10".into()),
            ("apns-collapse-id", "s3".into()),
        ]
    );
}

#[test]
fn a_token_is_hex_kept_lower_case_and_never_logged_whole() {
    assert_eq!(Device::token_of(" A1B2c3 ").unwrap(), "a1b2c3");
    for bad in ["", "not hex", "a1-b2", &"a".repeat(MAX_TOKEN + 1)] {
        assert!(Device::token_of(bad).is_err(), "{bad:?}");
    }
    // no digit of the token: the first eight hex digits of its SHA-256
    assert_eq!(short(PHONE), "b82efc46");
    assert_eq!(short("ab"), "fb8e20fc");
    assert!(!PHONE.contains(&short(PHONE)));
}

#[test]
fn the_settings_name_the_key_beside_them() {
    let (dir, file) = config_dir();
    let config = Config::load(&file).unwrap().unwrap();
    assert_eq!(
        config,
        Config {
            key_id: "ABC123DEFG".into(),
            team_id: "TEAM123456".into(),
            key_file: dir.path().join("AuthKey_ABC123DEFG.p8"),
            topic: "au.fjcp.fx-isoscope".into(),
        }
    );
    assert_eq!(config.key().unwrap(), key());

    // no file: pushes are off, which is no error
    assert_eq!(Config::load(&dir.path().join("none.toml")).unwrap(), None);
    // a file that won't read, or names no key, is
    fs::write(&file, "key-id = \"x\"\nsecret = 1\n").unwrap();
    assert!(Config::load(&file).is_err());
    let missing = Config {
        key_file: dir.path().join("none.p8"),
        ..config.clone()
    };
    assert!(missing.key().is_err());
    fs::write(dir.path().join("bad.p8"), "not a key").unwrap();
    let bad = Config {
        key_file: dir.path().join("bad.p8"),
        ..config
    };
    assert!(bad.key().unwrap_err().contains("not a P-256 key"));
}

#[test]
fn a_secrets_folder_is_matched_anywhere_in_any_case() {
    for (path, pattern) in [
        (
            "/a/.microspace/secrets/apns.toml",
            Some(SECRETS_PATTERNS[0]),
        ),
        ("/a/b/.MacroSpace/Secrets/k.p8", Some(SECRETS_PATTERNS[1])),
        ("/.microspace/SECRETS", Some(SECRETS_PATTERNS[0])),
        ("/a/.microspace/x/secrets/k.p8", None),
        ("/a/microspace/secrets/k.p8", None),
        ("/a/.microspace/secrets-old/k.p8", None),
        ("/u/.config/fx-agents/secrets/apns/apns.toml", None),
        // `..` as written is not resolved: only `canonicalize` sees through
        // it, and that needs the file to exist (a missing one won't read)
        ("/a/.microspace/x/../secrets/k.p8", None),
    ] {
        assert_eq!(secrets_pattern(Path::new(path)), pattern, "{path}");
    }
}

#[test]
fn a_link_into_a_secrets_folder_is_matched_where_it_leads() {
    let real = |to: &'static str| move |_: &Path| Some(PathBuf::from(to));
    let link = Path::new("/a/keys/k.p8");
    assert_eq!(
        secrets_pattern_with(link, real("/b/.microspace/Secrets/k.p8")),
        Some(SECRETS_PATTERNS[0])
    );
    assert_eq!(secrets_pattern_with(link, real("/b/keys/k.p8")), None);
    assert_eq!(secrets_pattern_with(link, |_| None), None);
    // as written first: no need to resolve
    let inside = Path::new("/a/.macrospace/secrets/k.p8");
    assert_eq!(
        secrets_pattern_with(inside, |_| panic!("resolved")),
        Some(SECRETS_PATTERNS[1])
    );
    // the real resolver follows a real link (here to no secrets folder)
    let (dir, file) = config_dir();
    let linked = dir.path().join("linked.toml");
    std::os::unix::fs::symlink(&file, &linked).unwrap();
    assert_eq!(secrets_pattern(&linked), None);
}

#[test]
fn settings_or_a_key_in_a_secrets_folder_are_refused_unread() {
    // (the sandbox lets no test make a secrets folder, so none exists: the
    // refusal comes before any read)
    let (dir, _) = config_dir();
    let inside = dir.path().join("space/.macrospace/secrets/apns.toml");
    assert!(Config::load(&inside)
        .unwrap_err()
        .contains(".macrospace/secrets/"));
    // a key it names there, relative or absolute
    let secrets = dir.path().join("space/.MICROSPACE/secrets");
    let file = dir.path().join("apns.toml");
    for key in [
        "space/.MICROSPACE/secrets/k.p8".to_owned(),
        secrets.join("k.p8").display().to_string(),
    ] {
        fs::write(
            &file,
            format!("key-id = \"A\"\nteam-id = \"B\"\nkey-file = \"{key}\"\ntopic = \"t\"\n"),
        )
        .unwrap();
        let err = Config::load(&file).unwrap_err();
        assert!(err.contains("is under"), "{key}: {err}");
        // `--check-data` names the key, not the settings, as the fault
        let findings = Config::check_data(&file);
        assert_eq!(findings.len(), 1, "{key}: {findings:?}");
        assert_eq!(findings[0].0, secrets.join("k.p8"), "{key}");
        assert!(findings[0].1.starts_with("is under "), "{findings:?}");
    }
    let config = Config {
        key_id: "A".into(),
        team_id: "B".into(),
        key_file: secrets.join("k.p8"),
        topic: "t".into(),
    };
    assert!(config.key().unwrap_err().contains("is under"));
}

#[test]
fn the_provider_token_is_an_es256_jwt_the_key_signed() {
    let token = jwt(&key(), "ABC123DEFG", "TEAM123456", 1_762_800_000);
    let parts: Vec<&str> = token.split('.').collect();
    assert_eq!(parts.len(), 3);
    let decode = |part: &str| -> Value {
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(part).unwrap()).unwrap()
    };
    assert_eq!(decode(parts[0]), json!({"alg":"ES256","kid":"ABC123DEFG"}));
    assert_eq!(
        decode(parts[1]),
        json!({"iss":"TEAM123456","iat":1_762_800_000})
    );
    let signature = Signature::from_slice(&URL_SAFE_NO_PAD.decode(parts[2]).unwrap()).unwrap();
    let signed = format!("{}.{}", parts[0], parts[1]);
    VerifyingKey::from(&key())
        .verify(signed.as_bytes(), &signature)
        .expect("the key's signature");
}

#[test]
fn the_provider_token_is_reused_until_it_nears_an_hour_or_expires() {
    let mut token = ProviderToken::new(key(), "ABC123DEFG", "TEAM123456");
    let start = Instant::now();
    let first = token.get(start);
    assert_eq!(token.get(start + TOKEN_LIFE / 2), first);
    assert_eq!(token.made.as_ref().unwrap().0, start, "not made again");
    token.get(start + TOKEN_LIFE);
    assert_eq!(
        token.made.as_ref().unwrap().0,
        start + TOKEN_LIFE,
        "renewed"
    );
    token.expire();
    assert!(token.made.is_none());
    token.get(start + TOKEN_LIFE);
    assert!(token.made.is_some());
}

#[test]
fn an_alert_and_a_background_push_say_what_apns_needs() {
    let push = alert(phone(Environment::Sandbox));
    assert_eq!(
        push.payload(),
        json!({
            "aps": {
                "alert": {"body": "tabs needs your approval"},
                "sound": "default",
                "badge": 2,
                "thread-id": "/home/user/dev/fx-agents",
            },
            "fx": {"session": "s3"},
        })
    );
    assert_eq!(
        push.headers("au.fjcp.fx-isoscope"),
        [
            ("apns-topic", "au.fjcp.fx-isoscope".to_owned()),
            ("apns-push-type", "alert".into()),
            ("apns-priority", "10".into()),
            ("apns-collapse-id", "s3".into()),
        ]
    );
    let approval = Push {
        message: Message::Alert {
            text: "tabs needs your approval: run-shell `ls`".into(),
            collapse_id: "s3".into(),
            category: Some("approval".into()),
        },
        ..push.clone()
    };
    assert_eq!(approval.payload()["aps"]["category"], json!("approval"));
    let background = Push {
        message: Message::Background,
        badge: 0,
        ..push
    };
    assert_eq!(
        background.payload(),
        json!({"aps": {"content-available": 1, "badge": 0}, "fx": {"session": "s3"}})
    );
    assert_eq!(
        background.headers("t"),
        [
            ("apns-topic", "t".to_owned()),
            ("apns-push-type", "background".into()),
            ("apns-priority", "5".into()),
        ]
    );
}

#[test]
fn apns_answers_say_sent_gone_or_why_not() {
    assert_eq!(outcome(200, ""), Outcome::Sent);
    assert_eq!(outcome(410, r#"{"reason":"Unregistered"}"#), Outcome::Gone);
    assert_eq!(
        outcome(400, r#"{"reason":"BadDeviceToken"}"#),
        Outcome::Gone
    );
    assert_eq!(
        outcome(403, r#"{"reason":"InvalidProviderToken"}"#),
        Outcome::Failed("APNs answered 403: InvalidProviderToken".into())
    );
    assert_eq!(
        outcome(500, "oops"),
        Outcome::Failed("APNs answered 500".into())
    );
    assert_eq!(Outcome::Gone.to_string(), "the token is gone");
    assert_eq!(Outcome::Sent.to_string(), "sent");
}

/// one request as the stand-in saw it
#[derive(Debug, Clone)]
struct Seen {
    path: String,
    headers: http::HeaderMap,
    body: Value,
}

type Answers = Arc<Mutex<VecDeque<(u16, String)>>>;

/// a stand-in APNs: HTTP/2 with no TLS, answering from a list (200 when
/// it runs out)
struct StandIn {
    url: String,
    _dir: tempfile::TempDir,
    seen: Arc<Mutex<Vec<Seen>>>,
    connections: Arc<AtomicUsize>,
    answers: Answers,
}

impl StandIn {
    fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("apns.sock");
        let listener = UnixListener::bind(&path).unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("unix:{}", path.display());
        let stand_in = Self {
            url,
            _dir: dir,
            seen: Arc::default(),
            connections: Arc::default(),
            answers: Arc::default(),
        };
        let (seen, connections, answers) = (
            stand_in.seen.clone(),
            stand_in.connections.clone(),
            stand_in.answers.clone(),
        );
        thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_io()
                .build()
                .unwrap();
            runtime.block_on(async move {
                let listener = tokio::net::UnixListener::from_std(listener).unwrap();
                loop {
                    let (socket, _) = listener.accept().await.unwrap();
                    connections.fetch_add(1, Ordering::SeqCst);
                    tokio::spawn(serve(socket, seen.clone(), answers.clone()));
                }
            });
        });
        stand_in
    }

    fn answer(&self, status: u16, body: &str) {
        self.answers
            .lock()
            .unwrap()
            .push_back((status, body.into()));
    }

    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
}

/// one connection: each request handled in a task of its own, so the
/// connection is driven (and the request's body arrives) meanwhile
async fn serve(socket: tokio::net::UnixStream, seen: Arc<Mutex<Vec<Seen>>>, answers: Answers) {
    let mut connection = h2::server::handshake(socket).await.unwrap();
    while let Some(request) = connection.accept().await {
        let (request, respond) = request.unwrap();
        tokio::spawn(answer(request, respond, seen.clone(), answers.clone()));
    }
}

async fn answer(
    request: http::Request<h2::RecvStream>,
    mut respond: h2::server::SendResponse<bytes::Bytes>,
    seen: Arc<Mutex<Vec<Seen>>>,
    answers: Answers,
) {
    let (parts, mut body) = request.into_parts();
    let mut bytes = Vec::new();
    while let Some(chunk) = body.data().await {
        let chunk = chunk.unwrap();
        let _ = body.flow_control().release_capacity(chunk.len());
        bytes.extend_from_slice(&chunk);
    }
    seen.lock().unwrap().push(Seen {
        path: parts.uri.path().into(),
        headers: parts.headers,
        body: serde_json::from_slice(&bytes).unwrap(),
    });
    let (status, text) = answers
        .lock()
        .unwrap()
        .pop_front()
        .unwrap_or((200, String::new()));
    let response = http::Response::builder().status(status).body(()).unwrap();
    let mut send = respond.send_response(response, text.is_empty()).unwrap();
    if !text.is_empty() {
        send.send_data(bytes::Bytes::from(text), true).unwrap();
    }
}

/// a push through the pusher, and how it went
fn send(pusher: &mut ApnsPusher, push: Push) -> Outcome {
    let (tx, rx) = mpsc::channel();
    pusher.push(
        push,
        Box::new(move |outcome| {
            let _ = tx.send(outcome);
        }),
    );
    rx.recv_timeout(Duration::from_secs(20))
        .expect("an outcome")
}

fn pusher_to(url: &str) -> (tempfile::TempDir, ApnsPusher) {
    let (dir, file) = config_dir();
    let config = Config::load(&file).unwrap().unwrap();
    let pusher = ApnsPusher::start_at(config, url).unwrap();
    (dir, pusher)
}

#[test]
fn the_pusher_sends_over_one_http2_connection_with_its_token_and_headers() {
    let apns = StandIn::start();
    let (_dir, mut pusher) = pusher_to(&apns.url);

    assert_eq!(
        send(&mut pusher, alert(phone(Environment::Sandbox))),
        Outcome::Sent
    );
    let background = Push {
        message: Message::Background,
        ..alert(phone(Environment::Production))
    };
    assert_eq!(send(&mut pusher, background), Outcome::Sent);

    let seen = apns.seen();
    assert_eq!(seen.len(), 2);
    assert_eq!(apns.connections.load(Ordering::SeqCst), 1, "one connection");
    let first = &seen[0];
    assert_eq!(first.path, format!("/3/device/{PHONE}"));
    let header = |name: &str| first.headers[name].to_str().unwrap().to_owned();
    assert_eq!(header("apns-topic"), "au.fjcp.fx-isoscope");
    assert_eq!(header("apns-push-type"), "alert");
    assert_eq!(header("apns-priority"), "10");
    assert_eq!(header("apns-collapse-id"), "s3");
    assert_eq!(first.body, alert(phone(Environment::Sandbox)).payload());
    let bearer = header("authorization");
    let token = bearer.strip_prefix("bearer ").expect("a bearer token");
    assert_eq!(token.split('.').count(), 3, "a JWT");
    // the same provider token, reused
    assert_eq!(seen[1].headers["authorization"].to_str().unwrap(), bearer);
    assert_eq!(seen[1].headers["apns-push-type"], "background");
}

#[test]
fn the_pusher_reports_a_gone_token_and_renews_an_expired_provider_token() {
    let apns = StandIn::start();
    let (_dir, mut pusher) = pusher_to(&apns.url);

    apns.answer(410, r#"{"reason":"Unregistered"}"#);
    assert_eq!(
        send(&mut pusher, alert(phone(Environment::Sandbox))),
        Outcome::Gone
    );

    // expired: made again, and sent again, once
    apns.answer(403, r#"{"reason":"ExpiredProviderToken"}"#);
    assert_eq!(
        send(&mut pusher, alert(phone(Environment::Sandbox))),
        Outcome::Sent
    );
    assert_eq!(apns.seen().len(), 3);
    apns.answer(403, r#"{"reason":"ExpiredProviderToken"}"#);
    apns.answer(403, r#"{"reason":"ExpiredProviderToken"}"#);
    assert_eq!(
        send(&mut pusher, alert(phone(Environment::Sandbox))),
        Outcome::Failed("APNs answered 403: ExpiredProviderToken".into())
    );
    assert_eq!(apns.seen().len(), 5);
}

#[test]
fn the_pusher_says_when_apns_cant_be_reached() {
    // a socket nothing listens on
    let dir = tempfile::tempdir().unwrap();
    let url = format!("unix:{}", dir.path().join("nobody.sock").display());
    let (_dir, mut pusher) = pusher_to(&url);
    let Outcome::Failed(why) = send(&mut pusher, alert(phone(Environment::Sandbox))) else {
        panic!("not a failure")
    };
    assert!(why.starts_with("can't reach APNs"), "{why}");
}

#[test]
fn without_a_stand_in_pushes_go_to_apnss_own_hosts() {
    let worker = |endpoint: Option<&str>| Worker {
        topic: "t".into(),
        token: ProviderToken::new(key(), "k", "t"),
        endpoint: endpoint.map(str::to_owned),
        clients: Vec::new(),
    };
    assert_eq!(worker(None).host(Environment::Sandbox), SANDBOX_HOST);
    assert_eq!(worker(None).host(Environment::Production), PRODUCTION_HOST);
    assert_eq!(
        worker(Some("http://127.0.0.1:9/")).host(Environment::Production),
        "http://127.0.0.1:9"
    );
}

#[test]
fn a_pusher_needs_a_key_that_reads() {
    let (dir, file) = config_dir();
    let config = Config {
        key_file: dir.path().join("none.p8"),
        ..Config::load(&file).unwrap().unwrap()
    };
    assert!(ApnsPusher::start(config).is_err());
}

/// the real APNs sandbox, over TLS: with the tests' own key it must refuse
/// the push, which shows the connection (TLS, then HTTP/2 by ALPN) works.
/// Needs the network, so it runs outside the sandbox, and is ignored even there:
/// `cargo test -- --ignored apns_itself`
#[test]
#[ignore = "reaches Apple's servers"]
fn outside_apns_itself_answers_over_tls_and_http2() {
    let (dir, file) = config_dir();
    let config = Config::load(&file).unwrap().unwrap();
    let mut pusher = ApnsPusher::start(config).unwrap();
    let outcome = send(&mut pusher, alert(phone(Environment::Sandbox)));
    drop(dir);
    match outcome {
        Outcome::Gone => {}
        Outcome::Failed(why) => assert!(why.starts_with("APNs answered"), "{why}"),
        Outcome::Sent => panic!("APNs took a push from a made-up key"),
    }
}

#[test]
fn an_update_changes_an_alert_in_place_with_no_sound() {
    for category in [None, Some("ask".to_owned())] {
        let push = Push {
            message: Message::Update {
                text: "2 more".into(),
                collapse_id: "s3".into(),
                category: category.clone(),
            },
            ..alert(phone(Environment::Sandbox))
        };
        let aps = &push.payload()["aps"];
        assert_eq!(aps["alert"]["body"], "2 more");
        assert_eq!(aps["interruption-level"], "passive");
        assert_eq!(
            aps.get("category").and_then(|c| c.as_str()),
            category.as_deref()
        );
        assert!(push
            .headers("t")
            .contains(&("apns-collapse-id", "s3".into())));
    }
}
