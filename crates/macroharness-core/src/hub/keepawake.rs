//! Keeping the Mac awake while agents work (design: the suite's design repo's
//! `docs/designs/2026-12-15-180000-keep-mac-awake-for-reminders-design.md`,
//! 115019).
//!
//! - **One assertion per harness:** macOS's "prevent user-idle system sleep"
//!   (`IOPMAssertionCreateWithName`), held while the load below is on; the
//!   display may still sleep. The assertion is the gauge's (`Gauge::awake`),
//!   so a test counts it
//! - **Holds** while any agent session with a live instance is
//!   - `working`, `waiting` or `approval`, or has lines queued, or
//!   - set to Stay Awake, or
//!   - has a reminder due within 10 minutes, or overdue
//! - **Does not hold** for `idle`, `limited` or `paused`, an inactive agent's
//!   reminder, a terminal's long command or an agent's `resume` shell
//! - **Releases** after 5 minutes in a row with nothing to hold, at once when
//!   the config key `keep-awake` is `off`, and while the battery is below 20%
//!   and not charging (held again above 25%, or on charge)
//! - **Looked at** at every pass of the hub's tick, and at least once a minute
//!   (a reminder's ten minutes come near with no session changing)
//! - **Heat:** held at a thermal pressure of heavy or worse, said once; the
//!   assertion is not released for it
//! - **The battery** is read with `pmset -g batt` (cut off after 2 seconds),
//!   once a minute, and only while the load holds or the assertion is held;
//!   an idle harness never runs it (a reading up to a minute old is used when
//!   work starts)
//! - **The log:** `keep-awake: held (working N, waiting N, queued N, stay
//!   awake N, reminders due N, battery P%)`; `keep-awake: released (idle 5
//!   min | key off | battery P% below 20)`; a refused assertion warns once
//! - **The wake gap** (a suspend the Mac slept through) is `suspended`, used
//!   by `hub::schedules`

use std::time::{Duration, Instant};

use macroharness_sessions::agent;
use serde_json::Value;

use super::Hub;

/// how long nothing may hold before the assertion goes
const IDLE_RELEASE: Duration = if cfg!(test) {
    Duration::from_millis(400)
} else {
    Duration::from_secs(5 * 60)
};

/// how often the load and the battery are looked at when nothing else wakes
/// the hub
const EVERY: Duration = if cfg!(test) {
    Duration::from_millis(100)
} else {
    Duration::from_secs(60)
};

/// a reminder due within this many seconds holds (its agent has a session)
pub(super) const REMINDER_WINDOW: i64 = 10 * 60;

/// a battery below this percent, not charging, releases
const LOW: u8 = 20;

/// a battery back above this percent holds again
const BACK: u8 = 25;

/// a wall clock that moved on more than the awake clock by this many seconds
/// means the Mac slept
const SUSPEND_GAP: i64 = 30;

/// the longest `pmset` may run: it runs on the hub's one thread
const PMSET_TIMEOUT: Duration = Duration::from_secs(2);

/// what the battery says
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Battery {
    /// the charge, in percent
    pub percent: u8,
    /// on mains power (charging, or full on the charger)
    pub on_ac: bool,
}

/// what asks the Mac to stay awake, counted
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Load {
    pub working: usize,
    pub waiting: usize,
    pub queued: usize,
    pub stay: usize,
    pub reminders: usize,
}

impl Load {
    /// whether anything holds
    pub(super) fn any(&self) -> bool {
        self.working + self.waiting + self.queued + self.stay + self.reminders > 0
    }

    fn describe(&self, battery: Option<Battery>) -> String {
        let battery = battery.map_or(String::new(), |b| format!(", battery {}%", b.percent));
        format!(
            "working {}, waiting {}, queued {}, stay awake {}, reminders due {}{battery}",
            self.working, self.waiting, self.queued, self.stay, self.reminders
        )
    }
}

/// what the holder asks of the assertion
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Change {
    /// take the assertion, with this said
    Hold(String),
    /// let it go, for this reason
    Release(String),
}

/// the hub's keep-awake state
#[derive(Debug, Default)]
pub(super) struct KeepAwake {
    /// the assertion is held
    held: bool,
    /// nothing has held since
    idle_since: Option<Instant>,
    /// the battery is low (with its hysteresis)
    low: bool,
    /// the next look
    next_at: Option<Instant>,
    /// the latest battery read
    battery: Option<Battery>,
    /// when the battery is read again
    battery_at: Option<Instant>,
    /// a refused assertion was warned of, until one is taken
    refused: bool,
    /// the heat was said, until the pressure is below heavy
    hot_said: bool,
}

