//! The macrospace config (config v2: the suite's design repo's
//! `docs/config-v2-design.md`), as the harness reads it:
//!
//! - **The files, broadest first:** `$(user-config)/macrospace.toml`, its
//!   `macrospace.local.toml`, then the macrospace's `.macrospace/config.toml`
//!   and its `config.local.toml` (none of the macrospace's when anonymous);
//!   a missing file is skipped, the narrower file winning key by key
//! - **Each file says what it is:** `format = "fx-macrospace-config"` and
//!   `version = 2`; a file without them, or with another version, is an
//!   error naming it, so nothing is read under another meaning
//! - **What the harness takes from them:** `exclude` (the walk's patterns,
//!   `microspaces`) and its own `[macroharness]` section ([`KEYS`]); every
//!   other key and section is another program's, and left alone. An unknown
//!   `[macroharness]` key is an error; every key may be set in every file
//!   (`apns-config` too: the suite's design repo's
//!   `docs/2026-11-28-every-asset-every-level-design.md`), and the harness
//!   never reads APNs's files from a secrets folder
//!   (`macroharness_push::SECRETS_PATTERNS`)
//! - **The pacer's section,** `[pacing]` ([`PACING_KEYS`]: the suite's design repo's
//!   `docs/2026-11-28-pace-to-quota-design.md`): its policy and numbers,
//!   each checked; an unknown key is an error there too
//! - **A path** in a key is absolute, or starts at `~/` or one of the user
//!   roots ([`USER_ROOTS`]), expanded by fx-microprotocol's `roots`; any
//!   other root (the macrospace's or the microspace's, which a user-level
//!   setting can't mean) is an error naming it, as is an unknown one

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use microprotocol_log::Level;
use microprotocol_util::locations;
use microprotocol_util::roots::{self, Roots};
use toml::{Table, Value};

use crate::sweep::Mode;

/// the format every macrospace config file names
pub const FORMAT: &str = "fx-macrospace-config";
/// the one version this harness reads
pub const VERSION: i64 = 2;
/// the harness's own section
pub const SECTION: &str = "macroharness";
/// the `[macroharness]` keys
pub const KEYS: &[&str] = &[
    GRACE,
    STOP_TIMEOUT,
    APNS_CONFIG,
    TMP_SWEEP,
    IDLE_EXIT,
    RESUME,
    TIMED_APPROVAL,
    AUTO_ARCHIVE,
    ARCHIVE_AFTER,
    END_IDLE_AFTER,
    ARCHIVE_KEEP_DAYS,
    AGENTS_PER_MICROSPACE,
    LOG_LEVEL,
    MAIL_WAIT,
    MAIL_WAIT_LOW,
    MAIL_WAIT_LOW_MAX,
    MAIL_WAIT_FOR,
    KEEP_AWAKE,
];

/// stop the Mac sleeping while agents work or a reminder is near: `on`
/// (default) or `off` (also `true` or `false`); not an agent's Stay Awake
pub const KEEP_AWAKE: &str = "keep-awake";
/// seconds a silently dropped client keeps its place (`--watcher-grace`)
pub const GRACE: &str = "watcher-grace";
/// seconds an ended instance has to exit (`--stop-timeout`)
pub const STOP_TIMEOUT: &str = "stop-timeout";
/// APNs's settings file (`--apns-config`)
pub const APNS_CONFIG: &str = "apns-config";
/// what the tmp sweeps do: `off`, `dry-run` or `delete` (`--tmp-sweep`)
pub const TMP_SWEEP: &str = "tmp-sweep";
/// seconds a headless harness idles before it ends; 0: never (`--idle-exit`)
pub const IDLE_EXIT: &str = "idle-exit";
/// whether an approval's push with no read pass goes in the `approval-timed`
/// category (adding Approve for 5 Minutes): `true` or `false` (default)
pub const TIMED_APPROVAL: &str = "timed-approval-category";
/// whether the timer archives the agents that ended: `true` (default) or
/// `false`; the sweep runs either way
pub const AUTO_ARCHIVE: &str = "auto-archive";
/// minutes after its end an agent is archived (default 60)
pub const ARCHIVE_AFTER: &str = "archive-after-minutes";
/// minutes an agent another agent started sits idle before the harness
/// ends it (default 60; 0: never; `auto-archive = false` turns it off too)
pub const END_IDLE_AFTER: &str = "end-idle-after-minutes";
/// days an archived agent is kept before the sweep deletes it (default 30;
/// 0: never swept)
pub const ARCHIVE_KEEP_DAYS: &str = "archive-keep-days";
/// the most agents a microspace has active when an agent starts one: a whole
/// number, 1 or more (default `agents::DEFAULT_CAP`)
pub const AGENTS_PER_MICROSPACE: &str = "agents-per-microspace";
/// the level the harness logs at: `trace`, `debug`, `info` (default),
/// `warning`, `error` or `critical` (`--log-level`); a blank one counts as
/// unset, so a broader file's stands
pub const LOG_LEVEL: &str = "log-level";

