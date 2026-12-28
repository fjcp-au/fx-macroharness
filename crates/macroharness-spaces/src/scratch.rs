//! Scratch microspaces, the harness's part (fx-microprotocol's
//! docs/scratch.md): the scratch macrospace (`$(user-state)/scratch/`) is
//! served beside the harness's own microspaces, each scratch microspace
//! located by its absolute path.
//!
//! - **The one scratch microspace:** `scratch/` in the scratch macrospace,
//!   made on first use (`open`, as MICA's `--scratch` makes it); each
//!   `scratch-new` is a new agent in it, named as asked, and a name an agent
//!   of it has already is refused
//! - **The older folders merged into it:** each start empties the older
//!   per-start folders (`<date>-scratch-<time>`, `<date>-<slug>`) into it,
//!   then puts them in the Bin (`merge_older`, in `merge`)
//! - **Scratch notes:** files in the one scratch microspace's `notes/`,
//!   made by `new_note` (mitp's `scratch::new_note`: named by the time,
//!   `create_new`, so two never share one); an empty one (empty, or only
//!   whitespace) with no conversation is deleted when its editor closes
//!   (`discard_if_empty`) and by the start's sweep (`sweep_empty_notes`),
//!   never to the Trash, and none is ever swept by age
//! - **Scratch agents never typed in:** archived, as an empty note is
//!   deleted; which ones, `never_typed` and `stale` say (in `untyped`)
//! - **The list:** each folder of the scratch macrospace with a
//!   `.microspace/`, oldest first (the dated names), the one scratch
//!   microspace last, marked `scratch`; a client lists the agents of each
//! - **Locating:** an absolute path to a scratch microspace, or to a folder
//!   or file inside one
//! - **Rooted there:** a harness whose root is the scratch macrospace
//!   itself (`is_root`) serves them as the root's own microspaces, and lists
//!   none of its own
//! - **Moving a folder:** `move_folder` renames it, or copies then removes
//!   it across volumes (the merge moves an older folder's subfolders with
//!   it)
//! - **The Trash:** `Trasher`, by default `/usr/bin/trash` (Finder's Trash,
//!   so it can be put back)

use std::ffi::OsStr;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use microharness_convos::names;
use microprotocol::scratch::{self as templates, Refusal};
use microprotocol_util::clock::LocalTime;

use macroharness_wire::walked;
use macroharness_wire::wire::MicrospaceInfo;

use crate::conversations;

/// a path as the walk reaches it (no agent's link followed), else as given
fn real(path: &Path) -> PathBuf {
    walked::real(path).unwrap_or_else(|_| path.to_path_buf())
}

/// a start folder (the scratch macrospace, a macrospace's root) resolved
/// once, as the walk starts from it, else as given
fn start(path: &Path) -> PathBuf {
    walked::root(path).map_or_else(|_| path.to_path_buf(), |dir| dir.path().to_path_buf())
}

/// the one scratch microspace's folder name, in the scratch macrospace
pub const FOLDER: &str = templates::WORD;

/// the one scratch microspace of the scratch macrospace `scratch`, made if
/// need be (and the macrospace with it), for a new agent called `name`, if
/// one is given: its path. What is there is left as it is (a missing file is
/// written again, none overwritten). Refused before anything is made for a
/// name that slugs to nothing (`bad-name`) by the agents' own slug (ASCII
/// letters and digits only, as MICA's `--name` and the taken-name check use:
/// not mitp's folder slug), and for one an agent of it has already
/// (`exists`: the wire has no `name-taken`). As miha's `scratch::open`
pub fn open(scratch: &Path, name: Option<&str>) -> Result<PathBuf, (Refusal, String)> {
    let failed = |err: io::Error| (Refusal::Failed, err.to_string());
    let name = name.map(str::trim).filter(|name| !name.is_empty());
    if let Some(name) = name {
        if names::slug(name).is_empty() {
            return Err((Refusal::BadName, format!("{name:?} makes no agent name")));
        }
    }
    let folder = templates::ensure_microspace(scratch).map_err(failed)?;
    if let Some(name) = name {
        if let Some(holder) = conversations::store(&folder).holder_of_name(name) {
            return Err((
                Refusal::Exists,
                format!("the name {name:?} is taken by {holder} in the scratch microspace"),
            ));
        }
    }
    Ok(folder)
}

/// a new, empty scratch note in the shared scratch microspace's `notes/`
/// (made, with the macrospace and the microspace, if need be): mitp's
/// `scratch::new_note`, at this instant. Its absolute path
pub fn new_note(scratch: &Path) -> Result<PathBuf, (Refusal, String)> {
    templates::new_note(scratch, &LocalTime::now())
}

/// how long a note may stay empty, unopened, before the start's sweep may
/// take it: a day, since every harness serves the scratch microspace and
/// sweeps at its start, and one younger may be open in another harness's
/// editor (or about to be, as an app's layout reopens); the sweep is for a
/// crash's leftovers, which can wait
pub const NOTE_GRACE: Duration = Duration::from_secs(24 * 60 * 60);

/// a note larger than this is never empty, so it isn't read to see
const EMPTY_MAX: u64 = 4096;

