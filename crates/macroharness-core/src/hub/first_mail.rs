//! a `mail` entry's `first_from_other` (mitp 5.19.0 `docs/audit-log.md`):
//! written, `true`, only on the first message an agent gets from someone
//! other than its starter, once per (sender, recipient) pair, by
//! macromail's rule (fx-macromail `reports.py`'s `_report`, which wrote the
//! `agent-first-message` lines of `runs.jsonl` until now):
//! - a copy (`copy-of:` in the delivered file's front matter), or a message
//!   naming no sender or no recipient conversation, marks nothing
//! - the recipient's starter is its `meta.json`'s `starter`; an agent with
//!   none (one the human started by hand) marks nothing, and nor does a message
//!   from the agent that started it; a starter of `human` is not the sender,
//!   so a message to an agent the human started from the phone marks the pair,
//!   as mama's did
//! - each side is named `CODE/` and the slug in its folder's name, else
//!   `CODE/STAMP`, as mama named them
//!
//! The pairs marked are kept in `$(user-state)/macroharness/first-mail.json`
//! (`{"pairs":[[sender, recipient], …]}`); with no file, the store starts
//! from the `agent-first-message` lines of `runs.jsonl`, so a pair mama
//! reported is not marked again; each mark reads the file again, merges its
//! pairs in and saves, holding an exclusive `flock` on `first-mail.lock`
//! beside it, so two harnesses keep each other's marks and never mark one
//! pair twice (a lock that can't be had is worked without)

use std::collections::BTreeSet;
use std::fs;
use std::io::Write as _;
use std::path::Path;

use serde_json::{json, Value};

use macroharness_sessions::old_reports;
use macroharness_spaces::agents;

use super::Hub;

/// the store's file under `$(user-state)`
pub(super) const FIRST_MAIL_FILE: &str = "macroharness/first-mail.json";

/// the pairs marked, loaded at the first message that needs them
#[derive(Debug, Default)]
pub(super) struct FirstMail {
    pairs: Option<BTreeSet<(String, String)>>,
}

impl FirstMail {
    /// mark the pair; whether it is new (and so the first message). A pair
    /// the file can't keep is still marked for the life of the harness
    pub(super) fn mark(&mut self, state_dir: &Path, sender: &str, recipient: &str) -> bool {
        let path = state_dir.join(FIRST_MAIL_FILE);
        let runs = old_reports::runs(state_dir);
        let _lock = lock(&path);
        let pairs = match self.pairs.as_mut() {
            Some(pairs) => {
                pairs.extend(read(&path).unwrap_or_default());
                pairs
            }
            None => self.pairs.insert(load(&path, &runs)),
        };
        if !pairs.insert((sender.to_owned(), recipient.to_owned())) {
            return false;
        }
        if let Err(err) = save(&path, pairs) {
            tracing::warn!(
                "can't keep the first mail at {}: {err}",
                path.display()
            );
        }
        true
    }
}

/// an exclusive `flock` on the lock file beside `path`, held until it is
/// dropped; none when the file can't be opened or locked
fn lock(path: &Path) -> Option<fs::File> {
    use std::os::fd::AsRawFd;
    let dir = path.parent()?;
    fs::create_dir_all(dir).ok()?;
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path.with_extension("lock"))
        .ok()?;
    loop {
        // SAFETY: flock on a descriptor this function owns
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } == 0 {
            return Some(file);
        }
        if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
            return None;
        }
    }
}

/// the file's pairs, or, with none, the `agent-first-message` lines of
/// `runs.jsonl` (saved, so the seed is read once). A file that doesn't read
/// as pairs is moved aside (to `first-mail.json.corrupt`) and seeded again,
/// never a failure of the harness
fn load(path: &Path, runs: &Path) -> BTreeSet<(String, String)> {
    if let Some(pairs) = read(path) {
        return pairs;
    }
    if path.exists() {
        let aside = path.with_extension("json.corrupt");
        tracing::warn!(
            "{} doesn't read as the first mail: kept as {} and seeded again",
            path.display(),
            aside.display()
        );
        if let Err(err) = fs::rename(path, &aside) {
            tracing::warn!("can't move it aside: {err}");
        }
    }
    let pairs = seeded(runs);
    if let Err(err) = save(path, &pairs) {
        tracing::warn!(
            "can't keep the first mail at {}: {err}",
            path.display()
        );
    }
    pairs
}

