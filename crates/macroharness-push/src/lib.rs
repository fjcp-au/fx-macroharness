//! Phone notifications through Apple's Push Notification service (APNs):
//! the phones' device tokens, the key and its settings, the provider token
//! (a JWT signed ES256 with the `.p8` key, reused until it nears an hour
//! old), the payloads, and `ApnsPusher`, which sends them over one HTTP/2
//! connection per APNs host, on a thread of its own. When to push is the
//! hub's (`hub::push`).

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{Signature, SigningKey};
use p256::pkcs8::DecodePrivateKey;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// APNs's hosts
pub const PRODUCTION_HOST: &str = "https://api.push.apple.com";
pub const SANDBOX_HOST: &str = "https://api.sandbox.push.apple.com";

/// a provider token is made again once it is this old (APNs refuses one
/// over an hour old, and one renewed more often than every 20 minutes)
pub const TOKEN_LIFE: Duration = Duration::from_secs(50 * 60);

/// the longest a device token may be: APNs's are 64 hex digits today
const MAX_TOKEN: usize = 200;

/// the key's settings file, under the user's config:
/// `$(user-config)/secrets/apns/apns.toml`
pub fn default_config() -> PathBuf {
    microprotocol_util::locations::config_dir()
        .join("secrets/apns")
        .join("apns.toml")
}

/// the folders the harness never reads APNs's files from: a microspace's or a
/// macrospace's `secrets/`, anywhere and in any case (the toolbox's shipped
/// denies of the same patterns)
pub const SECRETS_PATTERNS: &[&str] = &["/**/.microspace/secrets/", "/**/.macrospace/secrets/"];

/// the dot folders of [`SECRETS_PATTERNS`], each holding a `secrets/`
const SECRETS_DOTDIRS: &[&str] = &[".microspace", ".macrospace"];

/// the [`SECRETS_PATTERNS`] entry `path` falls under, as written or as
/// resolved (its links followed, when it exists), or `None`; a hard link
/// can't be told from the path, so the toolbox's denies remain the guard on
/// what an agent can put there
pub fn secrets_pattern(path: &Path) -> Option<&'static str> {
    secrets_pattern_with(path, |path| fs::canonicalize(path).ok())
}

/// [`secrets_pattern`], with `resolve` for `fs::canonicalize` (the tests'
/// stand-in: the sandbox lets no test make a secrets folder)
fn secrets_pattern_with(
    path: &Path,
    resolve: impl FnOnce(&Path) -> Option<PathBuf>,
) -> Option<&'static str> {
    let under = |path: &Path| {
        let names: Vec<_> = path.components().map(|part| part.as_os_str()).collect();
        names.windows(2).find_map(|pair| {
            let secrets = pair[1].to_str()?.eq_ignore_ascii_case("secrets");
            let dotdir = pair[0].to_str()?;
            let i = SECRETS_DOTDIRS
                .iter()
                .position(|name| secrets && dotdir.eq_ignore_ascii_case(name))?;
            Some(SECRETS_PATTERNS[i])
        })
    };
    under(path).or_else(|| resolve(path).and_then(|real| under(&real)))
}

/// `Err` naming `path` when it falls under a [`SECRETS_PATTERNS`] entry
fn refuse_secrets(path: &Path) -> Result<(), String> {
    match secrets_pattern(path) {
        None => Ok(()),
        Some(pattern) => Err(format!(
            "{}: is under {pattern}, a microspace's or macrospace's secrets folder, which APNs's settings and key never come from",
            path.display()
        )),
    }
}

/// which APNs a device's token is for: a development build's is
/// `sandbox`, an App Store or TestFlight build's `production`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Environment {
    Sandbox,
    Production,
}

/// a phone registered for pushes
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Device {
    /// its APNs device token, as hex
    pub token: String,
    pub environment: Environment,
    /// what the phone's app said it takes (`push-register`'s `features`):
    /// [`ENDED_ALERT`] for the quiet end alert
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<String>,
}