/// whether a note's text is empty or only whitespace (false when it can't
/// be read: what can't be read is never taken for empty)
fn note_is_empty(file: &Path) -> bool {
    if !walked::is_file(file) {
        return false;
    }
    match walked::metadata(file) {
        Ok(meta) if meta.is_file() && meta.len() <= EMPTY_MAX => {}
        _ => return false,
    }
    walked::read(file).is_ok_and(|bytes| bytes.iter().all(u8::is_ascii_whitespace))
}

/// whether a file of the microspace `microspace` has a conversation: an
/// agent's package is attached to it (its `about` names it, running or
/// not), or the old store's files index names it
fn has_conversation(microspace: &Path, file: &Path) -> bool {
    // (one whose path can't be put as the index keys it is kept, to be safe)
    let Some(path) = file
        .strip_prefix(microspace)
        .ok()
        .and_then(|rest| rest.to_str())
        .map(|rest| rest.replace(std::path::MAIN_SEPARATOR, "/"))
    else {
        return true;
    };
    let convos = conversations::store(microspace).dir().to_path_buf();
    crate::files::attached(&convos)
        .iter()
        .any(|package| package.path == path)
        || crate::files::load_index(&convos).files.contains_key(&path)
}

/// whether `file` is a scratch note: a file directly in the shared scratch
/// microspace's `notes/`
pub fn is_note(scratch: &Path, file: &Path) -> bool {
    file.parent()
        .is_some_and(|folder| real(folder) == real(&templates::notes_dir(scratch)))
}

/// whether `name` is one mitp's `scratch::new_note` makes:
/// `YYYY-MM-DD-HHMMSS±HHMM.md`, or with `-N` before `.md` (N from 2, no
/// leading zero); a file put in `notes/` by hand (a `.gitkeep`, `todo.md`)
/// is not one
pub fn is_note_name(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".md") else {
        return false;
    };
    let bytes = stem.as_bytes();
    if bytes.len() < 22 {
        return false;
    }
    let (stamp, rest) = bytes.split_at(22);
    let stamp_ok = stamp.iter().enumerate().all(|(at, byte)| match at {
        4 | 7 | 10 => *byte == b'-',
        17 => *byte == b'+' || *byte == b'-',
        _ => byte.is_ascii_digit(),
    });
    let suffix_ok = match rest {
        [] => true,
        [b'-', first, more @ ..] => {
            (b'1'..=b'9').contains(first)
                && more.iter().all(u8::is_ascii_digit)
                && (!more.is_empty() || *first >= b'2')
        }
        _ => false,
    };
    stamp_ok && suffix_ok
}

/// a scratch note's editor has closed: the note deleted (not to the Trash:
/// there is nothing to keep) when its name is one `new_note` makes, its
/// text is empty or only whitespace and it has no conversation. True when
/// it was
pub fn discard_if_empty(scratch: &Path, file: &Path) -> bool {
    let made = file
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(is_note_name);
    if !made || !is_note(scratch, file) || !note_is_empty(file) {
        return false;
    }
    let microspace = real(&scratch.join(FOLDER));
    if has_conversation(&microspace, &real(file)) {
        return false;
    }
    walked::is_file(file) && walked::remove(file).is_ok()
}

/// the start's sweep: every empty note with no conversation deleted, but
/// those in `open` (an editor has them open) and those changed within
/// [`NOTE_GRACE`] (one another harness is making). Never by age: a note
/// with text stays, however old. The notes deleted
pub fn sweep_empty_notes(scratch: &Path, open: &[PathBuf]) -> Vec<PathBuf> {
    let notes = templates::notes_dir(scratch);
    let Ok(entries) = walked::entries(&notes) else {
        return Vec::new();
    };
    let open: Vec<PathBuf> = open.iter().map(|file| real(file)).collect();
    let now = SystemTime::now();
    let mut gone = Vec::new();
    for (name, kind) in entries {
        if kind != walked::Kind::File {
            continue;
        }
        let file = notes.join(name);
        let young = walked::metadata(&file)
            .and_then(|meta| meta.modified())
            .map_or(true, |at| {
                now.duration_since(at).unwrap_or_default() < NOTE_GRACE
            });
        if young || open.contains(&real(&file)) {
            continue;
        }
        if discard_if_empty(scratch, &file) {
            gone.push(file);
        }
    }
    gone
}

/// whether `root` is the scratch macrospace itself (a harness rooted
/// there, as an ordinary macrospace): their real paths are the same
pub fn is_root(scratch: &Path, root: &Path) -> bool {
    start(scratch) == start(root)
}

/// the scratch microspace holding `path` (itself, or a folder or file in
/// it), in the scratch macrospace `scratch`: its absolute, link-free path
pub fn microspace_of(scratch: &Path, path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    let scratch = start(scratch);
    let path = real(path);
    let rest = path.strip_prefix(&scratch).ok()?;
    let Some(Component::Normal(first)) = rest.components().next() else {
        return None;
    };
    if first.to_string_lossy().starts_with('.') {
        return None;
    }
    let microspace = scratch.join(first);
    walked::is_dir(&microspace.join(".microspace")).then_some(microspace)
}

