//! The fenced set: which path-only links (a `[toolbox.links]` entry with no
//! target) every sandboxed process on the Mac fences, so an agent may follow
//! them (the suite's design `2026-12-02-hand-declared-path-only-links-design.md`,
//! "The launcher" and "The fenced set across the Mac").
//!
//! - **At each launch** of a viewer or editor
//!   ([`Fencing::fence`]): the links are loaded again (mitp's loader, the
//!   user's own `microspace.local.toml`), and passed in `--links` to a toolbox
//!   reporting `path-only-links`: every target-form entry, a `within` one to a
//!   toolbox reporting `within-links`, and a path-only one only when the set
//!   names it
//! - **What a process fences:** every path-only entry loaded, when its toolbox
//!   reports `self-loaded-links` (it loads them itself); none otherwise, or
//!   when `--features` fails (unknown is stale). An unsandboxed launch is
//!   left out: the human approves each command in it
//! - **Each MICA's `hello`** names what its own processes fence
//!   ([`Fencing::hello`]); one without the field names none
//! - **This harness's record:** the entries every open process fences and
//!   every `hello` names, of those the latest load declares; written to
//!   `<id>.json` in the records' folder (`<id>.lock` beside it, held with
//!   `flock`) before the launch that needs it; dropped when nothing is open,
//!   so an idle harness holds nothing back
//! - **The set:** this harness's record, less what any other live record on
//!   the Mac leaves out; a record counts while its lock is held; one that
//!   can't be read empties the set. Read again at each launch, `hello` and end,
//!   and every `fenced_poll` while a record is held
//! - **A view that fences less** than a later load declares holds the entry
//!   out until it closes (the agent's shells are its toolbox's, which loads
//!   the links itself)
//! - **Not handled:** a hidden window's views count as open (the core doesn't
//!   know a window is hidden)

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant, SystemTime};

use microprotocol::shell::UNSANDBOXED_FLAG;
use microprotocol_util::clock::LocalTime;
use microprotocol_util::locations::MICROSPACE_ENV_VAR;
use microprotocol_sandbox::config_tiers::{self, TierFile};
use microprotocol_sandbox::links::{self, DeclaredLink};
use serde_json::Value;

use super::{harness_line, Hub};
use macroharness_process::Launch;
use macroharness_sessions::agent;
use macroharness_wire::walked::{Dir, Kind};

/// how often a writer starts again when its lock file is replaced under it
const LOCK_TRIES: usize = 5;

/// how long a toolbox has to answer `--features`
const FEATURES_TIMEOUT: Duration = Duration::from_secs(10);

/// the user's own config file, the one tier that declares links
const OWN_CONFIG: &str = "microspace.local.toml";

/// the records' folder under the state folder `state_dir` (mitp's
/// `FENCED_RECORDS_FOLDER`)
pub fn records_folder(state_dir: &Path) -> PathBuf {
    let rel = links::FENCED_RECORDS_FOLDER.trim_start_matches("$(user-state)/");
    state_dir.join(rel.trim_end_matches('/'))
}

/// what a toolbox reports to `--features`
pub trait FeatureProbe: Send {
    /// the features of the toolbox `program` (a path, or a name on `PATH`),
    /// or why it could not say
    fn features(&mut self, program: &str) -> Result<Vec<String>, String>;
}

/// the probe of a harness: runs the toolbox, its answer kept per binary (by
/// its path, inode and mtime, since an install replaces it in place); only an
/// answer is kept, a failure is asked again next time
#[derive(Default)]
pub struct CommandProbe {
    answers: BTreeMap<PathBuf, ((u64, SystemTime), Vec<String>)>,
}

impl FeatureProbe for CommandProbe {
    fn features(&mut self, program: &str) -> Result<Vec<String>, String> {
        let path = resolve(program).ok_or_else(|| format!("no {program} on PATH"))?;
        let meta = std::fs::metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let stamp = (meta.ino(), meta.modified().unwrap_or(SystemTime::UNIX_EPOCH));
        if let Some((seen, features)) = self.answers.get(&path) {
            if *seen == stamp {
                return Ok(features.clone());
            }
        }
        let features = features_of(&path)?;
        self.answers.insert(path, (stamp, features.clone()));
        Ok(features)
    }
}

/// the probe of a unit test that names none: no toolbox is ever run
struct NoProbe;

impl FeatureProbe for NoProbe {
    fn features(&mut self, _program: &str) -> Result<Vec<String>, String> {
        Err("no probe in unit tests".into())
    }
}