/// a phone's feature: an ask's end comes as a quiet alert
/// ([`Message::Quiet`]), not a background push
pub const ENDED_ALERT: &str = "ended-alert";

impl Device {
    /// a phone on `token`, with no features
    pub fn new(token: String, environment: Environment) -> Self {
        Self {
            token,
            environment,
            features: Vec::new(),
        }
    }

    /// whether the phone said it takes `feature`
    pub fn offers(&self, feature: &str) -> bool {
        self.features.iter().any(|offered| offered == feature)
    }

    /// a token as a request gives it: hex digits, lower-cased
    pub fn token_of(token: &str) -> Result<String, String> {
        let token = token.trim();
        if token.is_empty()
            || token.len() > MAX_TOKEN
            || !token.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err("a push token is the device token's hex digits".into());
        }
        Ok(token.to_ascii_lowercase())
    }
}

/// a token for a log or the audit trail: no digit of it, only the first
/// eight hex digits of its SHA-256, enough to tell the phones apart
pub fn short(token: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(token.as_bytes())[..4]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// `apns.toml`: the key and what to push as
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct Config {
    /// the key's id (ten characters, from the developer portal)
    pub key_id: String,
    /// the team the key belongs to
    pub team_id: String,
    /// the `.p8` file; relative to `apns.toml`'s folder
    pub key_file: PathBuf,
    /// the app's bundle id (`au.fjcp.fx-isoscope`)
    pub topic: String,
}

impl Config {
    /// read `apns.toml`: `None` when there is no such file
    /// (refused, unread, under a [`SECRETS_PATTERNS`] entry, as is the key
    /// it names)
    pub fn load(file: &Path) -> Result<Option<Self>, String> {
        let Some(config) = Self::settings(file)? else {
            return Ok(None);
        };
        refuse_secrets(&config.key_file)?;
        Ok(Some(config))
    }

    /// `apns.toml` alone, its key path resolved but not yet checked
    fn settings(file: &Path) -> Result<Option<Self>, String> {
        refuse_secrets(file)?;
        let text = match fs::read_to_string(file) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(format!("{}: {err}", file.display())),
        };
        let mut config: Self =
            toml::from_str(&text).map_err(|err| format!("{}: {err}", file.display()))?;
        if config.key_file.is_relative() {
            let folder = file.parent().unwrap_or(Path::new("."));
            config.key_file = folder.join(&config.key_file);
        }
        Ok(Some(config))
    }

    /// what `--check-data` says of `apns.toml` at `file` and the key it names:
    /// each file that won't read as the current format, with why (a key in
    /// a secrets folder is the key's finding, through [`Config::key`])
    pub fn check_data(file: &Path) -> Vec<(PathBuf, String)> {
        let config = match Self::settings(file) {
            Ok(Some(config)) => config,
            Ok(None) => return Vec::new(),
            Err(reason) => return vec![(file.to_path_buf(), strip(&reason, file))],
        };
        match config.key() {
            Ok(_) => Vec::new(),
            Err(reason) => vec![(config.key_file.clone(), strip(&reason, &config.key_file))],
        }
    }

    /// the signing key, from the `.p8` (PKCS #8, PEM)
    pub fn key(&self) -> Result<SigningKey, String> {
        refuse_secrets(&self.key_file)?;
        let pem = fs::read_to_string(&self.key_file)
            .map_err(|err| format!("{}: {err}", self.key_file.display()))?;
        SigningKey::from_pkcs8_pem(&pem)
            .map_err(|err| format!("{}: not a P-256 key: {err}", self.key_file.display()))
    }
}

/// `reason` without the `<path>: ` it starts with
fn strip(reason: &str, path: &Path) -> String {
    let prefix = format!("{}: ", path.display());
    reason.strip_prefix(&prefix).unwrap_or(reason).to_string()
}