impl KeepAwake {
    /// the next look
    pub(super) fn deadline(&self, on: bool) -> Option<Instant> {
        if !on {
            return None;
        }
        let release = self
            .held
            .then_some(self.idle_since)
            .flatten()
            .map(|since| since + IDLE_RELEASE);
        [self.next_at, release].into_iter().flatten().min()
    }

    /// whether the assertion is held
    #[cfg(test)]
    pub(super) fn held(&self) -> bool {
        self.held
    }

    /// what to do now, given `on` (the config key), the load, the battery
    /// and the time; `Release`/`Hold` change the state, and a refused
    /// `Hold` is taken back by `refuse`
    pub(super) fn step(
        &mut self,
        on: bool,
        load: Load,
        battery: Option<Battery>,
        now: Instant,
    ) -> Option<Change> {
        self.battery = battery;
        if !on {
            self.idle_since = None;
            return self.let_go("key off".into());
        }
        match battery {
            Some(b) if !b.on_ac && b.percent < LOW => self.low = true,
            Some(b) if b.on_ac || b.percent > BACK => self.low = false,
            None => self.low = false,
            _ => {}
        }
        if self.low {
            self.idle_since = None;
            let percent = battery.map_or(0, |b| b.percent);
            return self.let_go(format!("battery {percent}% below {LOW}"));
        }
        if load.any() {
            self.idle_since = None;
            if self.held {
                return None;
            }
            self.held = true;
            return Some(Change::Hold(load.describe(battery)));
        }
        if self.held {
            let since = *self.idle_since.get_or_insert(now);
            if now.duration_since(since) >= IDLE_RELEASE {
                return self.let_go("idle 5 min".into());
            }
        }
        None
    }

    fn let_go(&mut self, why: String) -> Option<Change> {
        if !self.held {
            return None;
        }
        self.held = false;
        Some(Change::Release(why))
    }

    /// the assertion was refused: not held; whether this is the first
    /// refusal (to be warned of)
    pub(super) fn refuse(&mut self) -> bool {
        self.held = false;
        !std::mem::replace(&mut self.refused, true)
    }

    /// the assertion was taken
    pub(super) fn taken(&mut self) {
        self.refused = false;
    }
}

/// the seconds the Mac slept through, when it did: the wall clock moved on
/// by `wall` seconds between two passes while the awake clock (which stops
/// in sleep) moved `awake`; a gap of `SUSPEND_GAP` or less, and a clock set
/// back, are none
pub(super) fn suspended(wall: i64, awake: Duration) -> Option<u64> {
    let awake = i64::try_from(awake.as_secs()).unwrap_or(i64::MAX);
    let gap = wall.saturating_sub(awake);
    (gap > SUSPEND_GAP).then(|| gap.unsigned_abs())
}

/// the line said when the Mac slept: `gap` seconds slept through, the wall
/// clock moved `wall`, the harness awake `awake`, and the reminders now due
pub(super) fn wake_line(gap: u64, wall: i64, awake: u64, due: &[String]) -> String {
    let what = match due.len() {
        0 => "no reminders due".to_owned(),
        1 => format!("1 reminder due: {}; it fires once now", due[0]),
        n => format!("{n} reminders due: {}; each fires once now", due.join(", ")),
    };
    format!(
        "host was suspended for about {gap} s (wall clock moved {wall} s, awake {awake} s); {what}"
    )
}

/// what a summary's `state` adds to the load, as (working, waiting): `working`,
/// `waiting` and `approval` hold; `idle`, `limited`, `paused` and the rest do not
pub(super) fn state_load(state: Option<&str>) -> (usize, usize) {
    match state {
        Some("working") => (1, 0),
        Some("waiting" | "approval") => (0, 1),
        _ => (0, 0),
    }
}

/// the battery, from the text of `pmset -g batt`: none when it has no
/// percentage (a Mac with no battery)
pub fn battery_from(text: &str) -> Option<Battery> {
    let (before, _) = text.split_once('%')?;
    let percent = before.rsplit(|c: char| !c.is_ascii_digit()).next()?;
    let percent = percent.parse::<u8>().ok().filter(|p| *p <= 100)?;
    let on_ac = text.lines().next().is_some_and(|line| line.contains("AC Power"));
    Some(Battery { percent, on_ac })
}

/// the battery now, through `pmset`
pub fn system_battery() -> Option<Battery> {
    let mut pmset = std::process::Command::new("pmset");
    pmset.args(["-g", "batt"]);
    let text = super::thermal::bounded_output(pmset, PMSET_TIMEOUT)?;
    battery_from(&String::from_utf8_lossy(&text))
}

