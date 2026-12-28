//! The harness's notes to its agents (the suite's design repo's
//! `docs/2026-11-29-startup-shutdown-notes-design.md`, maha-1 and maha-2):
//! each a `harness-event` line, sent only to a MICA whose `hello` names
//! `harness-event` (an older one can't read it).
//!
//! - **The run file:** `.macrospace/harness-run.local.json`, beside
//!   `harness.local.json` and git-ignored as it is; its own file, since
//!   `Remembered` denies unknown fields; this one reads past them, so a newer
//!   maha's file still reads
//!   - `started`: when this run began
//!   - `live`: the agents with a session now (microspace and stamp),
//!     rewritten as each starts or ends (`run_sync`, after every message)
//!   - `quit_at`: written by `shut_down`, after the quit notes and before the
//!     sessions end; from then on `live` is frozen, so the sessions the quit
//!     ends stay in it
//!   - an older maha's `asleep` on a `live` entry and `restoring` (123420)
//!     are read past and never written: who comes back is the resume
//!     queue's alone, and an idle agent open at the quit stays inactive
//!     unless it is kept awake (034624)
//! - **At start** (before the resume queue is built), the last run's file:
//!   none, no note (the last run was an older maha); `quit_at` set, a quit;
//!   none, a crash. Then this run's file, with `live` empty until the first
//!   `run_sync`
//! - **The start-up note:** to the last run's `live` agents only, once each,
//!   as soon as a session of the agent has said `hello` naming
//!   `harness-event` and its conversation is known; an agent never started
//!   again in this run never gets it
//! - **The quit note:** in `shut_down`, to each agent at work
//! - **The account note:** on each switch of the active Claude account
//!   (`accounts.rs`); the first read of a run is no switch, and sends nothing
//! - **The lift note** (101150): the human lifted a stop an agent set; the
//!   stopper is told at once when a session of it hears notes, else the note
//!   is owed, kept in the run file's `notes` so a relaunch carries it, and
//!   goes as the start-up note does; one owed more than `NOTE_DAYS` is
//!   dropped (the audit still has the lift)

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use macroharness_wire::walked;
use microprotocol::ui_events::{Request, HELLO_FEATURE_HARNESS_EVENT};
use microprotocol_util::clock::LocalTime;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{agent, resuming, Hub};

/// the days an owed lift note is kept
pub(super) const NOTE_DAYS: i64 = 7;

/// the note to an agent at work as FXMacroscope quits
pub(super) const QUIT_NOTE: &str =
    "FXMacroscope is quitting now: this turn will be cut within seconds and resumed after the relaunch";

/// a run of the harness, as its file keeps it
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunFile {
    /// when the run began (aware local time)
    pub started: String,
    /// the agents with a session, as each starts or ends; frozen at the quit
    #[serde(default)]
    pub live: Vec<RunAgent>,
    /// when the run's quit began: none while it runs, or after a crash
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quit_at: Option<String>,
    /// the notes owed to agents not yet able to hear them, carried from run
    /// to run
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<RunNote>,
}

/// a note owed to an agent, from the run file's `notes`
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunNote {
    /// the agent's microspace, as the hub locates it
    pub microspace: String,
    /// its conversation's start stamp
    pub stamp: String,
    /// the note
    pub text: String,
    /// when it was first owed (aware local time)
    pub at: String,
}

/// an agent of the run file's `live`
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct RunAgent {
    /// its microspace, as the hub locates it
    pub microspace: String,
    /// its conversation's start stamp
    pub stamp: String,
}

impl RunFile {
    /// the run file of the macrospace at `root`
    pub fn file(root: &Path) -> PathBuf {
        root.join(".macrospace").join("harness-run.local.json")
    }

    /// the last run's file: none when there is none, or it won't read
    pub fn read(root: &Path) -> Option<Self> {
        let file = Self::file(root);
        let text = walked::read_to_string(&file).ok()?;
        match serde_json::from_str(&text) {
            Ok(run) => Some(run),
            Err(err) => {
                tracing::warn!(
                    "{}: not a run file ({err}): no start-up note",
                    file.display()
                );
                None
            }
        }
    }

