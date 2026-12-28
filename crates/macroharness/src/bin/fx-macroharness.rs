//! fx-macroharness: the process behind one fx-macroscope window. It speaks
//! JSON lines on stdin and stdout (docs/protocol.md) and lives exactly as
//! long as its stdin stays open; or, with `--listen`, it is a headless
//! harness (docs/headless-harness-design.md), serving over loopback HTTP
//! until it is told to stop.

use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use macroharness_core::check_data;
use macroharness_core::hub::Settings;
use macroharness_links::headless;
use macroharness_links::stdio;
use macroharness_process::ProcessSpawner;
use macroharness_spaces::config;
use macroharness_spaces::microspaces;
use macroharness_spaces::sweep::Mode;
use microprotocol_log::{critical, Level, Options};

/// the program's name, as the suite's logs name its folder
const PROGRAM: &str = "fx-macroharness";

const USAGE: &str = "\
usage: fx-macroharness [--root DIR | --anonymous [--folder DIR]...] [--mica PROGRAM] [--macromail PROGRAM] [--shell PROGRAM] [--toolbox PROGRAM] [--no-shells] [--watcher-grace SECONDS] [--stop-timeout SECONDS] [--apns-config FILE] [--tmp-sweep MODE] [--resume MODE] [--log-level LEVEL]
       fx-macroharness --listen [--detach] [--port N] [--idle-exit SECONDS] [--root DIR] [the flags above]
       fx-macroharness --status | --stop [--root DIR]
       fx-macroharness --check-data [--root DIR | --anonymous [--folder DIR]...] [--apns-config FILE]