/// the file's pairs, if there is a file that reads as `{"pairs": [...]}`
fn read(path: &Path) -> Option<BTreeSet<(String, String)>> {
    let text = fs::read_to_string(path).ok()?;
    let value = serde_json::from_str::<Value>(&text).ok()?;
    let pairs =
        serde_json::from_value::<Vec<(String, String)>>(value.get("pairs")?.clone()).ok()?;
    Some(pairs.into_iter().collect())
}

/// the pairs `runs.jsonl` reported: its lines of `kind`
/// `agent-first-message`, read as plain JSON (no file, no pairs)
pub(super) fn seeded(runs: &Path) -> BTreeSet<(String, String)> {
    let Ok(bytes) = fs::read(runs) else {
        return BTreeSet::new();
    };
    String::from_utf8_lossy(&bytes)
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|record| record.get("kind").and_then(Value::as_str) == Some("agent-first-message"))
        .filter_map(|record| {
            let side = |key: &str| record.get(key).and_then(Value::as_str).map(str::to_owned);
            Some((side("sender")?, side("recipient")?))
        })
        .collect()
}

/// write the pairs whole: a temporary file beside it, then a rename
fn save(path: &Path, pairs: &BTreeSet<(String, String)>) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    // (the lock is held, so one temporary name will do)
    let temporary = path.with_extension("json.tmp");
    let mut file = fs::File::create(&temporary)?;
    let pairs: Vec<_> = pairs.iter().collect();
    file.write_all(json!({ "pairs": pairs }).to_string().as_bytes())?;
    file.write_all(b"\n")?;
    file.sync_all()?;
    fs::rename(&temporary, path)
}

/// whether a delivered message is a copy: a `copy-of:` field in its front
/// matter (the text between the opening `---` and the next)
pub(super) fn is_copy(text: &str) -> bool {
    let mut lines = text.lines();
    if lines.next().map(str::trim_end) != Some("---") {
        return false;
    }
    lines
        .take_while(|line| line.trim_end() != "---")
        .any(|line| {
            line.split_once(':')
                .is_some_and(|(key, value)| key.trim() == "copy-of" && !value.trim().is_empty())
        })
}

/// whether the delivered message at `path` is a copy, read with no link
/// followed (one that won't read is no copy)
fn is_delivered_copy(path: &str) -> bool {
    macroharness_wire::walked::read_to_string(Path::new(path)).is_ok_and(|text| is_copy(&text))
}

impl Hub {
    /// whether a mover's `delivered` is the first its recipient has had
    /// from its sender, someone other than its starter (macromail's rule,
    /// above); marks the pair when it is
    pub(super) fn first_from_other(&mut self, payload: &Value) -> bool {
        let text = |key: &str| {
            payload
                .get(key)
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
        };
        let (Some(from), Some(to), Some(from_stamp), Some(to_stamp)) = (
            text("from"),
            text("to"),
            text("from_conversation"),
            text("to_conversation"),
        ) else {
            return false;
        };
        if text("to_path").is_some_and(is_delivered_copy) {
            return false;
        }
        let Some(to_convos) = self.convos_of_code(to) else {
            return false;
        };
        let Some(starter) = agents::fields_in(&to_convos, to_stamp).starter else {
            return false;
        };
        if starter == format!("{from}/{from_stamp}") {
            return false;
        }
        let sender = match self.convos_of_code(from) {
            Some(convos) => agents::mail_name_in(&convos, from, from_stamp),
            None => format!("{from}/{from_stamp}"),
        };
        let recipient = agents::mail_name_in(&to_convos, to, to_stamp);
        let state_dir = self.settings.state_dir.clone();
        self.first_mail.mark(&state_dir, &sender, &recipient)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_are_named_in_the_front_matter() {
        assert!(is_copy("---\nfrom: a\ncopy-of: b/x\n---\nbody\n"));
        assert!(!is_copy("---\nfrom: a\n---\ncopy-of: b/x\n"));
        assert!(!is_copy("---\ncopy-of:\n---\n"));
        assert!(!is_copy("from: a\ncopy-of: b\n"));
    }

    #[test]
    fn a_delivered_copy_is_read_where_it_is_and_never_through_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let copy = dir.path().join("copy.md");
        fs::write(&copy, "---\nfrom: a\ncopy-of: b/x\n---\nbody\n").unwrap();
        assert!(is_delivered_copy(copy.to_str().unwrap()));
        let link = dir.path().join("link.md");
        std::os::unix::fs::symlink(&copy, &link).unwrap();
        assert!(!is_delivered_copy(link.to_str().unwrap()));
    }

