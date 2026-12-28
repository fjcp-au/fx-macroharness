//! `audit-nano` (mitp 6.1.0 `docs/audit-log.md`, "The `nano` entries"):
//! the phone reports what its nanoagents did, and the keeper writes each
//! entry as a `nano` entry, once, whichever window of the Mac gets it.
//!
//! - **The cursor file** (`nano-clients.json`, in `$(user-state)/macroharness/`):
//!   per `client_id`, the last `client_seq` written, and the log's head when
//!   it was saved. No cursor is trusted from memory: every frame reads it
//! - **One writer at a time:** the read, the appends and the save are done
//!   holding the file's own lock (`nano-clients.lock`, beside it), which
//!   every maha of the Mac takes for a frame. The appends themselves take
//!   `audit/.lock` one by one (`microprotocol_util::audit::append_to`, which
//!   can't be called holding it); only nano writers write `nano` entries, so
//!   holding this lock is what keeps two of them from writing one entry twice
//! - **A save that never happened** (a crash between the appends and the
//!   save, here or in another maha): the keeper has read every entry of the
//!   log once (`Log::refresh`, which notes each `nano` entry's `client_seq`),
//!   and looks again under the lock, so the cursor is the larger of the
//!   file's and the log's; nothing is read twice. The file is saved with
//!   every client's cursor so taken, and the log's head
//! - **A gap** (the first entry left above the cursor plus 1): a `dropped`
//!   entry first, with `count` and `oldest_client_at`
//! - **The cap** (`Cap`): `NANO_PER_MINUTE` entries a minute per
//!   `client_id`, counting those written after the skip; a frame over it
//!   writes nothing. The minute starts at the first frame and starts again
//!   at the first frame after it ends: no timer

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use microprotocol::audit::{NanoEntry, NANO_PER_MINUTE};
use microprotocol_util::audit::{Stamp, Who, EVENT_DROPPED, KIND_NANO};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use super::{lock, Log};

/// the cursor file's name
pub const FILE: &str = "nano-clients.json";

/// the cursor file in `$(user-state)` (`state_dir`), where the harness keeps it
pub fn file_in(state_dir: &Path) -> PathBuf {
    state_dir.join("macroharness").join(FILE)
}

/// the cursor file when none is named: in the log's own folder (tests, and
/// a log of their own)
pub fn default_file(dir: &Path) -> PathBuf {
    dir.join(FILE)
}

/// how long a client's count runs
const WINDOW: Duration = Duration::from_secs(60);

/// what `client` the entries carry: only the phone sends them
pub const CLIENT: &str = "phone";

/// the cursor file: each client's last `client_seq` written, and the
/// log's head when it was saved
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cursors {
    #[serde(default)]
    pub head: u64,
    #[serde(default)]
    pub clients: BTreeMap<String, u64>,
}

impl Cursors {
    /// the file as it is; none, or one that can't be read, is empty (head 0:
    /// the whole log is read for the cursors, which is safe, once)
    pub fn read(path: &Path) -> Cursors {
        fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    /// written to a temp file, then renamed over the old
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let temp = path.with_extension("json.tmp");
        let mut file = fs::File::create(&temp)?;
        file.write_all(&serde_json::to_vec(self)?)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, path)
    }

    /// raise `client_id`'s cursor to `seq`
    fn raise(&mut self, client_id: &str, seq: u64) {
        let cursor = self.clients.entry(client_id.to_owned()).or_default();
        *cursor = (*cursor).max(seq);
    }
}

/// the lock beside the cursor file
pub fn lock_path(file: &Path) -> PathBuf {
    file.with_extension("lock")
}

/// a `nano` entry's client and `client_seq`, if it is one with both
pub fn client_seq(entry: &Value) -> Option<(&str, u64)> {
    if entry.get("kind").and_then(Value::as_str) != Some(KIND_NANO) {
        return None;
    }
    let client_id = entry.get("client_id")?.as_str()?;
    Some((client_id, entry.get("client_seq")?.as_u64()?))
}

/// each client's minute of entries, for the cap
#[derive(Debug, Default)]
pub struct Cap {
    windows: BTreeMap<String, (Instant, u32)>,
}

impl Cap {
    /// whether `count` more entries may be written for `client_id` now;
    /// counted only when they may. A minute over starts again here
    pub fn allow(&mut self, client_id: &str, count: u32, now: Instant) -> bool {
        let window = self.windows.entry(client_id.to_owned()).or_insert((now, 0));
        if now.duration_since(window.0) >= WINDOW {
            *window = (now, 0);
        }
        if window.1.saturating_add(count) > NANO_PER_MINUTE {
            return false;
        }
        window.1 += count;
        true
    }
}

/// who sent a frame
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    pub client_id: String,
    /// it came over the network
    pub remote: bool,
}

/// why a frame wrote nothing (or not all of it)
#[derive(Debug)]
pub enum Refusal {
    /// over the cap: nothing written
    Capped,
    /// the log or the file would not take it
    Failed(io::Error),
}

impl From<io::Error> for Refusal {
    fn from(err: io::Error) -> Self {
        Refusal::Failed(err)
    }
}

impl Refusal {
    /// the `audit-error`'s `detail`
    pub fn detail(&self) -> String {
        match self {
            Refusal::Capped => {
                format!("over the cap of {NANO_PER_MINUTE} nanoagent entries a minute")
            }
            Refusal::Failed(err) => format!("can't write the audit log: {err}"),
        }
    }
}

/// an entry's own fields, as stored: its text capped, the sender's added
fn stored(entry: &NanoEntry, from: &Origin) -> Map<String, Value> {
    let mut fields = match serde_json::to_value(entry.capped()) {
        Ok(Value::Object(fields)) => fields,
        _ => Map::new(),
    };
    for (key, value) in sender_fields(from) {
        fields.insert(key, value);
    }
    fields
}