/// seconds the oldest new normal mail waits before an agent's nudge, so that
/// one nudge gathers what comes meanwhile (default 3; 114029, 145030)
pub const MAIL_WAIT: &str = "mail-wait";
/// seconds with no new mail before low mail's nudge (default 90; 145030)
pub const MAIL_WAIT_LOW: &str = "mail-wait-low";
/// the most seconds the oldest new low mail waits (default 180; 145030)
pub const MAIL_WAIT_LOW_MAX: &str = "mail-wait-low-max";
/// a table of agents' own waits by address, `"CODE/NAME" = seconds`
/// (`[macroharness.mail-wait-for]`), each for normal and low mail alike,
/// over the three above; the files layer address by address
pub const MAIL_WAIT_FOR: &str = "mail-wait-for";

/// whether a start resumes the work a relaunch cut off: `auto`, `ask` or
/// `off` (the resume queue, the suite's design `resume-after-relaunch-design.md`)
pub const RESUME: &str = "resume";

/// the pacer's section
pub const PACING_SECTION: &str = "pacing";
/// the `[pacing]` keys
pub const PACING_KEYS: &[&str] = &[
    "policy",
    "max_slots",
    "reserve",
    "credit_per_day",
    "api_slots",
    "coordinator",
    "accounts",
];

/// `[pacing]`, as the files set it; `None` where no file says
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Pacing {
    /// `finish`, `economy`, `maximum` or `off`
    pub policy: Option<microprotocol::pacing::Policy>,
    /// the most turns at once (at least 1)
    pub max_slots: Option<u32>,
    /// the share of each window kept back, 0 to under 1
    pub reserve: Option<f64>,
    /// the extra-usage spend a day may use while a window is rejected, in
    /// the spend's currency (0: none)
    pub credit_per_day: Option<f64>,
    /// the turns at once with no usage figures at all (an API provider)
    pub api_slots: Option<u32>,
    /// the macrospace's coordinator: a microspace's mail address
    pub coordinator: Option<String>,
    /// the Claude accounts the pacer may switch between, preferred first
    /// (`anthropic1`, `anthropic` or `default` for the base account, mitp's
    /// `claude_accounts::stored`); each a valid
    /// account name, none twice (213420, the suite's design repo's
    /// `docs/2026-12-02-pacer-switches-accounts-design.md`)
    pub accounts: Option<Vec<String>>,
}

/// the environment variable that sets `resume` for one run, over every file
/// (never written anywhere): fx-macroscope's "this once, as ask"; deprecated
/// for `--resume` (ev-maha-1), and read only when the option isn't given
pub const RESUME_ENV: &str = "FX_MACROHARNESS_RESUME";

/// the one line a run that took `resume` from the variable logs
pub const RESUME_ENV_DEPRECATED: &str =
    "FX_MACROHARNESS_RESUME is deprecated: pass --resume MODE instead";

