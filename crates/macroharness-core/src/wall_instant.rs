//! a clock for audit durations that keeps counting while the Mac sleeps (191031)

use std::time::Duration;

#[cfg(target_os = "linux")]
const CLOCK: libc::clockid_t = libc::CLOCK_BOOTTIME;
#[cfg(not(target_os = "linux"))]
const CLOCK: libc::clockid_t = libc::CLOCK_MONOTONIC;

/// a point on a clock that keeps counting while the Mac sleeps, for a duration that is wall time;
/// `std::time::Instant` reads `CLOCK_UPTIME_RAW` on macOS, which stops in sleep (191031)
#[derive(Clone, Copy, Debug)]
pub struct WallInstant(Duration);

impl WallInstant {
    /// now; `Duration::ZERO` if the clock can't be read (never in practice)
    pub fn now() -> Self {
        let mut ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: `ts` is a valid, writable timespec
        let rc = unsafe { libc::clock_gettime(CLOCK, &mut ts) };
        if rc != 0 {
            return Self(Duration::ZERO);
        }
        let secs = u64::try_from(ts.tv_sec).unwrap_or(0);
        let nanos = u32::try_from(ts.tv_nsec).unwrap_or(0);
        Self(Duration::new(secs, nanos))
    }

    /// the time since `self`, never negative
    pub fn elapsed(&self) -> Duration {
        Self::now().0.saturating_sub(self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elapsed_grows_and_never_panics() {
        let start = WallInstant::now();
        std::thread::sleep(Duration::from_millis(20));
        assert!(start.elapsed() >= Duration::from_millis(20));
    }

    #[test]
    fn two_reads_never_go_back() {
        let first = WallInstant::now();
        let second = WallInstant::now();
        assert!(second.0 >= first.0);
    }
}