/// the provider token: made when first needed, then reused until it is
/// `TOKEN_LIFE` old, or APNs says it has expired
pub struct ProviderToken {
    key: SigningKey,
    key_id: String,
    team_id: String,
    made: Option<(Instant, String)>,
}

impl ProviderToken {
    pub fn new(key: SigningKey, key_id: &str, team_id: &str) -> Self {
        Self {
            key,
            key_id: key_id.into(),
            team_id: team_id.into(),
            made: None,
        }
    }

    /// the token to send at `now`
    pub fn get(&mut self, now: Instant) -> String {
        if let Some((at, token)) = &self.made {
            if now.duration_since(*at) < TOKEN_LIFE {
                return token.clone();
            }
        }
        let issued = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
        let token = jwt(&self.key, &self.key_id, &self.team_id, issued);
        self.made = Some((now, token.clone()));
        token
    }

    /// APNs refused it: the next `get` makes another
    pub fn expire(&mut self) {
        self.made = None;
    }
}

/// a JWT for APNs: `{"alg":"ES256","kid":KEY}.{"iss":TEAM,"iat":SECONDS}`,
/// signed with the key (the signature as `r` then `s`, as JWS has it)
pub fn jwt(key: &SigningKey, key_id: &str, team_id: &str, issued: u64) -> String {
    let header = json!({"alg": "ES256", "kid": key_id});
    let claims = json!({"iss": team_id, "iat": issued});
    let signing_input = format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(header.to_string()),
        URL_SAFE_NO_PAD.encode(claims.to_string())
    );
    let signature: Signature = key.sign(signing_input.as_bytes());
    format!(
        "{signing_input}.{}",
        URL_SAFE_NO_PAD.encode(signature.to_bytes())
    )
}

/// what a push says
#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    /// an ask began: a banner with `text`, replacing any earlier one for
    /// the same `collapse_id` (the session); `category` names the actions
    /// the phone offers on it (`approval`: Approve and Deny)
    Alert {
        text: String,
        collapse_id: String,
        category: Option<String>,
    },
    /// an ask ended: no banner, only the new badge, so the phone can take
    /// the session's delivered notification away
    Background,
    /// an ask ended, for a phone that takes it ([`ENDED_ALERT`]): an alert
    /// with `text` that replaces the ask's own (the same `collapse_id`)
    /// quietly: `passive`, no sound
    Quiet { text: String, collapse_id: String },
    /// an alert already shown, changed in place (a usage limit more agents
    /// joined, the cold gates gathered as they come and go): `passive`, no
    /// sound, keeping its `category`'s actions
    Update {
        text: String,
        collapse_id: String,
        category: Option<String>,
    },
}

/// one push to one phone
#[derive(Debug, Clone, PartialEq)]
pub struct Push {
    pub device: Device,
    pub message: Message,
    /// how many sessions are waiting now
    pub badge: usize,
    /// the notifications' group: the macrospace
    pub thread_id: String,
    /// the app's own field (`fx`): the harness and the session
    pub custom: Value,
}

impl Push {
    /// the request's body
    pub fn payload(&self) -> Value {
        let aps = match &self.message {
            Message::Alert { text, category, .. } => {
                let mut aps = json!({
                    "alert": {"body": text},
                    "sound": "default",
                    "badge": self.badge,
                    "thread-id": self.thread_id,
                });
                if let Some(category) = category {
                    aps["category"] = category.clone().into();
                }
                aps
            }
            Message::Background => json!({
                "content-available": 1,
                "badge": self.badge,
            }),
            Message::Quiet { text, .. } => json!({
                "alert": {"body": text},
                "interruption-level": "passive",
                "badge": self.badge,
                "thread-id": self.thread_id,
            }),
            Message::Update { text, category, .. } => {
                let mut aps = json!({
                    "alert": {"body": text},
                    "interruption-level": "passive",
                    "badge": self.badge,
                    "thread-id": self.thread_id,
                });
                if let Some(category) = category {
                    aps["category"] = category.clone().into();
                }
                aps
            }
        };
        json!({"aps": aps, "fx": self.custom})
    }