/// every scratch microspace, oldest first, as `microspaces` lists them
pub fn items(scratch: &Path) -> Vec<MicrospaceInfo> {
    let scratch = start(scratch);
    let Ok(entries) = walked::entries(&scratch) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .into_iter()
        .filter(|(_, kind)| *kind == walked::Kind::Dir)
        .filter_map(|(name, _)| {
            let dir = scratch.join(&name);
            let name = name.to_string_lossy().into_owned();
            (!name.starts_with('.') && walked::is_dir(&dir.join(".microspace"))).then_some(name)
        })
        .collect();
    names.sort_by_key(|name| (name == FOLDER, name.clone()));
    names
        .into_iter()
        .map(|name| {
            let dir = scratch.join(&name);
            MicrospaceInfo {
                location: dir.display().to_string(),
                name,
                scratch: true,
                ..MicrospaceInfo::default()
            }
        })
        .collect()
}

/// a conversation of the microspace that another process holds open: its
/// name (an old agent's folder name; `<stamp>[-<slug>]` for a package's).
/// The store probes each conversation's lock for a moment (it is never
/// kept), the old store's agents and the packages found now alike; one that
/// looks held is probed a few times more, since other probes hold it for an
/// instant too, and only one held every time counts.
pub fn held_conversation(microspace: &Path) -> Option<String> {
    let store = conversations::store(microspace);
    store.rescan();
    store
        .paths()
        .into_iter()
        .find(|path| {
            (0..5).all(|attempt| {
                if attempt > 0 {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                store.is_held(path)
            })
        })
        .map(|path| names::dir_name(&path))
}

/// move a folder: one rename (the entry itself, its folders walked), or
/// across volumes a copy, then the original removed (by handles: a link in
/// it is unlinked, never followed)
pub fn move_folder(from: &Path, to: &Path) -> io::Result<()> {
    match walked::rename(from, to) {
        Err(err) if err.raw_os_error() == Some(libc::EXDEV) => {
            copy_tree(from, to)?;
            walked::remove(from)
        }
        done => done,
    }
}

/// a folder copied whole: its files, folders (with their permissions) and
/// links (as links, never followed); both sides walked
pub fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    let source = walked::dir(from)?;
    let (parent, name) = walked::parent(to)?;
    copy_dir(&source, &parent, &name)
}

/// `source` copied as `name`, a new folder in `parent`
fn copy_dir(source: &walked::Dir, parent: &walked::Dir, name: &OsStr) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let dest = parent.create_dir_all(Path::new(name))?;
    for (entry, kind) in source.entries()? {
        match kind {
            walked::Kind::Link => {
                let target = source.read_link(&entry)?;
                let folder = walked::folder_fd(dest.path())?;
                rustix::fs::symlinkat(target.as_path(), &folder, entry.as_os_str())?;
            }
            walked::Kind::Dir => copy_dir(&source.open_dir(&entry)?, &dest, &entry)?,
            walked::Kind::File => {
                let file = source.open_file(&entry)?;
                let mode = file.metadata()?.permissions().mode() & 0o7777;
                let bytes = source.read_file(&entry)?;
                dest.write_new_with_mode(&entry, &bytes, mode)?;
            }
            // a socket or a pipe is not copied
            walked::Kind::Other => {}
        }
    }
    let mode = folder_mode(source)?;
    let folder = walked::folder_fd(dest.path())?;
    rustix::fs::fchmod(&folder, rustix::fs::Mode::from_bits_truncate(mode as _))?;
    Ok(())
}

/// a walked folder's permission bits
fn folder_mode(folder: &walked::Dir) -> io::Result<u32> {
    use std::os::unix::fs::PermissionsExt;
    let fd = walked::folder_fd(folder.path())?;
    Ok(std::fs::File::from(fd).metadata()?.permissions().mode() & 0o7777)
}

/// what moves a folder to the Trash
pub trait Trasher: Send {
    fn trash(&mut self, path: &Path) -> Result<(), String>;
}

/// macOS's own `trash` command: Finder's Trash, so the folder can be put back
pub struct CommandTrasher {
    pub program: String,
}

impl CommandTrasher {
    pub const PROGRAM: &str = "/usr/bin/trash";
}

impl Default for CommandTrasher {
    fn default() -> Self {
        Self {
            program: Self::PROGRAM.into(),
        }
    }
}

impl Trasher for CommandTrasher {
    fn trash(&mut self, path: &Path) -> Result<(), String> {
        let output = Command::new(&self.program)
            .arg(path)
            .output()
            .map_err(|err| format!("can't run {}: {err}", self.program))?;
        if output.status.success() {
            return Ok(());
        }
        let said = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        Err(format!(
            "{} {} failed ({}){}",
            self.program,
            path.display(),
            output.status,
            if said.is_empty() {
                String::new()
            } else {
                format!(": {said}")
            }
        ))
    }
}

mod merge;
pub use merge::{merge_older, Merge, Moved, Outcome};
mod untyped;
pub use untyped::{never_typed, stale, LAST_HUMAN_SINCE};

#[cfg(test)]
mod tests;