    /// keep it, replacing the file whole; a macrospace with no `.macrospace/`
    /// is left without one
    pub fn save(&self, root: &Path) -> std::io::Result<()> {
        let file = Self::file(root);
        if !file.parent().is_some_and(walked::is_dir) {
            return Ok(());
        }
        let text = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        walked::write_whole(&file, (text + "\n").as_bytes(), 0o600)
    }
}

/// the hub's notes: this run's file, and the start-up note still owed
#[derive(Debug, Default)]
pub(super) struct RunNotes {
    /// this run's file as last written: none before the start, and in an
    /// anonymous session
    file: Option<RunFile>,
    /// the start-up note, when the last run left a file
    note: Option<String>,
    /// the last run's live agents not yet given it
    owed: BTreeSet<(String, String)>,
    /// the agent sessions whose MICA's `hello` names `harness-event`
    hears: BTreeSet<String>,
}

/// `HH:MM+HH:MM` of an aware local time as the files keep it
/// (`YYYY-MM-DD HH:MM:SS+HH:MM`); anything else as it is
fn hour_minute(at: &str) -> String {
    match (at.get(11..16), at.get(19..)) {
        (Some(time), Some(offset)) if at.len() == 25 => format!("{time}{offset}"),
        _ => at.to_owned(),
    }
}

/// the start-up note after the run `last`, starting `now`
pub(super) fn startup_note(last: &RunFile, now: &str) -> String {
    let now = hour_minute(now);
    match &last.quit_at {
        Some(quit) => format!("FXMacroscope started at {now}, after a quit at {}", hour_minute(quit)),
        None => format!("FXMacroscope started at {now}, after an unexpected stop"),
    }
}

/// the account note: switched to `shown` (the name as the human sees it) at `now`
pub(super) fn account_note(shown: &str, now: &str) -> String {
    format!("Claude account switched to {shown} at {}", hour_minute(now))
}

/// the lift note: the human `did` (`started`, `restarted`, `woke`, `carried
/// on`) `agent` at `now`, lifting the stop the stopper set at `at`
pub(super) fn lift_note(did: &str, agent: &str, now: &str, at: &str) -> String {
    format!(
        "The human {did} {agent} at {}, lifting your stop of {}",
        hour_minute(now),
        hour_minute(at)
    )
}

/// whether a note first owed `at` is still kept `now`: within `NOTE_DAYS`;
/// one whose time won't read is kept
fn note_fresh(at: &str, now: &str) -> bool {
    match (resuming::epoch_of(at), resuming::epoch_of(now)) {
        (Some(at), Some(now)) => now - at <= NOTE_DAYS * 86_400,
        _ => true,
    }
}

impl Hub {
    /// the last run's file read, its note kept for its live agents, and this
    /// run's file written (before the resume queue is built)
    pub(super) fn run_begin(&mut self) {
        if self.settings.anonymous {
            return;
        }
        let root = self.settings.root.clone();
        let now = LocalTime::now().ymd_hms_offset();
        let mut notes = Vec::new();
        if let Some(last) = RunFile::read(&root) {
            self.run.note = Some(startup_note(&last, &now));
            self.run.owed = last
                .live
                .into_iter()
                .map(|agent| (agent.microspace, agent.stamp))
                .collect();
            for note in last.notes {
                if note_fresh(&note.at, &now) {
                    notes.push(note);
                } else {
                    tracing::info!(
                        "a note owed to {}'s agent {} since {} is dropped: {:?}",
                        note.microspace,
                        note.stamp,
                        note.at,
                        note.text
                    );
                }
            }
        }
        let file = RunFile {
            started: now,
            notes,
            ..RunFile::default()
        };
        self.run_save(file);
    }