    /// the request's APNs headers, but the token's
    pub fn headers(&self, topic: &str) -> Vec<(&'static str, String)> {
        let mut headers = vec![("apns-topic", topic.to_owned())];
        match &self.message {
            // the quiet one is an alert too: not budgeted, as a background
            // push is, so it lands
            Message::Alert { collapse_id, .. }
            | Message::Quiet { collapse_id, .. }
            | Message::Update { collapse_id, .. } => {
                headers.push(("apns-push-type", "alert".into()));
                headers.push(("apns-priority", "10".into()));
                headers.push(("apns-collapse-id", collapse_id.clone()));
            }
            Message::Background => {
                headers.push(("apns-push-type", "background".into()));
                headers.push(("apns-priority", "5".into()));
            }
        }
        headers
    }
}

/// how a push went
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Sent,
    /// APNs says the token is no good any more: forget the phone
    Gone,
    Failed(String),
}

impl fmt::Display for Outcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Outcome::Sent => f.write_str("sent"),
            Outcome::Gone => f.write_str("the token is gone"),
            Outcome::Failed(why) => f.write_str(why),
        }
    }
}

/// what an answer from APNs means: its status and its `reason`
pub fn outcome(status: u16, body: &str) -> Outcome {
    let reason = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|body| body.get("reason")?.as_str().map(str::to_owned))
        .unwrap_or_default();
    match (status, reason.as_str()) {
        (200, _) => Outcome::Sent,
        (410, _) | (_, "BadDeviceToken" | "Unregistered") => Outcome::Gone,
        (status, "") => Outcome::Failed(format!("APNs answered {status}")),
        (status, reason) => Outcome::Failed(format!("APNs answered {status}: {reason}")),
    }
}

/// sends pushes, and reports how each went; the hub's seam
pub trait Pusher: Send {
    fn push(&mut self, push: Push, done: Done);
}

/// told how a push went, on the sender's thread
pub type Done = Box<dyn FnOnce(Outcome) + Send>;

/// the real one: a thread of its own, so the hub never waits on the network
pub struct ApnsPusher {
    jobs: Sender<(Push, Done)>,
}

impl ApnsPusher {
    /// the sender, to APNs's own hosts (the shipped harness can name no
    /// other: tokens and the provider token go only to APNs)
    pub fn start(config: Config) -> Result<Self, String> {
        Self::spawn(config, None)
    }

    /// a test's sender: `endpoint` stands in for both APNs hosts; plain
    /// `http://` is spoken as HTTP/2 straight away (no TLS); see
    /// [`check_endpoint`] for what is taken
    #[cfg(test)]
    fn start_at(config: Config, endpoint: &str) -> Result<Self, String> {
        check_endpoint(endpoint)?;
        Self::spawn(config, Some(endpoint.to_owned()))
    }

    fn spawn(config: Config, endpoint: Option<String>) -> Result<Self, String> {
        let token = ProviderToken::new(config.key()?, &config.key_id, &config.team_id);
        let (jobs, rx) = mpsc::channel();
        let sender = Worker {
            topic: config.topic,
            token,
            endpoint,
            clients: Vec::new(),
        };
        thread::Builder::new()
            .name("apns".into())
            .spawn(move || sender.run(rx))
            .map_err(|err| format!("can't start the APNs sender: {err}"))?;
        Ok(Self { jobs })
    }
}

impl Pusher for ApnsPusher {
    fn push(&mut self, push: Push, done: Done) {
        let _ = self.jobs.send((push, done));
    }
}

