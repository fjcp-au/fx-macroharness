//! The Mac's heat (design: the suite's design repo's
//! `docs/designs/2026-12-06-124139-thermal-pacing-design.md`, maha-1 and
//! maha-2).
//!
//! - **The level:** macOS's thermal pressure level, 0 (nominal) to 4
//!   (sleeping), read through the gauge every 5 seconds
//!   (`notify_get_state` on `com.apple.system.thermalpressurelevel`)
//! - **The hold:** while the level is heavy or above, the resume queue is
//!   held for `load` (`resuming.rs`, `resume_status`); a change either way
//!   pumps the queue
//! - **The heat log:** `$(user-state)/thermal/YYYY-MM-DD.jsonl`, one line a
//!   minute: `at` (local, with the offset), the minute's highest `level`,
//!   the whole Mac's `watts` (`ioreg`'s `PowerTelemetryData` →
//!   `SystemLoad`, cut off after 2 seconds, as it runs on the hub's thread)
//!   and the 1-minute `load`; a file older than 14 days is removed; a minute
//!   with no reading at all writes nothing; a reading outside 0.6 to 100 W is
//!   null
//! - **One writer:** every window's harness samples the level, but only the
//!   one holding the log folder's lock (`.writer.lock`, `flock`) reads the
//!   watts and writes; another takes over when it ends
//! - **Not here:** the build queue's cap; the `build-queue` script reads the
//!   level itself
//! - **Off in tests** (`Settings::thermal`), but where tested

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use microprotocol_util::clock::{days_from_civil, LocalTime};
use serde_json::json;

use super::Hub;

/// the level from which the resume queue holds: heavy
pub const HEAVY: u8 = 2;

/// how often the level is read (in tests, often: a cooling is seen well
/// within a test's wait)
pub(super) const SAMPLE_EVERY: Duration = if cfg!(test) {
    Duration::from_millis(100)
} else {
    Duration::from_secs(5)
};

/// how often a line is written (and the watts read)
const LOG_EVERY: Duration = if cfg!(test) {
    Duration::from_millis(300)
} else {
    Duration::from_secs(60)
};

/// the heat log's folder, in the state directory
pub const THERMAL_DIR: &str = "thermal";

/// how many days of the heat log are kept
const KEEP_DAYS: i64 = 14;

/// the lock the writing harness holds, in the heat log's folder
const WRITER_LOCK: &str = ".writer.lock";

/// the longest `ioreg` may run: it runs on the hub's one thread
const IOREG_TIMEOUT: Duration = Duration::from_secs(2);

/// the least `SystemLoad` a Mac gives, in tenths of a watt (0.6 W): a reading
/// below it is not real (055007)
const FLOOR_TENTHS: f64 = 6.0;

/// the most `SystemLoad` a Mac gives, in tenths of a watt (100 W): a reading
/// above it is not real (055007)
const CEILING_TENTHS: f64 = 1000.0;

/// a level's name, as macOS gives it
pub fn level_name(level: u8) -> &'static str {
    match level {
        0 => "nominal",
        1 => "moderate",
        2 => "heavy",
        3 => "trapping",
        4 => "sleeping",
        _ => "unknown",
    }
}

/// the hub's heat state
#[derive(Debug, Default)]
pub(super) struct Thermal {
    /// the next read of the level
    next_at: Option<Instant>,
    /// the latest level read
    level: Option<u8>,
    /// the highest level since the last line
    highest: Option<u8>,
    /// the next line
    log_at: Option<Instant>,
    /// the day (days since the epoch) last pruned
    pruned: Option<i64>,
    /// the last write failed: warned once until one succeeds
    failing: bool,
    /// the writer's lock, held while this harness writes the log
    writer: Option<std::fs::File>,
}

impl Thermal {
    /// the next read
    pub(super) fn deadline(&self) -> Option<Instant> {
        self.next_at
    }

    /// the level, when it is heavy or above
    pub(super) fn hot(&self) -> Option<u8> {
        self.level.filter(|level| *level >= HEAVY)
    }

    /// a read of the level: whether the hold changed (heavy or above, or not)
    fn sampled(&mut self, level: Option<u8>) -> bool {
        let was = self.hot().is_some();
        self.level = level;
        if let Some(level) = level {
            self.highest = Some(self.highest.map_or(level, |highest| highest.max(level)));
        }
        was != self.hot().is_some()
    }