    /// `text` for the agent on `key` (microspace, stamp): told now if a
    /// session of it hears notes, else owed, and kept in the run file
    pub(super) fn run_note_to(&mut self, key: (String, String), text: String) {
        let hearing = self.run.hears.iter().find(|session| {
            self.sessions.get(*session).is_some_and(|live| {
                live.location == key.0 && resuming::stamp_of(live).as_deref() == Some(key.1.as_str())
            })
        });
        if let Some(session) = hearing.cloned() {
            self.tell_agent(&session, &Request::HarnessEvent { text });
            return;
        }
        self.run_note_owed(key, text);
    }

    /// `text` owed to the agent on `key`, never told to a session now: it
    /// goes to the first session of the agent that hears notes and is not
    /// coming down (a restart's note is for the new session)
    pub(super) fn run_note_owed(&mut self, key: (String, String), text: String) {
        // an anonymous harness keeps no run file, so owes nothing
        let Some(file) = self.run.file.clone() else {
            return;
        };
        let (microspace, stamp) = key;
        let mut notes = file.notes.clone();
        notes.push(RunNote {
            microspace,
            stamp,
            text,
            at: LocalTime::now().ymd_hms_offset(),
        });
        self.run_save(RunFile { notes, ..file });
    }

    fn run_save(&mut self, file: RunFile) {
        if let Err(err) = file.save(&self.settings.root) {
            tracing::warn!("can't write the run file: {}", err.kind());
        }
        self.run.file = Some(file);
    }

    /// after every message: `live` follows the agent sessions (until the
    /// quit), and an owed start-up note goes to a session that can hear it
    pub(super) fn run_sync(&mut self) {
        let Some(file) = self.run.file.as_ref() else {
            return;
        };
        if file.quit_at.is_none() {
            let live: BTreeSet<RunAgent> = self
                .sessions
                .values()
                .filter(|live| live.kind == agent::KIND && live.viewing.is_none())
                .filter(|live| live.down.is_none())
                .filter_map(|live| {
                    Some(RunAgent {
                        microspace: live.location.clone(),
                        stamp: resuming::stamp_of(live)?,
                    })
                })
                .collect();
            let live: Vec<RunAgent> = live.into_iter().collect();
            if live != file.live {
                let file = RunFile {
                    live,
                    ..file.clone()
                };
                self.run_save(file);
            }
        }
        self.run_notes_owed();
        let Some(note) = self.run.note.clone() else {
            return;
        };
        if self.run.owed.is_empty() {
            return;
        }
        let ready: Vec<(String, (String, String))> = self
            .run
            .hears
            .iter()
            .filter_map(|session| {
                let live = self.sessions.get(session)?;
                let key = (live.location.clone(), resuming::stamp_of(live)?);
                self.run.owed.contains(&key).then(|| (session.clone(), key))
            })
            .collect();
        for (session, key) in ready {
            self.run.owed.remove(&key);
            self.tell_agent(&session, &Request::HarnessEvent { text: note.clone() });
        }
    }

    /// the owed notes whose agent now has a session that hears them: told,
    /// in the order owed, and the run file rewritten without them
    fn run_notes_owed(&mut self) {
        let Some(file) = self.run.file.clone() else {
            return;
        };
        if file.notes.is_empty() {
            return;
        }
        let hearing = |note: &RunNote| {
            self.run.hears.iter().find(|session| {
                self.sessions.get(*session).is_some_and(|live| {
                    live.down.is_none()
                        && live.location == note.microspace
                        && resuming::stamp_of(live).as_deref() == Some(note.stamp.as_str())
                })
            })
        };
        let mut told = Vec::new();
        let mut kept = Vec::new();
        for note in &file.notes {
            match hearing(note) {
                Some(session) => told.push((session.clone(), note.text.clone())),
                None => kept.push(note.clone()),
            }
        }
        if told.is_empty() {
            return;
        }
        self.run_save(RunFile {
            notes: kept,
            ..file
        });
        for (session, text) in told {
            self.tell_agent(&session, &Request::HarnessEvent { text });
        }
    }