/// a harness's probe; in unit tests one that never runs a toolbox
pub fn default_probe() -> Box<dyn FeatureProbe> {
    if cfg!(test) {
        Box::new(NoProbe)
    } else {
        Box::new(CommandProbe::default())
    }
}

/// `program` as a path: itself when it names a folder, else found on `PATH`
fn resolve(program: &str) -> Option<PathBuf> {
    if program.contains('/') {
        return Some(PathBuf::from(program));
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(program))
        .find(|candidate| candidate.is_file())
}

/// what the toolbox at `path` answers to `--features` within the timeout: one
/// feature per line; a toolbox still running when it is up is killed
fn features_of(path: &Path) -> Result<Vec<String>, String> {
    let mut child = std::process::Command::new(path)
        .arg("--features")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("{} could not run: {e}", path.display()))?;
    let stdout = drain(child.stdout.take());
    let deadline = Instant::now() + FEATURES_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10))
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{} --features gave no answer", path.display()));
            }
            Err(e) => return Err(format!("{} could not run: {e}", path.display())),
        }
    };
    if !status.success() {
        return Err(format!("{} --features failed", path.display()));
    }
    let left = deadline
        .saturating_duration_since(Instant::now())
        .max(Duration::from_millis(200));
    let bytes = stdout.recv_timeout(left).unwrap_or_default();
    Ok(String::from_utf8_lossy(&bytes)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect())
}

/// a thread that reads a child's pipe to its end and sends what it read
pub(super) fn drain(pipe: Option<impl Read + Send + 'static>) -> Receiver<Vec<u8>> {
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut bytes);
        }
        let _ = sender.send(bytes);
    });
    receiver
}

/// one open sandboxed process: the path-only entries it fences
struct Process {
    fences: Vec<String>,
}

/// this harness's record while it stands: its folder, its lock (flocked), and
/// the paths last written
struct Held {
    dir: Dir,
    _lock: File,
    written: Option<Vec<String>>,
}

/// the fenced set, as one harness keeps it
pub struct Fencing {
    /// the records' folder; none: no record written or read
    folder: Option<PathBuf>,
    /// the name of this harness's record and lock (its process id)
    id: u32,
    /// the user's own config file
    config: PathBuf,
    /// this harness's root, the microspace root the links expand against
    root: String,
    /// the environment the links expand against, in place of this process's
    /// (a test's)
    environ: Option<BTreeMap<String, String>>,
    probe: Box<dyn FeatureProbe>,
    poll_every: Duration,
    held: Option<Held>,
    /// the links of the latest load, and its warnings
    loaded: Vec<DeclaredLink>,
    warnings: Vec<String>,
    /// the open sandboxed processes, by instance key
    processes: BTreeMap<String, Process>,
    /// what each agent session's `hello` named, by its instance key
    hellos: BTreeMap<String, Vec<String>>,
    set: Vec<String>,
    /// the set the agents were last told
    told: Vec<String>,
    poll_at: Option<Instant>,
}

impl Fencing {
    /// `folder` the records' folder (none: no records), `user_config` the
    /// user's config folder, `root` this harness's root
    pub fn new(folder: Option<PathBuf>, user_config: &Path, root: &Path, poll_every: Duration) -> Self {
        Self {
            folder,
            id: std::process::id(),
            config: user_config.join(OWN_CONFIG),
            root: root.to_string_lossy().into_owned(),
            environ: None,
            probe: default_probe(),
            poll_every,
            held: None,
            loaded: Vec::new(),
            warnings: Vec::new(),
            processes: BTreeMap::new(),
            hellos: BTreeMap::new(),
            set: Vec::new(),
            told: Vec::new(),
            poll_at: None,
        }
    }

    /// with a probe of the test's own
    #[cfg(test)]
    pub fn with_probe(mut self, probe: Box<dyn FeatureProbe>) -> Self {
        self.probe = probe;
        self
    }

    /// with `env` in place of this process's environment
    #[cfg(test)]
    pub fn with_environ(mut self, env: BTreeMap<String, String>) -> Self {
        self.environ = Some(env);
        self
    }

    /// with a record named for `id`, not this process (two harnesses in one
    /// test)
    pub fn with_id(mut self, id: u32) -> Self {
        self.id = id;
        self
    }

    /// the current set
    pub fn set(&self) -> &[String] {
        &self.set
    }

    /// the set, when it differs from the one the agents were last told (and
    /// it counts as told from now)
    pub fn untold(&mut self) -> Option<Vec<String>> {
        if self.set == self.told {
            return None;
        }
        self.told = self.set.clone();
        Some(self.set.clone())
    }