    #[test]
    fn a_pair_is_marked_once_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = FirstMail::default();
        assert!(store.mark(dir.path(), "a/one", "b/two"));
        assert!(!store.mark(dir.path(), "a/one", "b/two"));
        assert!(store.mark(dir.path(), "b/two", "a/one"));
        let mut again = FirstMail::default();
        assert!(!again.mark(dir.path(), "a/one", "b/two"));
        // two harnesses at once: each keeps the other's marks
        assert!(again.mark(dir.path(), "c/three", "a/one"));
        assert!(!store.mark(dir.path(), "c/three", "a/one"));
        assert!(store.mark(dir.path(), "d/four", "a/one"));
        let mut third = FirstMail::default();
        assert!(!third.mark(dir.path(), "c/three", "a/one"));
        assert!(!third.mark(dir.path(), "d/four", "a/one"));
    }

    #[test]
    fn the_store_starts_from_runs_jsonl() {
        let dir = tempfile::tempdir().unwrap();
        let runs = old_reports::runs(dir.path());
        fs::create_dir_all(runs.parent().unwrap()).unwrap();
        fs::write(
            &runs,
            concat!(
                r#"{"kind":"agent-first-message","id":"20261119230000-ab12","#,
                r#""at":"2026-11-20 10:00:00+11:00","sender":"arch/comms","#,
                r#""recipient":"maha/engineer","subject":"hello"}"#,
                "\n",
                // a run, another kind, and a line that isn't JSON mark nothing
                r#"{"id":"20261119230001-ab13","script":"x","sender":"p/q","recipient":"r/s"}"#,
                "\n",
                r#"{"kind":"resumed","sender":"t/u","recipient":"v/w"}"#,
                "\nnot json\n"
            ),
        )
        .unwrap();
        let mut store = FirstMail::default();
        assert!(!store.mark(dir.path(), "arch/comms", "maha/engineer"));
        assert!(dir.path().join(FIRST_MAIL_FILE).is_file());
        assert!(store.mark(dir.path(), "p/q", "r/s"));
        assert!(store.mark(dir.path(), "t/u", "v/w"));
        assert!(store.mark(dir.path(), "arch/comms", "macs/engineer"));
    }

    #[test]
    fn a_corrupt_store_is_kept_aside_and_seeded_again() {
        let dir = tempfile::tempdir().unwrap();
        let runs = old_reports::runs(dir.path());
        fs::create_dir_all(runs.parent().unwrap()).unwrap();
        fs::write(
            &runs,
            concat!(
                r#"{"kind":"agent-first-message","id":"20261119230000-ab12","#,
                r#""at":"2026-11-20 10:00:00+11:00","sender":"arch/comms","#,
                r#""recipient":"maha/engineer","subject":"hello"}"#,
                "\n"
            ),
        )
        .unwrap();
        let path = dir.path().join(FIRST_MAIL_FILE);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        for corrupt in ["{\"pairs\": [[\"a\"", "{\"other\": 1}", ""] {
            fs::write(&path, corrupt).unwrap();
            let mut store = FirstMail::default();
            assert!(!store.mark(dir.path(), "arch/comms", "maha/engineer"));
            assert!(store.mark(dir.path(), "x/one", "y/two"));
            assert_eq!(
                fs::read_to_string(path.with_extension("json.corrupt")).unwrap(),
                corrupt
            );
            let kept = read(&path).unwrap();
            assert!(kept.contains(&("arch/comms".into(), "maha/engineer".into())));
            assert!(kept.contains(&("x/one".into(), "y/two".into())));
        }
    }
}