    /// whether a line is due at `now`; with it, the minute's highest level
    /// (and the minute starts again)
    fn minute_due(&mut self, now: Instant) -> Option<Option<u8>> {
        let at = *self.log_at.get_or_insert(now + LOG_EVERY);
        if now < at {
            return None;
        }
        self.log_at = Some(now + LOG_EVERY);
        Some(self.highest.take())
    }
}

/// macOS's thermal pressure level, 0 to 4; none when it can't be read
pub fn system_level() -> Option<u8> {
    notify::level().filter(|level| *level <= 4)
}

#[cfg(target_os = "macos")]
mod notify {
    use std::ffi::{c_char, c_int, CStr};
    use std::sync::OnceLock;

    extern "C" {
        fn notify_register_check(name: *const c_char, out_token: *mut c_int) -> u32;
        fn notify_get_state(token: c_int, state64: *mut u64) -> u32;
    }

    const NAME: &CStr = c"com.apple.system.thermalpressurelevel";

    /// the registration, once per process (none: it failed)
    static TOKEN: OnceLock<Option<c_int>> = OnceLock::new();

    pub fn level() -> Option<u8> {
        let token = (*TOKEN.get_or_init(|| {
            let mut token: c_int = 0;
            // SAFETY: a NUL-terminated name and a pointer to our own int
            let status = unsafe { notify_register_check(NAME.as_ptr(), &mut token) };
            (status == 0).then_some(token)
        }))?;
        let mut state: u64 = 0;
        // SAFETY: a token notify gave us and a pointer to our own u64
        let status = unsafe { notify_get_state(token, &mut state) };
        if status != 0 {
            return None;
        }
        u8::try_from(state).ok()
    }
}

#[cfg(not(target_os = "macos"))]
mod notify {
    pub fn level() -> Option<u8> {
        None
    }
}

/// the whole Mac's power draw, in watts, from `ioreg`; none when it can't be
/// read (a Mac with no battery, say), or `ioreg` runs over `IOREG_TIMEOUT`
/// (killed: the hub's thread is never held longer)
pub fn system_watts() -> Option<f64> {
    let mut ioreg = Command::new("ioreg");
    ioreg.args(["-rw0", "-c", "AppleSmartBattery"]);
    let text = bounded_output(ioreg, IOREG_TIMEOUT)?;
    system_load(&String::from_utf8_lossy(&text))
}

/// what `command` writes to stdout, when it ends well within `limit`; none
/// when it can't start, fails, or runs over (killed and reaped, so the
/// caller's thread is never held longer than `limit`)
pub(super) fn bounded_output(mut command: Command, limit: Duration) -> Option<Vec<u8>> {
    let deadline = Instant::now() + limit;
    let program = command.get_program().to_string_lossy().into_owned();
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    // read on a thread of its own, so a full pipe never stalls the wait
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut text = Vec::new();
        let _ = std::io::Read::read_to_end(&mut stdout, &mut text);
        let _ = tx.send(text);
    });
    let text = rx.recv_timeout(limit).ok();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if text.is_some() && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Ok(None) => {
                tracing::warn!("thermal: {program} ran over {limit:?}: killed, no reading this time");
                break None;
            }
            Err(error) => {
                tracing::warn!("thermal: waiting for {program} failed: {error}");
                break None;
            }
        }
    };
    if status.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    if !status?.success() {
        return None;
    }
    text
}

/// `PowerTelemetryData`'s `SystemLoad` (milliwatts) in `ioreg`'s output, as
/// watts to one decimal; a reading below 0.6 W or above 100 W, after
/// rounding, is none (a Mac gives neither), and is logged (055007)
fn system_load(text: &str) -> Option<f64> {
    let telemetry = &text[text.find("\"PowerTelemetryData\"")?..];
    let telemetry = &telemetry[..telemetry.find('}')?];
    let key = "\"SystemLoad\"=";
    let rest = &telemetry[telemetry.find(key)? + key.len()..];
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    let milliwatts: f64 = digits.parse().ok()?;
    let tenths = (milliwatts / 100.0).round();
    if (FLOOR_TENTHS..=CEILING_TENTHS).contains(&tenths) {
        Some(tenths / 10.0)
    } else {
        tracing::info!("thermal: SystemLoad {digits} mW is outside 0.6 to 100 W: no watts this minute");
        None
    }
}