    /// `launch`, with the links it should be passed, for the sandboxed process
    /// `key`, whose record is written first; an unsandboxed one as it is
    pub fn fence(&mut self, mut launch: Launch, key: &str) -> Launch {
        if launch.args.iter().any(|arg| arg == UNSANDBOXED_FLAG) {
            return launch;
        }
        self.reload();
        let features = self.probe.features(&launch.program).unwrap_or_default();
        let has = |feature: &str| features.iter().any(|f| f == feature);
        let fences = if has(links::TOOLBOX_FEATURE_SELF_LOADED_LINKS) {
            self.path_only()
        } else {
            Vec::new()
        };
        self.processes.insert(key.to_owned(), Process { fences });
        self.sync();
        if has(links::TOOLBOX_FEATURE_PATH_ONLY_LINKS) {
            let within = has(links::TOOLBOX_FEATURE_WITHIN_LINKS);
            let passed: Vec<DeclaredLink> = self
                .loaded
                .iter()
                .filter(|link| match (&link.target, &link.within) {
                    (Some(_), _) => true,
                    (None, Some(_)) => within,
                    (None, None) => self.set.contains(&link.path),
                })
                .cloned()
                .collect();
            launch.args.push("--links".into());
            launch.args.push(links::links_to_json(&passed));
        }
        launch
    }

    /// the instance `key` is gone (a process, or an agent session's MICA)
    pub fn forget(&mut self, key: &str) {
        let process = self.processes.remove(key).is_some();
        let hello = self.hellos.remove(key).is_some();
        if process || hello {
            self.sync();
        }
    }

    /// the agent session `key`'s MICA said `hello`, naming `fenced`
    pub fn hello(&mut self, key: &str, fenced: Vec<String>) {
        self.reload();
        self.hellos.insert(key.to_owned(), fenced);
        self.sync();
    }

    /// the links loaded again, and the set taken again (an agent launching)
    pub fn refresh(&mut self) {
        self.reload();
        self.sync();
    }

    /// when the records are next read again
    pub fn due(&self) -> Option<Instant> {
        self.poll_at
    }

    /// read the records again, when due
    pub fn poll(&mut self, now: Instant) {
        if self.poll_at.is_some_and(|at| at <= now) {
            self.poll_at = Some(now + self.poll_every);
            self.retake();
        }
    }

    /// the path-only entries of the latest load
    fn path_only(&self) -> Vec<String> {
        self.loaded
            .iter()
            .filter(|link| link.target.is_none() && link.within.is_none())
            .map(|link| link.path.clone())
            .collect()
    }

    /// load the links again (a config that can't be read declares none of
    /// its own); its warnings logged when they change
    ///
    /// - **Expanded against this harness's root:** `MICA_MICROSPACE_ROOT` is
    ///   set to it, whatever the environment says; FXMacroscope starts the
    ///   harness without it, and the harness freezes no root, so without it
    ///   the expansion panics (1.183.0)
    fn reload(&mut self) {
        let mut env = self.environ.clone().unwrap_or_else(microprotocol_sandbox::toolbox_config::environ);
        env.insert(MICROSPACE_ENV_VAR.to_owned(), self.root.clone());
        let file = TierFile::new(config_tiers::TIER_GLOBAL_LOCAL, &self.config);
        let (tiers, mut warnings) = match config_tiers::load_tier(&file) {
            Ok(tier) => (vec![tier], Vec::new()),
            Err(e) => (Vec::new(), vec![e]),
        };
        let (loaded, more) = links::load_with(&tiers, &env);
        warnings.extend(more);
        if warnings != self.warnings {
            for warning in &warnings {
                tracing::warn!("links: {warning}");
            }
        }
        self.loaded = loaded;
        self.warnings = warnings;
    }

    /// this harness's record: what every open process fences and every
    /// `hello` names, of the latest load's path-only entries (all of them,
    /// with nothing open)
    fn own(&self) -> Vec<String> {
        self.path_only()
            .into_iter()
            .filter(|path| {
                self.processes.values().all(|p| p.fences.contains(path))
                    && self.hellos.values().all(|named| named.contains(path))
            })
            .collect()
    }

    /// the record written (or dropped, with nothing open), and the set taken
    /// again
    fn sync(&mut self) {
        if self.processes.is_empty() && self.hellos.is_empty() {
            self.drop_record();
        } else {
            let own = self.own();
            if let Err(e) = self.write_record(own) {
                tracing::warn!("the fenced record: {e}");
            }
        }
        self.retake();
    }