Runs one macrospace window's sessions, speaking JSON lines on stdin and stdout
(fx-macroharness's docs/protocol.md); stops, with every session, when stdin closes.

With --listen it serves instead with no window and no stdin: over HTTP on 127.0.0.1 alone (for
an ssh -L tunnel), in the foreground, until SIGTERM or SIGINT. It makes its own token, writes
where it listens, and the token, to one JSON line on stdout and to its state file (mode 0600,
in $(user-state)/macroharness/headless/), and holds a lock on the macrospace root: a second harness,
headless or on stdio, for the same root is refused (exit 3), naming the first. It ends, too,
after --idle-exit seconds with no client and nothing running. With --detach it starts in the
background (its log: $(user-state)/macroharness/headless/KEY.log) and prints the same line, or the line
of the one already running; it never fails for that.

The macrospace config (version 2) sets what no flag does: $(user-config)/macrospace.toml
and macrospace.local.toml, then the macrospace's .macrospace/config.toml and
config.local.toml, the narrower winning; the harness's keys are in [macroharness]
(watcher-grace, stop-timeout, tmp-sweep, idle-exit, resume, timed-approval-category, apns-config,
agents-per-microspace, read again every few seconds; log-level, read at the start), and the walk's in
exclude. A file that isn't version 2 stops it, naming the file.

Its log is the suite's: $(user-state)/logs/fx-macroharness/ (current.log is the newest file), each
line on stderr too; the old files in $(user-state) (macroharness/harness.log, macroharness/catch-up.log,
macroharness-tmp-sweep.log) are moved in at the start.

It reads only the current format of its data (the config, harness.local.json, secrets/credentials.json, apns.toml
and its key, and each conversation's meta.json and segment); it never converts or tolerates an older one.
At the start it checks them all, and refuses to start on any it can't read; fx-agents-install archives those files.

  --root DIR                the macrospace root (default: the current directory)
  --anonymous               no macrospace: serve the folders listed (by --folder, add-folder), no mover, no mail
  --folder DIR              list this folder at the start (with --anonymous; repeatable)
  --mica PROGRAM            MICA's program for agent sessions (default: fx-microharness, on PATH; from last known good, that install's bin/)
  --macromail PROGRAM       the mover's program for the mover session (default: fx-macromail, on PATH; from last known good, that install's bin/)
  --shell PROGRAM           the login shell terminal sessions run (default: $SHELL, else /bin/zsh)
  --toolbox PROGRAM         the toolbox's program, whose --open-file-viewer and --open-file-editor run viewer and editor sessions (default: fx-microtoolbox, on PATH; from last known good, that install's bin/)
  --no-shells               give agent sessions no shell link: the toolbox's shells aren't relayed, and the front end runs its `$` lines
  --watcher-grace SECONDS   how long a silently dropped watcher keeps its sessions and its place (default: 7200, two hours; config: watcher-grace)
  --stop-timeout SECONDS    how long an ended session's process has to exit before it is killed (default: 2; config: stop-timeout)
  --apns-config FILE        APNs's settings, for phone notifications (default: $(user-config)/secrets/apns/apns.toml; config: apns-config)
  --tmp-sweep MODE          what the sweeps of the microspaces' tmp/ folders do: off, dry-run (log what would go) or delete; at the start and daily (default: dry-run; config: tmp-sweep)
  --log-level LEVEL         the least level logged: trace, debug, info, warning, error or critical; a blank one counts as unset (default: config: log-level, else info)
  --resume MODE             what this start does with the agents the last harness left at work, for this run only, over every file: auto, ask (queue them until a go) or off; never written anywhere (default: config: resume, else auto; $FX_MACROHARNESS_RESUME, deprecated, when this isn't given)
  --listen                  serve headless: HTTP on 127.0.0.1, no stdin (needs a macrospace; not with --anonymous)
  --port N                  the port --listen takes (default: any free one; the state says which)
  --detach                  with --listen: start in the background and print the state line; if one runs for the root already, print its line and start nothing
  --idle-exit SECONDS       with --listen: end after this long with no client and no agent turn or terminal command running; 0: never (default: 1800; config: idle-exit)
  --status                  print the state line of the headless harness for the root; exit 1 when none runs
  --stop                    stop it (SIGTERM, then wait for it to end); exit 1 when none runs
  --declared-launch ...     (internal) a declared process's launch step: the harness starts it, never a person
  --check-data              check the data the harness reads (the start's check, alone and read-only): print one JSON line {path, reason} for each file that isn't the current format; exit 0 when all is current, 1 when any is listed, 2 when the check failed
  --version                 print the version
  --help                    print this help";

fn main() -> ExitCode {
    // a declared process's launch step: it execs the process's program, and returns only when it could not
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if argv.first().map(String::as_str) == Some(macroharness_spaces::launch::FLAG) {
        return ExitCode::from(macroharness_spaces::launch::main(&argv[1..]) as u8);
    }
    match parse(std::env::args().skip(1)) {
        Ok(Command::Listen(settings, port)) => {
            log_to_files(&settings);
            listen(*settings, port)
        }
        Ok(Command::Detach(settings)) => {
            log_to_stderr(&settings);
            detached(&settings)
        }
        Ok(Command::Status(settings)) => {
            log_to_stderr(&settings);
            match headless::status(&settings) {
                Ok(Some(running)) => {
                    println!("{}", running.to_line());
                    ExitCode::SUCCESS
                }
                Ok(None) => none_running(&settings),
                Err(message) => failed(&message),
            }
        }
        Ok(Command::Stop(settings)) => {
            log_to_stderr(&settings);
            match headless::stop(&settings) {
                Ok(true) => ExitCode::SUCCESS,
                Ok(false) => none_running(&settings),
                Err(message) => failed(&message),
            }
        }
        Ok(Command::Serve(settings)) => {
            log_to_files(&settings);
            if let Err(message) = headless::refuse_if_held(&settings) {
                critical!("{message}");
                return ExitCode::from(3);
            }
            stdio::serve(
                *settings,
                Box::new(ProcessSpawner),
                std::io::stdin(),
                std::io::stdout(),
            );
            tracing::info!("{PROGRAM} stopped");
            ExitCode::SUCCESS
        }
        Ok(Command::Check(settings)) => {
            log_to_stderr(&settings);
            ExitCode::from(check_data::main(&settings) as u8)
        }
        Ok(Command::Print(text)) => {
            println!("{text}");
            ExitCode::SUCCESS
        }
        Err(Refusal::Usage(message)) => {
            eprintln!("fx-macroharness: {message}\n\n{USAGE}");
            ExitCode::from(2)
        }
        Err(Refusal::Config(message)) => {
            eprintln!("fx-macroharness: the config won't read: {message}");
            ExitCode::from(2)
        }
        Err(Refusal::Data(text)) => {
            eprintln!("{text}");
            ExitCode::from(2)
        }
    }
}

/// the harness's log, for serving: its lines at the settings' level to
/// `logs/fx-macroharness/` and stderr, the old log files moved in first;
/// a log that can't start is said on stderr, and the harness serves on.
/// Its first lines: the start (version, pid, root, level) and the config
/// files read
fn log_to_files(settings: &Settings) {
    let options = Options::new(settings.log_level).stderr(true);
    let moved = match microprotocol_log::log_dir(PROGRAM) {
        Ok(logs) => macroharness_wire::log::move_old(&settings.state_dir, &logs),
        Err(_) => Vec::new(),
    };
    if let Err(err) = microprotocol_log::init(PROGRAM, options) {
        eprintln!("{PROGRAM}: no log: {err}");
    }
    let root = if settings.anonymous {
        "no macrospace".to_owned()
    } else {
        format!("root {}", settings.root.display())
    };
    tracing::info!(
        "{PROGRAM} {} started, pid {}, {root}, level {}",
        env!("CARGO_PKG_VERSION"),
        std::process::id(),
        settings.log_level
    );
    tracing::info!("{}", config_line(settings));
    for path in moved {
        tracing::info!("an old log moved in as {}", path.display());
    }
}

/// the config files the harness read at its start, as the log says it
fn config_line(settings: &Settings) -> String {
    let root = (!settings.anonymous).then_some(settings.root.as_path());
    let read: Vec<String> = config::layers(&settings.user_config, root)
        .into_iter()
        .filter(|layer| layer.path.is_file())
        .map(|layer| layer.path.display().to_string())
        .collect();
    if read.is_empty() {
        "config: no file, the defaults".to_owned()
    } else {
        format!("config read: {}", read.join(", "))
    }
}

/// the log of a command that only asks (`--status`, `--stop`, `--detach`,
/// `--check-data`): its lines to stderr alone, as no file is its to write
fn log_to_stderr(settings: &Settings) {
    let _ = microprotocol_log::init_stderr(Options::new(settings.log_level));
}

/// `--listen --detach`: the harness for the root, started if none runs, as its line
fn detached(settings: &Settings) -> ExitCode {
    // this run again, as `--listen` alone
    let args: Vec<_> = std::env::args_os()
        .skip(1)
        .filter(|arg| arg != "--detach")
        .collect();
    let started = std::env::current_exe()
        .map_err(|err| format!("can't find this program: {err}"))
        .and_then(|exe| headless::detach(settings, &exe, &args));
    match started {
        Ok(running) => {
            println!("{}", running.to_line());
            ExitCode::SUCCESS
        }
        Err(message) => failed(&message),
    }
}

/// `--listen`: serve headless, on this port (or a free one)
fn listen(settings: Settings, port: Option<u16>) -> ExitCode {
    let served = headless::serve(settings, Box::new(ProcessSpawner), port, |running| {
        // the one way the harness's start is told to whoever started it
        println!("{}", running.to_line());
        let _ = std::io::stdout().flush();
    });
    match served {
        Ok(()) => {
            tracing::info!("{PROGRAM} stopped");
            ExitCode::SUCCESS
        }
        Err(err @ headless::Error::Held(_)) => {
            critical!("{err}");
            ExitCode::from(3)
        }
        Err(err) => {
            critical!("{err}");
            ExitCode::from(1)
        }
    }
}

fn none_running(settings: &Settings) -> ExitCode {
    eprintln!(
        "fx-macroharness: no headless harness serves {}",
        settings.root.display()
    );
    ExitCode::from(1)
}

fn failed(message: &str) -> ExitCode {
    eprintln!("fx-macroharness: {message}");
    ExitCode::from(1)
}

enum Command {
    Serve(Box<Settings>),
    /// `--listen`, on this port
    Listen(Box<Settings>, Option<u16>),
    /// `--listen --detach`
    Detach(Box<Settings>),
    /// `--status`
    Status(Box<Settings>),
    /// `--stop`
    Stop(Box<Settings>),
    /// `--check-data`: the check alone
    Check(Box<Settings>),
    Print(String),
}

/// why the harness won't start
enum Refusal {
    /// the command line is wrong: the usage follows
    Usage(String),
    /// a config file is wrong: it names the file
    Config(String),
    /// data it reads isn't the current format: the findings, and what to do
    Data(String),
}

impl From<String> for Refusal {
    fn from(message: String) -> Self {
        Refusal::Usage(message)
    }
}

impl From<&str> for Refusal {
    fn from(message: &str) -> Self {
        Refusal::Usage(message.into())
    }
}

fn parse(args: impl Iterator<Item = String>) -> Result<Command, Refusal> {
    let mut args = args;
    let mut root = None;
    let mut anonymous = false;
    let mut folders = Vec::new();
    let mut mica = None;
    let mut macromail = None;
    let mut shell = None;
    let mut toolbox = None;
    let mut grace = None;
    let mut stop_timeout = None;
    let mut apns = None;
    let mut tmp_sweep = None;
    let mut resume = None;
    let mut shells = true;
    let mut check = false;
    let mut listen = false;
    let mut port = None;
    let mut detach = false;
    let mut idle_exit = None;
    let mut status = false;
    let mut stop = false;
    let mut log_level = None;
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or_else(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--root" => root = Some(PathBuf::from(value()?)),
            "--anonymous" => anonymous = true,
            "--folder" => folders.push(PathBuf::from(value()?)),
            "--mica" => mica = Some(value()?),
            "--macromail" => macromail = Some(value()?),
            "--shell" => shell = Some(value()?),
            "--toolbox" => toolbox = Some(value()?),
            "--no-shells" => shells = false,
            "--check-data" => check = true,
            "--listen" => listen = true,
            "--detach" => detach = true,
            "--idle-exit" => idle_exit = Some(seconds(&arg, &value()?)?),
            "--log-level" => {
                // checked here, so a wrong one refuses before the root is looked for
                let text = value()?;
                microprotocol_log::resolve(Some(&text), None)
                    .map_err(|err| format!("--log-level: {err}"))?;
                log_level = Some(text);
            }
            "--status" => status = true,
            "--stop" => stop = true,
            "--port" => {
                let text = value()?;
                port = Some(
                    text.parse::<u16>()
                        .map_err(|_| format!("--port takes a port number, not {text:?}"))?,
                );
            }
            "--watcher-grace" => grace = Some(seconds(&arg, &value()?)?),
            "--stop-timeout" => stop_timeout = Some(seconds(&arg, &value()?)?),
            "--apns-config" => apns = Some(PathBuf::from(value()?)),
            "--tmp-sweep" => {
                let text = value()?;
                tmp_sweep = Some(Mode::parse(&text).ok_or_else(|| {
                    format!("--tmp-sweep takes one of {}, not {text:?}", Mode::NAMES)
                })?);
            }
            "--resume" => {
                let text = value()?;
                resume = Some(config::Resume::parse(&text).ok_or_else(|| {
                    format!("--resume takes one of {}, not {text:?}", config::Resume::NAMES)
                })?);
            }
            "--version" => {
                return Ok(Command::Print(format!(
                    "fx-macroharness {}",
                    env!("CARGO_PKG_VERSION")
                )))
            }
            "--help" | "-h" => return Ok(Command::Print(USAGE.into())),
            other => return Err(format!("unknown argument {other:?}").into()),
        }
    }
    if usize::from(listen) + usize::from(status) + usize::from(stop) + usize::from(check) > 1 {
        return Err("--listen, --status, --stop and --check-data are each alone".into());
    }
    if port.is_some() && !listen {
        return Err("--port needs --listen".into());
    }
    if (detach || idle_exit.is_some()) && !listen {
        return Err("--detach and --idle-exit need --listen".into());
    }
    if anonymous && (listen || status || stop) {
        return Err("--listen, --status and --stop need a macrospace, not --anonymous".into());
    }
    let mut settings = if anonymous {
        if root.is_some() {
            return Err("--anonymous has no --root".into());
        }
        Settings::anonymous(listed(folders)?)
    } else {
        if !folders.is_empty() {
            return Err("--folder needs --anonymous".into());
        }
        Settings::new(macrospace(root)?)
    };
    // the flags over the config, the config over the defaults
    // (a config that won't read is a finding of the check, which lists its
    // files; the defaults stand in for it until then)
    let loaded = config::load_for(
        &settings.user_config,
        (!settings.anonymous).then_some(settings.root.as_path()),
    );
    let config = loaded.clone().unwrap_or_default();
    settings.host = macroharness_wire::host::detect();
    if let Some(mica) = mica {
        settings.mica = mica;
    }
    if let Some(macromail) = macromail {
        settings.macromail = macromail;
    }
    if let Some(shell) = shell {
        settings.shell = shell;
    }
    if let Some(toolbox) = toolbox {
        settings.toolbox = toolbox;
    }
    settings.grace = grace.or(config.grace).unwrap_or(Settings::DEFAULT_GRACE);
    settings.stop_timeout = stop_timeout
        .or(config.stop_timeout)
        .unwrap_or(Settings::DEFAULT_STOP_TIMEOUT);
    settings.apns = Some(
        apns.or(config.apns_config.clone())
            .unwrap_or_else(macroharness_push::default_config),
    );
    settings.tmp_sweep = tmp_sweep.or(config.tmp_sweep).unwrap_or_default();
    settings.shells = shells;
    settings.pacing = config.pacing.clone();
    settings.timed_approval = config.timed_approval.unwrap_or(false);
    settings.auto_archive = config.auto_archive.unwrap_or(true);
    settings.keep_awake = config.keep_awake.unwrap_or(true);
    if let Some(after) = config.archive_after {
        settings.archive_after = after;
    }
    if let Some(after) = config.end_idle_after {
        settings.end_idle_after = after;
    }
    if let Some(days) = config.archive_keep_days {
        settings.archive_keep_days = days;
    }
    if let Some(cap) = config.agents_per_microspace {
        settings.agent_cap = cap;
    }
    settings.mail_settle_from(&config);
    // (the "(no macrospace)" window has no colour of its own)
    settings.color = config.color.filter(|_| !settings.anonymous);
    if !settings.anonymous {
        settings.agent_colors = config.agent_colors;
        settings.agent_color_default = config.agent_color_default;
    }
    // (only a headless harness idles out; a window's ends with its stdin)
    if listen {
        let idle = idle_exit
            .or(config.idle_exit)
            .unwrap_or(Settings::DEFAULT_IDLE_EXIT);
        settings.idle_exit = (!idle.is_zero()).then_some(idle);
    }
    // (both were checked as they were read)
    settings.log_level =
        microprotocol_log::resolve(log_level.as_deref(), config.log_level.map(Level::as_str))
            .map_err(|err| format!("--log-level: {err}"))?;
    if check {
        return Ok(Command::Check(Box::new(settings)));
    }
    // (status and stop read no data of the macrospace's: they only look for the harness)
    if status {
        return Ok(Command::Status(Box::new(settings)));
    }
    if stop {
        return Ok(Command::Stop(Box::new(settings)));
    }
    let findings = check_data::check(&settings);
    if !findings.is_empty() {
        return Err(Refusal::Data(check_data::refusal(&findings)));
    }
    // (the check lists every file of a config that won't read)
    loaded.map_err(Refusal::Config)?;
    // (for this run only: never written anywhere; the variable only
    // without the option, ev-maha-1)
    let env = std::env::var(config::RESUME_ENV).ok();
    let (mode, deprecated) =
        config::resume_for(resume, env.as_deref(), config.resume).map_err(Refusal::Config)?;
    if deprecated {
        eprintln!("fx-macroharness: {}", config::RESUME_ENV_DEPRECATED);
    }
    settings.resume = mode;
    if detach {
        return Ok(Command::Detach(Box::new(settings)));
    }
    if listen {
        return Ok(Command::Listen(Box::new(settings), port));
    }
    Ok(Command::Serve(Box::new(settings)))
}

/// the macrospace root: `--root`, else the current directory
fn macrospace(root: Option<PathBuf>) -> Result<PathBuf, String> {
    let root = match root {
        Some(root) => root,
        None => current_dir()?,
    };
    let root = root
        .canonicalize()
        .map_err(|err| format!("--root {}: {err}", root.display()))?;
    if !root.is_dir() {
        return Err(format!("--root {} is not a directory", root.display()));
    }
    Ok(root)
}

/// the `--folder`s, as locations (a relative one from the current directory)
fn listed(folders: Vec<PathBuf>) -> Result<Vec<String>, String> {
    let mut locations = Vec::new();
    for folder in folders {
        let folder = if folder.is_absolute() {
            folder
        } else {
            current_dir()?.join(folder)
        };
        let location = microspaces::canonical_folder(&folder.display().to_string())
            .map_err(|message| format!("--folder: {message}"))?;
        if !locations.contains(&location) {
            locations.push(location);
        }
    }
    Ok(locations)
}

fn current_dir() -> Result<PathBuf, String> {
    std::env::current_dir().map_err(|err| format!("no current directory: {err}"))
}

fn seconds(flag: &str, value: &str) -> Result<Duration, String> {
    value
        .parse::<f64>()
        .ok()
        .filter(|secs| secs.is_finite() && *secs >= 0.0)
        .map(Duration::from_secs_f64)
        .ok_or_else(|| format!("{flag} takes a number of seconds, not {value:?}"))
}