/// a run's `resume` (ev-maha-1): `--resume`, else the variable, else the
/// files, else the default; and whether the deprecated variable set it
pub fn resume_for(
    option: Option<Resume>,
    env: Option<&str>,
    files: Option<Resume>,
) -> Result<(Resume, bool), String> {
    if let Some(mode) = option {
        return Ok((mode, false));
    }
    Ok(match resume_override(env)? {
        Some(mode) => (mode, true),
        None => (files.unwrap_or_default(), false),
    })
}

/// the mode the environment variable asks for: none when it is unset or
/// empty; a value that isn't a mode is refused, as a bad config is
pub fn resume_override(value: Option<&str>) -> Result<Option<Resume>, String> {
    match value {
        None | Some("") => Ok(None),
        Some(text) => Resume::parse(text)
            .map(Some)
            .ok_or_else(|| format!("${RESUME_ENV} is one of {}, not \"{text}\"", Resume::NAMES)),
    }
}

/// what a start does with the agents the last harness left at work
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Resume {
    /// queue them and start them, paced
    #[default]
    Auto,
    /// queue them, and start none until a `resume-go`
    Ask,
    /// resume nothing
    Off,
}

impl Resume {
    /// the spellings, for a message
    pub const NAMES: &'static str = "auto, ask, off";

    /// the config's spelling of it
    pub fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Ask => "ask",
            Self::Off => "off",
        }
    }

    /// the config's spelling
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "auto" => Some(Self::Auto),
            "ask" => Some(Self::Ask),
            "off" => Some(Self::Off),
            _ => None,
        }
    }
}

/// the roots a path in the config may start at: the user's, which mean the
/// same wherever the harness runs
pub const USER_ROOTS: &[&str] = &["user", "home", "user-config", "user-state", "user-cache"];

/// one file of the config
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layer {
    pub path: PathBuf,
}

/// the files, broadest first: the user's, then the macrospace's at `root`
pub fn layers(user_config: &Path, root: Option<&Path>) -> Vec<Layer> {
    let user = ["macrospace.toml", "macrospace.local.toml"]
        .into_iter()
        .map(|name| Layer {
            path: user_config.join(name),
        });
    let space = root.into_iter().flat_map(|root| {
        ["config.toml", "config.local.toml"].map(|name| Layer {
            path: macrospace_dir(root).join(name),
        })
    });
    user.chain(space).collect()
}

/// `$(macrospace-config)`: the macrospace's `.macrospace/`
pub fn macrospace_dir(root: &Path) -> PathBuf {
    root.join(locations::MACROSPACE_DOTDIR)
}

/// what the harness takes from the config; `None` where no file says
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Config {
    pub exclude: Option<Vec<String>>,
    pub grace: Option<Duration>,
    pub stop_timeout: Option<Duration>,
    pub apns_config: Option<PathBuf>,
    pub tmp_sweep: Option<Mode>,
    pub idle_exit: Option<Duration>,
    pub resume: Option<Resume>,
    pub timed_approval: Option<bool>,
    pub auto_archive: Option<bool>,
    pub archive_after: Option<Duration>,
    pub end_idle_after: Option<Duration>,
    pub archive_keep_days: Option<u64>,
    pub agents_per_microspace: Option<usize>,
    pub keep_awake: Option<bool>,
    pub log_level: Option<Level>,
    /// `mail-wait`
    pub mail_wait: Option<Duration>,
    /// `mail-wait-low`
    pub mail_wait_low: Option<Duration>,
    /// `mail-wait-low-max`
    pub mail_wait_low_max: Option<Duration>,
    /// `mail-wait-for`, by `CODE/NAME`, every file's together
    pub mail_wait_for: BTreeMap<String, Duration>,
    /// `[macroscope] color`, as written: macroscope's key, which the harness
    /// only passes on (in `hello`); a value that is not a string is left to
    /// macroscope to warn of, and read as none: so a narrower `color = 3`
    /// clears a broader string, while a narrower `macroscope = 1` (no
    /// section) keeps it, as macroscope's own reading does
    pub color: Option<String>,
    /// `[macroscope.agent-colors]`, as written (an agent's start stamp to a
    /// palette name): passed on in `hello`, never checked; every file's
    /// together, a narrower file's entry winning, and a value that is not
    /// a string left out
    pub agent_colors: BTreeMap<String, String>,
    /// `[macroscope] agent-color-default`, as written (`none` or `auto`):
    /// passed on in `hello`, never checked; a narrower file's string wins,
    /// and a value that is not a string is read as unset, like `color`
    pub agent_color_default: Option<String>,
    /// `[pacing]`
    pub pacing: Pacing,
}