    /// write this harness's record naming `paths`, when it changed; the
    /// folder made, stale records swept and the lock taken the first time
    fn write_record(&mut self, paths: Vec<String>) -> io::Result<()> {
        let Some(folder) = self.folder.clone() else { return Ok(()) };
        if self.held.is_none() {
            std::fs::create_dir_all(&folder)?;
            let dir = Dir::open_root(&folder)?;
            sweep(&dir, self.id);
            let lock = take_lock(&dir, &lock_name(self.id))?;
            self.held = Some(Held { dir, _lock: lock, written: None });
            self.poll_at = (!self.poll_every.is_zero()).then(|| Instant::now() + self.poll_every);
        }
        let held = self.held.as_mut().expect("held");
        if held.written.as_ref() == Some(&paths) {
            return Ok(());
        }
        let body = serde_json::json!({"paths": paths, "written": LocalTime::now().iso_seconds()});
        let (part, whole) = (part_name(self.id), record_name(self.id));
        let _ = held.dir.remove_entry(OsStr::new(&part));
        held.dir.write_new(OsStr::new(&part), format!("{body}\n").as_bytes())?;
        held.dir.rename_into(OsStr::new(&part), &held.dir, OsStr::new(&whole))?;
        held.written = Some(paths);
        Ok(())
    }

    /// drop this harness's record, then its lock; nothing when there is none
    fn drop_record(&mut self) {
        self.poll_at = None;
        let Some(held) = self.held.take() else { return };
        let _ = held.dir.remove_entry(OsStr::new(&record_name(self.id)));
        let _ = held.dir.remove_entry(OsStr::new(&lock_name(self.id)));
    }

    /// the set taken again: this harness's record, less what any other live
    /// record leaves out; empty when a live record can't be read
    fn retake(&mut self) {
        let mut set = self.own();
        if let Some(folder) = &self.folder {
            match others(folder, self.id) {
                Ok(records) => {
                    for named in records {
                        set.retain(|path| named.contains(path));
                    }
                }
                Err(e) => {
                    tracing::warn!("the fenced records: {e}");
                    set.clear();
                }
            }
        }
        self.set = set;
    }

}

impl Drop for Fencing {
    fn drop(&mut self) {
        self.drop_record();
    }
}

impl Hub {
    /// every agent's MICA told the fenced set in a `harness` line, when it
    /// changed since they were last told
    pub(super) fn tell_fenced(&mut self) {
        let Some(set) = self.fencing.untold() else { return };
        let start = !self.settings.anonymous;
        for live in self.sessions.values_mut().filter(|live| live.kind == agent::KIND) {
            live.instance.send(harness_line(live.shells.is_some(), true, start, set.clone()));
        }
    }

    /// an agent's `hello`: what its own processes fence (none, from a MICA
    /// that doesn't say)
    pub(super) fn fenced_hello(&mut self, session: &str, hello: &Value) {
        let fenced = hello
            .get("fenced_links")
            .and_then(|named| serde_json::from_value::<Vec<String>>(named.clone()).ok())
            .unwrap_or_default();
        self.fencing.hello(session, fenced);
        self.tell_fenced();
    }
}

fn record_name(id: u32) -> String {
    format!("{id}.json")
}

fn part_name(id: u32) -> String {
    format!("{id}.json.part")
}

fn lock_name(id: u32) -> String {
    format!("{id}.lock")
}

/// the id a record's file is named for: its record, its lock, or a record
/// half written
fn id_of(name: &str) -> Option<u32> {
    [".json", ".lock", ".json.part"]
        .iter()
        .find_map(|suffix| name.strip_suffix(suffix)?.parse().ok())
}

/// `flock` with `how`: whether it was taken
fn flock(file: &File, how: libc::c_int) -> bool {
    // SAFETY: flock takes a descriptor this process owns and touches no memory
    unsafe { libc::flock(file.as_raw_fd(), how) == 0 }
}