/// the 1-minute load average
fn load_average() -> Option<f64> {
    let mut loads = [0f64; 3];
    // SAFETY: room for the three values asked for
    let got = unsafe { libc::getloadavg(loads.as_mut_ptr(), 3) };
    (got >= 1).then(|| (loads[0] * 100.0).round() / 100.0)
}

/// one line of the heat log
fn line(at: &LocalTime, level: Option<u8>, watts: Option<f64>, load: Option<f64>) -> String {
    json!({
        "at": at.ymd_hms_offset(),
        "level": level,
        "watts": watts,
        "load": load,
    })
    .to_string()
}

/// a day file's name
fn file_name(at: &LocalTime) -> String {
    format!("{:04}-{:02}-{:02}.jsonl", at.year, at.month, at.day)
}

/// the days since the epoch of a day file's name
fn file_day(name: &str) -> Option<i64> {
    let date = name.strip_suffix(".jsonl")?;
    let mut parts = date.split('-');
    let year = parts.next()?.parse().ok()?;
    let month = parts.next()?.parse().ok()?;
    let day = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(days_from_civil(year, month, day))
}

/// the writer's lock on `dir`, when no other harness holds it
fn writer_lock(dir: &Path) -> Option<std::fs::File> {
    use std::os::fd::AsRawFd;
    std::fs::create_dir_all(dir).ok()?;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(WRITER_LOCK))
        .ok()?;
    // SAFETY: an open file's descriptor
    let locked = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0;
    locked.then_some(file)
}

/// append `text` to `at`'s day file in `dir`
fn append(dir: &Path, at: &LocalTime, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    std::fs::create_dir_all(dir)?;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(file_name(at)))?;
    writeln!(file, "{text}")
}

/// remove the day files `KEEP_DAYS` or more before `today`; anything else in
/// `dir` is left alone
fn prune(dir: &Path, today: i64) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(day) = name.to_str().and_then(file_day) else {
            continue;
        };
        if today - day >= KEEP_DAYS {
            if let Err(e) = std::fs::remove_file(entry.path()) {
                tracing::warn!("thermal: could not remove {}: {e}", entry.path().display());
            }
        }
    }
}

impl Hub {
    /// the heat's tick: the level every 5 seconds (a change of the hold
    /// pumps the resume queue), and the minute's line
    pub(super) fn thermal_tick(&mut self, now: Instant) {
        if !self.settings.thermal || self.thermal.next_at.is_some_and(|at| now < at) {
            return;
        }
        self.thermal.next_at = Some(now + SAMPLE_EVERY);
        let level = self.gauge.thermal_level();
        if self.thermal.sampled(level) {
            match self.thermal.hot() {
                Some(level) => tracing::info!(
                    "thermal: pressure {}: the resume queue holds",
                    level_name(level)
                ),
                None => tracing::info!("thermal: pressure below heavy: the resume queue goes on"),
            }
            self.resuming.dirty = true;
        }
        let Some(highest) = self.thermal.minute_due(now) else {
            return;
        };
        let dir = self.settings.state_dir.join(THERMAL_DIR);
        if self.thermal.writer.is_none() {
            self.thermal.writer = writer_lock(&dir);
            if self.thermal.writer.is_none() {
                // another window's harness writes it, and reads the watts
                return;
            }
            tracing::info!("thermal: this harness writes the heat log in {}", dir.display());
        }
        let watts = self.gauge.watts();
        if highest.is_none() && watts.is_none() {
            return;
        }
        let at = LocalTime::now();
        match append(&dir, &at, &line(&at, highest, watts, load_average())) {
            Ok(()) => self.thermal.failing = false,
            Err(e) => {
                if !self.thermal.failing {
                    tracing::warn!("thermal: could not write the heat log in {}: {e}", dir.display());
                }
                self.thermal.failing = true;
            }
        }
        let today = days_from_civil(at.year, at.month, at.day);
        if self.thermal.pruned != Some(today) {
            self.thermal.pruned = Some(today);
            prune(&dir, today);
        }
    }
}

#[cfg(test)]
mod tests;