/// the config the `layers` make, or the first thing wrong with one of them
pub fn load(layers: &[Layer]) -> Result<Config, String> {
    let mut config = Config::default();
    for layer in layers {
        let text = match fs::read_to_string(&layer.path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => return Err(format!("{}: can't read it: {err}", layer.path.display())),
        };
        apply(&mut config, &text)
            .map_err(|err| format!("{}: {err}", layer.path.display()))?;
    }
    Ok(config)
}

/// the config at `root` (and the user's), as `load` gives it
pub fn load_for(user_config: &Path, root: Option<&Path>) -> Result<Config, String> {
    load(&layers(user_config, root))
}

/// what `--check-data` says of the `layers`: each file that is not the
/// current format, with why (the reason without its path); a missing file is
/// none
pub fn check_data(layers: &[Layer]) -> Vec<(PathBuf, String)> {
    let mut findings = Vec::new();
    for layer in layers {
        let reason = match fs::read_to_string(&layer.path) {
            Ok(text) => match apply(&mut Config::default(), &text) {
                Ok(()) => continue,
                Err(reason) => reason,
            },
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => format!("can't read it: {err}"),
        };
        findings.push((layer.path.clone(), reason));
    }
    findings
}

/// one file's settings over those of the files before it
fn apply(config: &mut Config, text: &str) -> Result<(), String> {
    let table = parse(text)?;
    check_version(&table)?;
    if let Some(exclude) = table.get("exclude") {
        config.exclude = Some(strings(exclude).ok_or("`exclude` is a list of patterns (strings)")?);
    }
    // (macroscope's section, never checked here: a bad value is its to warn of)
    if let Some(color) = table
        .get("macroscope")
        .and_then(|section| section.get("color"))
    {
        config.color = color.as_str().map(str::to_owned);
    }
    if let Some(default) = table
        .get("macroscope")
        .and_then(|section| section.get("agent-color-default"))
    {
        config.agent_color_default = default.as_str().map(str::to_owned);
    }
    if let Some(pins) = table
        .get("macroscope")
        .and_then(|section| section.get("agent-colors"))
        .and_then(|pins| pins.as_table())
    {
        for (stamp, name) in pins {
            if let Some(name) = name.as_str() {
                config.agent_colors.insert(stamp.clone(), name.to_owned());
            }
        }
    }
    if let Some(section) = table.get(PACING_SECTION) {
        apply_pacing(&mut config.pacing, section)?;
    }
    let Some(section) = table.get(SECTION) else {
        return Ok(());
    };
    let section = section
        .as_table()
        .ok_or_else(|| format!("`{SECTION}` is a section: [{SECTION}]"))?;
    for (key, value) in section {
        if !KEYS.contains(&key.as_str()) {
            return Err(format!(
                "[{SECTION}] has no key `{key}` (its keys: {})",
                KEYS.join(", ")
            ));
        }
        match key.as_str() {
            GRACE => config.grace = Some(seconds(key, value)?),
            STOP_TIMEOUT => config.stop_timeout = Some(seconds(key, value)?),
            IDLE_EXIT => config.idle_exit = Some(seconds(key, value)?),
            APNS_CONFIG => {
                let text = value
                    .as_str()
                    .ok_or_else(|| format!("[{SECTION}] `{key}` is a path (a string)"))?;
                config.apns_config =
                    Some(expand(text).map_err(|err| format!("[{SECTION}] `{key}`: {err}"))?);
            }
            TMP_SWEEP => {
                let mode = value.as_str().and_then(Mode::parse).ok_or_else(|| {
                    format!("[{SECTION}] `{key}` is one of {}, not {value}", Mode::NAMES)
                })?;
                config.tmp_sweep = Some(mode);
            }
            RESUME => {
                let mode = value.as_str().and_then(Resume::parse).ok_or_else(|| {
                    format!(
                        "[{SECTION}] `{key}` is one of {}, not {value}",
                        Resume::NAMES
                    )
                })?;
                config.resume = Some(mode);
            }
            TIMED_APPROVAL => config.timed_approval = Some(boolean(key, value)?),
            AUTO_ARCHIVE => config.auto_archive = Some(boolean(key, value)?),
            ARCHIVE_AFTER => {
                let minutes = whole(key, value, "minutes")?;
                config.archive_after = Some(Duration::from_secs(minutes.saturating_mul(60)));
            }
            END_IDLE_AFTER => {
                let minutes = whole(key, value, "minutes")?;
                config.end_idle_after = Some(Duration::from_secs(minutes.saturating_mul(60)));
            }
            ARCHIVE_KEEP_DAYS => config.archive_keep_days = Some(whole(key, value, "days")?),
            AGENTS_PER_MICROSPACE => config.agents_per_microspace = Some(count(key, value)?),
            KEEP_AWAKE => {
                config.keep_awake = Some(match value.as_str() {
                    Some("on") => true,
                    Some("off") => false,
                    _ => value.as_bool().ok_or_else(|| {
                        format!("[{SECTION}] `{key}` is on or off, not {value}")
                    })?,
                });
            }
            MAIL_WAIT => config.mail_wait = Some(seconds(key, value)?),
            MAIL_WAIT_LOW => config.mail_wait_low = Some(seconds(key, value)?),
            MAIL_WAIT_LOW_MAX => config.mail_wait_low_max = Some(seconds(key, value)?),
            MAIL_WAIT_FOR => {
                let table = value.as_table().ok_or_else(|| {
                    format!("`{SECTION}.{key}` is a section of `\"CODE/NAME\" = seconds`: [{SECTION}.{key}]")
                })?;
                for (address, value) in table {
                    if !is_address(address) {
                        return Err(format!(
                            "[{SECTION}.{key}] `{address}` is not an agent's address (CODE/NAME)"
                        ));
                    }
                    let wait = seconds(&format!("{key}.{address}"), value)?;
                    config.mail_wait_for.insert(address.clone(), wait);
                }
            }
            LOG_LEVEL => {
                let text = value
                    .as_str()
                    .ok_or_else(|| format!("[{SECTION}] `{key}` is a level (a string)"))?;
                if !text.trim().is_empty() {
                    let level = text
                        .parse()
                        .map_err(|err| format!("[{SECTION}] `{key}`: {err}"))?;
                    config.log_level = Some(level);
                }
            }
            _ => unreachable!("every key in KEYS is matched"),
        }
    }
    Ok(())
}