/// the lock file `name` in `dir`, made when missing and held; started again
/// when the file at the path is no longer the one locked (a sweep deleted it
/// meanwhile)
fn take_lock(dir: &Dir, name: &str) -> io::Result<File> {
    for _ in 0..LOCK_TRIES {
        match dir.write_new(OsStr::new(name), b"") {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        let file = dir.open_file(OsStr::new(name))?;
        if !flock(&file, libc::LOCK_EX) {
            return Err(io::Error::last_os_error());
        }
        if same_file(dir, name, &file) {
            return Ok(file);
        }
    }
    Err(io::Error::other(format!("the lock file {name} kept being replaced")))
}

/// the file at `name` in `dir` is still `file` (device and inode)
fn same_file(dir: &Dir, name: &str, file: &File) -> bool {
    let (Ok(at), Ok(held)) = (std::fs::symlink_metadata(dir.join(name)), file.metadata()) else {
        return false;
    };
    at.is_file() && (at.dev(), at.ino()) == (held.dev(), held.ino())
}

/// the file names in `dir`
fn file_names(dir: &Dir) -> io::Result<Vec<String>> {
    Ok(dir
        .entries()?
        .into_iter()
        .filter(|(_, kind)| *kind == Kind::File)
        .filter_map(|(name, _)| name.into_string().ok())
        .collect())
}

/// delete every other writer's files whose lock is free (its writer is gone),
/// holding that lock while it deletes them; a writer's files with no lock file
/// at all too (a writer makes its lock first)
fn sweep(dir: &Dir, own: u32) {
    let Ok(names) = file_names(dir) else { return };
    let ids: BTreeSet<u32> = names
        .iter()
        .filter_map(|name| id_of(name))
        .filter(|id| *id != own)
        .collect();
    for id in ids {
        let (record, part, lock) = (record_name(id), part_name(id), lock_name(id));
        let remove = |name: &str| {
            if names.iter().any(|n| n == name) {
                let _ = dir.remove_entry(OsStr::new(name));
            }
        };
        if !names.contains(&lock) {
            remove(&record);
            remove(&part);
            continue;
        }
        let Ok(file) = dir.open_file(OsStr::new(&lock)) else { continue };
        if flock(&file, libc::LOCK_EX | libc::LOCK_NB) && same_file(dir, &lock, &file) {
            remove(&record);
            remove(&part);
            remove(&lock);
        }
    }
}

/// the paths each other live record in `folder` names (none when the folder
/// is missing); an error when a live record can't be read
fn others(folder: &Path, own: u32) -> Result<Vec<Vec<String>>, String> {
    let dir = match Dir::open_root(folder) {
        Ok(dir) => dir,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("{}: {e}", folder.display())),
    };
    let names = file_names(&dir).map_err(|e| format!("{}: {e}", folder.display()))?;
    let mut records = Vec::new();
    for name in &names {
        let Some(id) = name.strip_suffix(".json").and_then(|id| id.parse::<u32>().ok()) else {
            continue;
        };
        if id == own || !live(&dir, &lock_name(id)) {
            continue;
        }
        let bytes = match dir.read_file(OsStr::new(name)) {
            Ok(bytes) => bytes,
            // dropped meanwhile
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("{name}: {e}")),
        };
        records.push(paths_of(&bytes).ok_or_else(|| format!("{name}: not a record"))?);
    }
    Ok(records)
}

/// the paths a record names
fn paths_of(bytes: &[u8]) -> Option<Vec<String>> {
    let record: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    record
        .get("paths")?
        .as_array()?
        .iter()
        .map(|path| path.as_str().map(str::to_owned))
        .collect()
}

/// the lock `name` in `dir` is held (its writer lives): a shared lock can't
/// be taken on it; a lock that can't be opened but is there counts as held
fn live(dir: &Dir, name: &str) -> bool {
    match dir.open_file(OsStr::new(name)) {
        Ok(file) => !flock(&file, libc::LOCK_SH | libc::LOCK_NB),
        Err(e) => e.kind() != io::ErrorKind::NotFound,
    }
}

/// a toolbox's `--features` as the test sets them: none until it does; an
/// error once it sets `None`
#[cfg(test)]
#[derive(Clone)]
pub struct FakeProbe(pub std::sync::Arc<std::sync::Mutex<Option<Vec<String>>>>);

#[cfg(test)]
impl Default for FakeProbe {
    fn default() -> Self {
        Self(std::sync::Arc::new(std::sync::Mutex::new(Some(Vec::new()))))
    }
}

#[cfg(test)]
impl FakeProbe {
    /// every toolbox reports `features` from now (`None`: `--features` fails)
    pub fn set(&self, features: Option<&[&str]>) {
        let features = features.map(|named| named.iter().map(|f| (*f).to_owned()).collect());
        *self.0.lock().unwrap() = features;
    }
}

#[cfg(test)]
impl FeatureProbe for FakeProbe {
    fn features(&mut self, _program: &str) -> Result<Vec<String>, String> {
        self.0.lock().unwrap().clone().ok_or_else(|| "--features failed".to_owned())
    }
}

#[cfg(test)]
mod tests;