fn sender_fields(from: &Origin) -> Map<String, Value> {
    let mut fields = Map::new();
    fields.insert("client".into(), json!(CLIENT));
    fields.insert("remote".into(), json!(from.remote));
    fields.insert("client_id".into(), json!(from.client_id));
    fields
}

impl Log {
    /// the log's head `seq`, 0 when empty
    pub fn head_seq(&self) -> u64 {
        self.verifier.chain().head.map_or(0, |head| head.seq)
    }

    /// each client's last `client_seq`, as far as the log and the cursor
    /// file have shown (for the chains served: a frame reads both afresh)
    pub fn nano_seqs(&self) -> &BTreeMap<String, u64> {
        &self.nano_seqs
    }

    /// the cursor file from now on, and its cursors taken in
    pub fn use_nano_file(&mut self, file: PathBuf) {
        for (client_id, seq) in Cursors::read(&file).clients {
            self.note_nano(&client_id, seq);
        }
        self.nano_file = file;
    }

    pub(super) fn note_nano(&mut self, client_id: &str, seq: u64) {
        let known = self.nano_seqs.entry(client_id.to_owned()).or_default();
        *known = (*known).max(seq);
    }

    /// write a frame's entries (see the module's doc): the client's cursor
    /// after it, and every entry new to the log since the last look, the
    /// frame's among them; a refusal carries those new entries too (other
    /// windows', and what this frame wrote before a failure), so they are
    /// told all the same
    pub fn write_nano(
        &mut self,
        who: &Who,
        from: &Origin,
        entries: &[NanoEntry],
        cap: &mut Cap,
        now: Instant,
    ) -> Result<(u64, Vec<Value>), (Refusal, Vec<Value>)> {
        let mut fresh = Vec::new();
        match self.write_nano_into(&mut fresh, who, from, entries, cap, now) {
            Ok(cursor) => Ok((cursor, fresh)),
            Err(refused) => Err((refused, fresh)),
        }
    }

    fn write_nano_into(
        &mut self,
        fresh: &mut Vec<Value>,
        who: &Who,
        from: &Origin,
        entries: &[NanoEntry],
        cap: &mut Cap,
        now: Instant,
    ) -> Result<u64, Refusal> {
        let file = self.nano_file.clone();
        if let Some(parent) = file.parent() {
            fs::create_dir_all(parent)?;
        }
        let _lock = lock(&lock_path(&file))?;
        fresh.extend(self.refresh()?);
        let mut cursors = Cursors::read(&file);
        for (client_id, seq) in &self.nano_seqs {
            cursors.raise(client_id, *seq);
        }
        let cursor = cursors.clients.get(&from.client_id).copied().unwrap_or(0);
        let left: Vec<&NanoEntry> = entries
            .iter()
            .filter(|entry| entry.client_seq > cursor)
            .collect();
        let count = u32::try_from(left.len()).unwrap_or(u32::MAX);
        if !cap.allow(&from.client_id, count, now) {
            return Err(Refusal::Capped);
        }
        if let Some(first) = left.first().filter(|first| first.client_seq > cursor + 1) {
            let mut fields = Map::new();
            fields.insert("event".into(), json!(EVENT_DROPPED));
            fields.extend(sender_fields(from));
            fields.insert("count".into(), json!(first.client_seq - cursor - 1));
            fields.insert("oldest_client_at".into(), json!(first.client_at));
            fresh.extend(self.append(&Stamp::now(), who, KIND_NANO, fields)?);
        }
        for entry in &left {
            fresh.extend(self.append(&Stamp::now(), who, KIND_NANO, stored(entry, from))?);
        }
        let after = left.last().map_or(cursor, |entry| entry.client_seq);
        cursors.raise(&from.client_id, after);
        cursors.head = self.head_seq();
        cursors.save(&file)?;
        for (client_id, seq) in cursors.clients.clone() {
            self.note_nano(&client_id, seq);
        }
        Ok(after)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cap_counts_what_is_written_and_starts_again_at_the_next_frame() {
        let mut cap = Cap::default();
        let now = Instant::now();
        let id = "9f1c2a3b-0000-4000-8000-000000000001";
        for _ in 0..6 {
            assert!(cap.allow(id, 50, now));
        }
        // over: refused, and not counted
        assert!(!cap.allow(id, 1, now));
        assert!(
            cap.allow(id, 0, now),
            "a resend of what is written costs nothing"
        );
        assert!(cap.allow("another", 50, now), "per client");
        // an hour later, with nothing between: the next frame starts a minute
        let later = now + Duration::from_secs(3600);
        assert!(cap.allow(id, 50, later));
        for _ in 1..6 {
            assert!(cap.allow(id, 50, later));
        }
        assert!(!cap.allow(id, 1, later + Duration::from_secs(59)));
        assert!(cap.allow(id, 1, later + WINDOW));
    }

    #[test]
    fn the_cursor_file_is_saved_whole_and_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("macroharness").join(FILE);
        assert_eq!(Cursors::read(&path), Cursors::default());
        let mut cursors = Cursors::default();
        cursors.raise("a", 4);
        cursors.raise("a", 2);
        cursors.head = 9;
        cursors.save(&path).unwrap();
        assert_eq!(Cursors::read(&path), cursors);
        assert_eq!(cursors.clients["a"], 4, "the maximum wins");
        assert!(!path.with_extension("json.tmp").exists());
        fs::write(&path, "not json").unwrap();
        assert_eq!(Cursors::read(&path), Cursors::default());
    }
}