/// `[pacing]`'s keys over those of the files before
fn apply_pacing(pacing: &mut Pacing, section: &Value) -> Result<(), String> {
    use microprotocol::pacing::Policy;
    let section = section
        .as_table()
        .ok_or_else(|| format!("`{PACING_SECTION}` is a section: [{PACING_SECTION}]"))?;
    let count = |key: &str, value: &Value| {
        value
            .as_integer()
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| *n >= 1)
            .ok_or_else(|| format!("[{PACING_SECTION}] `{key}` is a whole number, 1 or more, not {value}"))
    };
    #[allow(clippy::cast_precision_loss)]
    let number = |value: &Value| match value {
        Value::Integer(n) => Some(*n as f64),
        Value::Float(x) => Some(*x),
        _ => None,
    };
    for (key, value) in section {
        match key.as_str() {
            "policy" => {
                let policy = value
                    .as_str()
                    .and_then(|text| serde_json::from_value::<Policy>(text.into()).ok())
                    .filter(|policy| policy.is_known())
                    .ok_or_else(|| {
                        format!("[{PACING_SECTION}] `policy` is one of finish, economy, maximum, off, not {value}")
                    })?;
                pacing.policy = Some(policy);
            }
            "max_slots" => pacing.max_slots = Some(count(key, value)?),
            "api_slots" => pacing.api_slots = Some(count(key, value)?),
            "reserve" => {
                let reserve = number(value)
                    .filter(|x| (0.0..1.0).contains(x))
                    .ok_or_else(|| format!("[{PACING_SECTION}] `reserve` is a share, 0 to under 1, not {value}"))?;
                pacing.reserve = Some(reserve);
            }
            "credit_per_day" => {
                let credit = number(value)
                    .filter(|x| x.is_finite() && *x >= 0.0)
                    .ok_or_else(|| format!("[{PACING_SECTION}] `credit_per_day` is an amount, 0 or more, not {value}"))?;
                pacing.credit_per_day = Some(credit);
            }
            "coordinator" => {
                let code = value
                    .as_str()
                    .filter(|text| !text.is_empty())
                    .ok_or_else(|| format!("[{PACING_SECTION}] `coordinator` is a microspace's mail address (a string), not {value}"))?;
                pacing.coordinator = Some(code.to_owned());
            }
            "accounts" => pacing.accounts = Some(accounts(value)?),
            _ => {
                return Err(format!(
                    "[{PACING_SECTION}] has no key `{key}` (its keys: {})",
                    PACING_KEYS.join(", ")
                ))
            }
        }
    }
    Ok(())
}