/// whether a test's stand-in `endpoint` is taken: an `http://` or
/// `https://` URL, or a Unix socket (`unix:<path>`); tests only, as the
/// shipped harness has no endpoint but APNs's
#[cfg(test)]
fn check_endpoint(endpoint: &str) -> Result<(), String> {
    if [UNIX, "http://", "https://"]
        .iter()
        .any(|scheme| endpoint.starts_with(scheme))
    {
        Ok(())
    } else {
        Err(format!(
            "a stand-in endpoint is an http://, https:// or unix: one, not {endpoint:?}"
        ))
    }
}

/// a unit test's endpoint prefix for a Unix socket's path (tests only)
#[cfg(test)]
const UNIX: &str = "unix:";

/// the sending thread's state: one client (one connection) per host
struct Worker {
    topic: String,
    token: ProviderToken,
    endpoint: Option<String>,
    clients: Vec<(String, reqwest::blocking::Client)>,
}

impl Worker {
    fn run(mut self, jobs: Receiver<(Push, Done)>) {
        while let Ok((push, done)) = jobs.recv() {
            let outcome = self.send(&push);
            done(outcome);
        }
    }

    fn host(&self, environment: Environment) -> String {
        match (&self.endpoint, environment) {
            (Some(endpoint), _) => endpoint.trim_end_matches('/').to_owned(),
            (None, Environment::Sandbox) => SANDBOX_HOST.into(),
            (None, Environment::Production) => PRODUCTION_HOST.into(),
        }
    }

    fn client(&mut self, host: &str) -> Result<reqwest::blocking::Client, String> {
        if let Some((_, client)) = self.clients.iter().find(|(known, _)| known == host) {
            return Ok(client.clone());
        }
        let builder = reqwest::blocking::Client::builder()
            // straight to APNs: no relay, whatever proxy the environment names
            .no_proxy()
            .timeout(Duration::from_secs(15))
            .pool_idle_timeout(None)
            .pool_max_idle_per_host(1);
        #[cfg(test)]
        let builder = match host.strip_prefix(UNIX) {
            Some(path) => builder.unix_socket(path).http2_prior_knowledge(),
            None => builder,
        };
        let builder = if host.starts_with("http://") {
            builder.http2_prior_knowledge()
        } else {
            builder
        };
        let client = builder
            .build()
            .map_err(|err| format!("can't make an HTTP client: {err}"))?;
        self.clients.push((host.to_owned(), client.clone()));
        Ok(client)
    }

    /// one push; a provider token APNs calls expired is made again, once
    fn send(&mut self, push: &Push) -> Outcome {
        let host = self.host(push.device.environment);
        let client = match self.client(&host) {
            Ok(client) => client,
            Err(why) => return Outcome::Failed(why),
        };
        // (over a test's Unix socket the URL's host is only a name)
        #[cfg(test)]
        let base = if host.starts_with(UNIX) {
            "http://localhost"
        } else {
            host.as_str()
        };
        #[cfg(not(test))]
        let base = host.as_str();
        let url = format!("{base}/3/device/{}", push.device.token);
        let body = push.payload().to_string();
        for attempt in 0..2 {
            let mut request = client
                .post(&url)
                .header(
                    "authorization",
                    format!("bearer {}", self.token.get(Instant::now())),
                )
                .header("content-type", "application/json")
                .body(body.clone());
            for (name, value) in push.headers(&self.topic) {
                request = request.header(name, value);
            }
            let (status, text) = match request.send() {
                Ok(response) => {
                    let status = response.status().as_u16();
                    (status, response.text().unwrap_or_default())
                }
                Err(err) => return Outcome::Failed(format!("can't reach APNs: {}", chain(&err))),
            };
            if status == 403 && text.contains("ExpiredProviderToken") && attempt == 0 {
                self.token.expire();
                continue;
            }
            return outcome(status, &text);
        }
        unreachable!("the second attempt returns")
    }
}

/// an error with every cause under it, the way a log needs it
fn chain(err: &dyn std::error::Error) -> String {
    let mut text = err.to_string();
    let mut source = err.source();
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}

#[cfg(test)]
mod tests;