/// the one assertion of this process: take it (`hold`) or let it go
#[cfg(target_os = "macos")]
pub fn system_awake(hold: bool) -> Result<(), String> {
    use std::ffi::{c_char, c_void};
    use std::sync::atomic::{AtomicU32, Ordering};

    type CfString = *const c_void;

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFStringCreateWithCString(
            alloc: *const c_void,
            text: *const c_char,
            encoding: u32,
        ) -> CfString;
        fn CFRelease(item: CfString);
    }
    #[link(name = "IOKit", kind = "framework")]
    extern "C" {
        fn IOPMAssertionCreateWithName(
            kind: CfString,
            level: u32,
            name: CfString,
            id: *mut u32,
        ) -> i32;
        fn IOPMAssertionRelease(id: u32) -> i32;
    }

    const UTF8: u32 = 0x0800_0100;
    const LEVEL_ON: u32 = 255;
    /// the assertion's id; 0 is none
    static ASSERTION: AtomicU32 = AtomicU32::new(0);

    if !hold {
        let id = ASSERTION.swap(0, Ordering::SeqCst);
        if id != 0 {
            // SAFETY: an id IOPMAssertionCreateWithName gave this process
            unsafe { IOPMAssertionRelease(id) };
        }
        return Ok(());
    }
    if ASSERTION.load(Ordering::SeqCst) != 0 {
        return Ok(());
    }
    let kind = c"PreventUserIdleSystemSleep";
    let name = c"fx-macroharness: agents at work or reminders near";
    // SAFETY: NUL-terminated strings, and our own id; the strings are
    // released once the assertion has copied what it needs
    let (status, id) = unsafe {
        let kind = CFStringCreateWithCString(std::ptr::null(), kind.as_ptr(), UTF8);
        let name = CFStringCreateWithCString(std::ptr::null(), name.as_ptr(), UTF8);
        let mut id = 0u32;
        let status = IOPMAssertionCreateWithName(kind, LEVEL_ON, name, &mut id);
        CFRelease(kind);
        CFRelease(name);
        (status, id)
    };
    if status != 0 {
        return Err(format!("IOPMAssertionCreateWithName returned {status}"));
    }
    ASSERTION.store(id, Ordering::SeqCst);
    Ok(())
}

#[cfg(not(target_os = "macos"))]
pub fn system_awake(_hold: bool) -> Result<(), String> {
    Ok(())
}

impl Hub {
    /// what asks the Mac to stay awake now
    fn keepawake_load(&self) -> Load {
        let mut load = Load::default();
        for live in self.sessions.values() {
            if live.kind != agent::KIND || live.down.is_some() {
                continue;
            }
            let summary = live.runtime.summary().unwrap_or_default();
            let (working, waiting) = state_load(summary.get("state").and_then(Value::as_str));
            load.working += working;
            load.waiting += waiting;
            if !live.queue.is_empty() {
                load.queued += 1;
            }
            if live.kept_awake() {
                load.stay += 1;
            }
        }
        load.reminders = self.reminders_near(self.pacing_now() + REMINDER_WINDOW);
        load
    }

    /// the keep-awake look: at every pass of the tick
    pub(super) fn keepawake_tick(&mut self, now: Instant) {
        let on = self.settings.keep_awake;
        if !on && !self.keepawake.held {
            self.keepawake.next_at = None;
            return;
        }
        self.keepawake.next_at = Some(now + EVERY);
        let load = if on {
            self.keepawake_load()
        } else {
            Load::default()
        };
        // only when it matters: an idle harness never runs pmset
        if (load.any() || self.keepawake.held)
            && self.keepawake.battery_at.is_none_or(|at| now >= at)
        {
            self.keepawake.battery_at = Some(now + EVERY);
            self.keepawake.battery = self.gauge.battery();
        }
        let battery = self.keepawake.battery;
        match self.keepawake.step(on, load, battery, now) {
            Some(Change::Hold(said)) => match self.gauge.awake(true) {
                Ok(()) => {
                    self.keepawake.taken();
                    tracing::info!("keep-awake: held ({said})");
                }
                Err(why) => {
                    if self.keepawake.refuse() {
                        tracing::warn!("keep-awake: the Mac refused the assertion: {why}");
                    }
                }
            },
            Some(Change::Release(why)) => {
                let _ = self.gauge.awake(false);
                tracing::info!("keep-awake: released ({why})");
            }
            None => {}
        }
        // said once while hot, held or not
        let hot = self.thermal.hot();
        if self.keepawake.held && hot.is_some() && !self.keepawake.hot_said {
            self.keepawake.hot_said = true;
            tracing::info!(
                "keep-awake: held at thermal pressure {}; it is not released for the heat",
                super::thermal::level_name(hot.unwrap_or(0))
            );
        } else if hot.is_none() {
            self.keepawake.hot_said = false;
        }
    }

    /// when the keep-awake look is next due
    pub(super) fn keepawake_deadline(&self) -> Option<Instant> {
        self.keepawake
            .deadline(self.settings.keep_awake || self.keepawake.held)
    }
}

#[cfg(test)]
mod tests;