/// `[pacing] accounts`, checked: a list of account names, none twice
/// (`anthropic1`, `anthropic` and `default` being the same account:
/// mitp's `claude_accounts::stored`)
fn accounts(value: &Value) -> Result<Vec<String>, String> {
    use microprotocol_util::claude_accounts::{is_valid_name, stored};
    let wrong = || format!("[{PACING_SECTION}] `accounts` is a list of Claude account names, not {value}");
    let list = value.as_array().ok_or_else(wrong)?;
    let mut names: Vec<String> = Vec::new();
    for item in list {
        let name = item.as_str().ok_or_else(wrong)?;
        if !is_valid_name(name) {
            return Err(format!(
                "[{PACING_SECTION}] `accounts`: {item} is not an account's name (lower-case letters, digits and -)"
            ));
        }
        if names.iter().any(|named| stored(named) == stored(name)) {
            return Err(format!("[{PACING_SECTION}] `accounts` names {item} twice"));
        }
        names.push(name.to_owned());
    }
    Ok(names)
}

fn parse(text: &str) -> Result<Table, String> {
    text.parse::<Table>()
        .map_err(|err| format!("not TOML: {}", err.message()))
}

/// the file's `format` and `version` lines, checked
fn check_version(table: &Table) -> Result<(), String> {
    let format = table.get("format").and_then(Value::as_str);
    let version = table.get("version").and_then(Value::as_integer);
    match (format, version) {
        (Some(FORMAT), Some(VERSION)) => Ok(()),
        (None, None) => Err(format!(
            "no `format` or `version`: it needs `format = \"{FORMAT}\"` and `version = {VERSION}` at the top"
        )),
        (Some(FORMAT), Some(other)) => Err(format!(
            "version {other}, but this fx-macroharness reads only version {VERSION}"
        )),
        (Some(FORMAT), None) => Err(format!("no `version`: it needs `version = {VERSION}`")),
        (Some(other), _) => Err(format!(
            "`format = {other:?}` isn't a macrospace config (`format = \"{FORMAT}\"`)"
        )),
        (None, Some(_)) => Err(format!("no `format`: it needs `format = \"{FORMAT}\"`")),
    }
}

fn strings(value: &Value) -> Option<Vec<String>> {
    value
        .as_array()?
        .iter()
        .map(|item| item.as_str().map(str::to_owned))
        .collect()
}

