//! The hub's tmp sweeps (`macroharness_spaces::sweep`): at the start and then on a timer,
//! over the microspaces the window serves, on a thread of its own; one
//! at a time (a sweep still running when the next is due is skipped); each
//! sweep's record is logged line by line, with the target `tmp-sweep`, each
//! line at its `sweep::level`: its start and mode, every path (at debug), a
//! warning per microspace counting the paths that can't go, a summary per
//! microspace, and its end; each sweep writes a `harness` `chore` entry (`tmp-sweep`) as it ends, through the hub
//! (`HubMsg::Chore`); and at the start, the workers' index a harness before
//! v7.15.0 kept (`$(user-state)/workers/`) is removed

use std::sync::atomic::Ordering;
use std::time::{Instant, SystemTime};

use super::{Hub, HubMsg};
use macroharness_spaces::sweep::{self, Mode};
use microprotocol::audit::CHORE_TMP_SWEEP;

/// a line of a sweep's record in the harness's log, target `tmp-sweep`, at its `sweep::level`
pub(super) fn record_line(line: &str) {
    match sweep::level(line) {
        sweep::Level::Warn => tracing::warn!(target: "tmp-sweep", "{line}"),
        sweep::Level::Info => tracing::info!(target: "tmp-sweep", "{line}"),
        sweep::Level::Debug => tracing::debug!(target: "tmp-sweep", "{line}"),
    }
}

impl Hub {
    /// sweep now, and set the next time; nothing when the mode is off
    pub(super) fn sweep_tmp(&mut self, now: Instant) {
        self.sweeping.at = None;
        if self.settings.tmp_sweep == Mode::Off {
            return;
        }
        if !self.settings.tmp_sweep_every.is_zero() {
            self.sweeping.at = Some(now + self.settings.tmp_sweep_every);
        }
        if self.sweeping.busy.swap(true, Ordering::SeqCst) {
            return;
        }
        let dirs: Vec<_> = self
            .microspaces()
            .into_iter()
            .filter_map(|item| self.locate(&item.location).ok())
            .map(|(_, dir)| dir)
            .collect();
        let (mode, max_age) = (self.settings.tmp_sweep, self.settings.tmp_max_age);
        let busy = self.sweeping.busy.clone();
        let log = self.sweeping.record.clone();
        let tx = std::sync::Mutex::new(self.tx.clone());
        let spawned = std::thread::Builder::new()
            .name("tmp-sweep".into())
            .spawn(move || {
                log(&format!("tmp sweep started, mode {}", mode.name()));
                let swept = sweep::run_recorded(&dirs, mode, max_age, SystemTime::now());
                for line in &swept.record {
                    log(line);
                }
                log("tmp sweep finished");
                let detail = match swept.lines.last() {
                    None => "nothing to sweep".to_owned(),
                    Some(last) => last.clone(),
                };
                let tx = tx.lock().unwrap_or_else(|e| e.into_inner());
                let _ = tx.send(HubMsg::Chore {
                    what: CHORE_TMP_SWEEP,
                    ok: true,
                    detail,
                });
                busy.store(false, Ordering::SeqCst);
            });
        if let Err(error) = spawned {
            self.sweeping.busy.store(false, Ordering::SeqCst);
            self.audit_chore(CHORE_TMP_SWEEP, false, &format!("can't start: {error}"));
        }
    }

    /// at the start: the workers' index (`$(user-state)/workers/`) is no
    /// longer kept, so it goes (gone already is fine; a failure is told)
    pub(super) fn remove_workers_index(&self) {
        let dir = self.settings.state_dir.join("workers");
        match std::fs::remove_dir_all(&dir) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                tracing::warn!("can't remove {}: {error}", dir.display());
            }
            _ => {}
        }
    }
}