    /// an agent's output line: a `hello` says whether its MICA hears notes
    pub(super) fn run_hello(&mut self, session: &str, payload: &Value) {
        if payload.get("type").and_then(Value::as_str) != Some("hello") {
            return;
        }
        let hears = payload
            .get("features")
            .and_then(Value::as_array)
            .is_some_and(|features| features.iter().any(|named| named == HELLO_FEATURE_HARNESS_EVENT));
        if hears {
            self.run.hears.insert(session.into());
        } else {
            self.run.hears.remove(session);
        }
    }

    /// a session is gone: it hears no more notes
    pub(super) fn run_session_gone(&mut self, session: &str) {
        self.run.hears.remove(session);
    }

    /// `text` to every agent session that hears notes and `wanted` picks
    fn run_tell(&mut self, text: &str, wanted: impl Fn(&super::Session) -> bool) {
        let to: Vec<String> = self
            .run
            .hears
            .iter()
            .filter(|session| self.sessions.get(*session).is_some_and(&wanted))
            .cloned()
            .collect();
        for session in to {
            self.tell_agent(&session, &Request::HarnessEvent { text: text.to_owned() });
        }
    }

    /// the quit: `live` brought up to date, the quit note to each agent at
    /// work, then `quit_at`, which freezes `live` (before the sessions end)
    pub(super) fn run_quit(&mut self) {
        self.run_sync();
        self.run_tell(QUIT_NOTE, |live| live.down.is_none() && Self::at_work(live));
        if let Some(file) = self.run.file.clone() {
            let file = RunFile {
                quit_at: Some(LocalTime::now().ymd_hms_offset()),
                ..file
            };
            self.run_save(file);
        }
    }

    /// the active Claude account switched to `shown`: every live agent told
    pub(super) fn run_account_switched(&mut self, shown: &str) {
        let text = account_note(shown, &LocalTime::now().ymd_hms_offset());
        self.run_tell(&text, |live| live.down.is_none());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_notes_give_the_hour_and_minute_with_the_offset() {
        let quit = RunFile {
            quit_at: Some("2026-11-29 17:46:12+08:00".into()),
            ..RunFile::default()
        };
        assert_eq!(
            startup_note(&quit, "2026-11-29 17:47:20+08:00"),
            "FXMacroscope started at 17:47+08:00, after a quit at 17:46+08:00"
        );
        assert_eq!(
            startup_note(&RunFile::default(), "2026-11-29 17:47:20+08:00"),
            "FXMacroscope started at 17:47+08:00, after an unexpected stop"
        );
        assert_eq!(
            account_note("anthropic2", "2026-11-29 20:41:05+08:00"),
            "Claude account switched to anthropic2 at 20:41+08:00"
        );
    }

    #[test]
    fn the_lift_note_names_what_human_did_and_both_times() {
        assert_eq!(
            lift_note(
                "started",
                "milo/engineer",
                "2026-12-04 18:20:05+08:00",
                "2026-12-04 08:11:40+08:00"
            ),
            "The human started milo/engineer at 18:20+08:00, lifting your stop of 08:11+08:00"
        );
    }

    #[test]
    fn an_owed_note_is_kept_for_seven_days() {
        let now = "2026-12-11 09:00:00+08:00";
        assert!(note_fresh("2026-12-04 09:00:00+08:00", now));
        assert!(!note_fresh("2026-12-04 08:59:59+08:00", now));
        assert!(note_fresh("not a time", now), "kept when its time won't read");
    }

    #[test]
    fn a_run_file_reads_past_fields_it_does_not_know() {
        let text = r#"{"started":"2026-11-29 17:47:20+08:00","live":[],"later":1}"#;
        let run: RunFile = serde_json::from_str(text).unwrap();
        assert_eq!(run.started, "2026-11-29 17:47:20+08:00");
        // an older maha's `asleep` and `restoring` (123420)
        let text = r#"{"started":"s","live":[{"microspace":"ms","stamp":"t","asleep":true}],"restoring":true}"#;
        let run: RunFile = serde_json::from_str(text).unwrap();
        assert_eq!(run.live[0].stamp, "t");
    }
}