/// `CODE/NAME`: two parts, neither empty, no space
fn is_address(text: &str) -> bool {
    text.split_once('/').is_some_and(|(code, name)| {
        !code.is_empty() && !name.is_empty() && !name.contains('/')
    }) && !text.contains(char::is_whitespace)
}

/// `true` or `false`
fn boolean(key: &str, value: &Value) -> Result<bool, String> {
    value
        .as_bool()
        .ok_or_else(|| format!("[{SECTION}] `{key}` is true or false, not {value}"))
}

/// a whole number of `unit`, 0 or more
fn whole(key: &str, value: &Value, unit: &str) -> Result<u64, String> {
    value
        .as_integer()
        .and_then(|n| u64::try_from(n).ok())
        .ok_or_else(|| format!("[{SECTION}] `{key}` is a whole number of {unit}, not {value}"))
}

/// a whole number, 1 or more
fn count(key: &str, value: &Value) -> Result<usize, String> {
    value
        .as_integer()
        .and_then(|n| usize::try_from(n).ok())
        .filter(|n| *n >= 1)
        .ok_or_else(|| format!("[{SECTION}] `{key}` is a whole number, 1 or more, not {value}"))
}

/// a number of seconds, whole or not, as the flags take them
fn seconds(key: &str, value: &Value) -> Result<Duration, String> {
    #[allow(clippy::cast_precision_loss)]
    let secs = match value {
        Value::Integer(n) => Some(*n as f64),
        Value::Float(x) => Some(*x),
        _ => None,
    };
    secs.filter(|secs| secs.is_finite() && *secs >= 0.0)
        .map(Duration::from_secs_f64)
        .ok_or_else(|| format!("[{SECTION}] `{key}` is a number of seconds, not {value}"))
}

/// a path from the config: absolute, or from `~/` or a user root
pub fn expand(text: &str) -> Result<PathBuf, String> {
    let user_roots = || {
        let named: Vec<String> = USER_ROOTS.iter().map(|name| format!("$({name})")).collect();
        named.join(", ")
    };
    let elsewhere = |root: &str| {
        Err(format!(
            "{text:?}: {root} isn't a root a user-level path can start at (those are ~/, {})",
            user_roots()
        ))
    };
    match text
        .strip_prefix("$(")
        .and_then(|after| after.split_once(')'))
    {
        // a root of the suite, but the macrospace's or the microspace's
        Some((name, _)) if roots::ROOT_NAMES.contains(&name) && !USER_ROOTS.contains(&name) => {
            return elsewhere(&format!("$({name})"));
        }
        // `$/` and `$`: the microspace
        None if text.starts_with('$') && !text.starts_with("$$") && !text.starts_with("$(") => {
            return elsewhere("$/");
        }
        _ => {}
    }
    let expanded = roots::expand_leading_root(text, &user_roots_here())
        .map_err(|err| format!("{text:?}: {err}"))?;
    let path = PathBuf::from(expanded);
    if path.is_absolute() {
        Ok(path)
    } else {
        Err(format!(
            "{text:?} is relative: give an absolute path, or one from ~/ or a user root"
        ))
    }
}

/// the user's roots for this process (`HOME` and the `XDG_*_HOME` bases, as
/// fx-microprotocol's `locations` find them); the harness is in no
/// microspace, so it has none of the microspace's
fn user_roots_here() -> Roots {
    let text = |path: PathBuf| {
        Some(path.to_string_lossy().trim_end_matches('/').to_owned())
            .filter(|text| !text.is_empty())
    };
    Roots {
        home: text(locations::home_dir()),
        user_config: text(locations::config_dir()),
        user_state: text(locations::state_dir()),
        user_cache: text(locations::cache_dir()),
        macrospace: None,
        microspace: String::new(),
        microspace_config: String::new(),
        conversation_tmp: None,
        microspace_tmp: None,
        microagent_config: None,
    }
}

#[cfg(test)]
mod tests;
