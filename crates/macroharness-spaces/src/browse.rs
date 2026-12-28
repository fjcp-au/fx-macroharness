//! What a phone's browse requests read (fx-microprotocol's `docs/browse.md`):
//! a folder's entries, and an asleep conversation's record, page by page.
//! The hub decides what the window serves (the bounds, the base, which
//! conversations directory); this module reads the disk under them.
//!
//! - **The bound:** a folder is listed only when it lies inside one of the
//!   `bounds` (the window's macrospace, or its folders; the scratch
//!   macrospace beside them), the base among them. A path that climbs is
//!   `bad-path`
//! - **No link is followed** (the no-follow walk, `macroharness_wire::walked`):
//!   the base is a start folder, opened once; below it a link on the way is
//!   `outside`, naming where it leads, unless it is declared; a link among a
//!   folder's entries lists as `other`, never as what it leads to
//! - **A folder's entries:** folders and microspaces first, then files, each
//!   group by name, case-insensitive; names starting with `.` only on
//!   request; an entry the disk won't describe still lists, with an empty
//!   `modified`
//! - **A conversation's pages:** the current segment's entries, newest page
//!   first, as a replay sends them (`microprotocol::replay`: the same tail
//!   rule and field cap, `native` left out). The cursor names the
//!   conversation (its stamp), the segment and the `seq` the page starts
//!   at; one for another conversation, or for a segment a compaction has
//!   since replaced, is `bad-cursor`

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use macroharness_wire::walked::{self, Dir};
use microprotocol::browse::{DirEntry, Kind, Refusal, Reply};
use microprotocol::replay;
use microprotocol::segment;
use microprotocol_util::clock::LocalTime;
use microprotocol_util::workdir;

use crate::conversations;

/// a refusal and what to tell the client
pub type Refused = (Refusal, String);

/// the answer for a refusal
pub fn refused((reason, message): Refused) -> Reply {
    Reply::BrowseRefused { reason, message }
}

/// the bounds as the disk has them (links resolved); one that does not
/// exist bounds nothing
pub fn real_bounds<'a>(bounds: impl IntoIterator<Item = &'a Path>) -> Vec<PathBuf> {
    bounds
        .into_iter()
        .filter_map(|bound| fs::canonicalize(bound).ok())
        .collect()
}

/// `path` (already resolved) lies in one of the bounds
pub fn within(bounds: &[PathBuf], path: &Path) -> bool {
    bounds.iter().any(|bound| path.starts_with(bound))
}

fn disk(what: &str, err: &io::Error) -> Refused {
    if let Some(link) = walked::link_refused(err) {
        (
            Refusal::Outside,
            format!(
                "{what}: {} is a link (to {})",
                link.path.display(),
                link.target.display()
            ),
        )
    } else if err.kind() == io::ErrorKind::NotFound {
        (Refusal::NotFound, format!("{what}: no such folder"))
    } else {
        (Refusal::Failed, format!("{what}: {err}"))
    }
}

/// the entries of `path` under `base`: its normalised form, and the entries
pub fn list_dir(
    bounds: &[PathBuf],
    base: &Path,
    path: &str,
    dot_files: bool,
) -> Result<(String, Vec<DirEntry>), Refused> {
    let normal = workdir::normalise(path).ok_or_else(|| {
        (
            Refusal::BadPath,
            format!("{path:?} is absolute or climbs out of the base"),
        )
    })?;
    let bounds = real_bounds(bounds.iter().map(PathBuf::as_path));
    let base = walked::root(base).map_err(|err| disk("the base", &err))?;
    if !within(&bounds, base.path()) {
        return Err((
            Refusal::Outside,
            "the base is outside the macrospace".into(),
        ));
    }
    let target = open_below(&base, &normal)?;
    if !within(&bounds, target.path()) {
        return Err((
            Refusal::Outside,
            format!("{normal} leads outside the macrospace"),
        ));
    }
    let read = target.entries().map_err(|err| disk(&normal, &err))?;
    let mut entries: Vec<DirEntry> = read
        .iter()
        .filter(|(name, _)| dot_files || !name.to_string_lossy().starts_with('.'))
        .map(|(name, kind)| entry(&target, name, *kind))
        .collect();
    entries.sort_by_cached_key(|found| {
        (
            found.kind == Kind::File || found.kind == Kind::Other,
            found.name.to_lowercase(),
            found.name.clone(),
        )
    });
    Ok((normal, entries))
}

/// the names in the folder `normal` (a normalised relative path, `.` for
/// `base` itself) below `base`, for the tree's levels: each with whether it
/// is a folder (a link is not, and is never followed); a link or a file on
/// the way is an error, as is a folder macOS won't let the harness read
pub fn names(base: &Path, normal: &str) -> io::Result<Vec<(String, bool)>> {
    let mut here = walked::root(base)?;
    for name in Path::new(normal).iter().filter(|name| *name != ".") {
        if here.kind(name)? != walked::Kind::Dir {
            return Err(io::ErrorKind::NotADirectory.into());
        }
        here = here.open_dir(name)?;
    }
    Ok(here
        .entries()?
        .into_iter()
        .map(|(name, kind)| (name.to_string_lossy().into_owned(), kind == walked::Kind::Dir))
        .collect())
}

/// the folder `normal` (a normalised relative path) below `base`, one
/// component at a time: a link on the way is refused, a file is `not-a-folder`
fn open_below(base: &Dir, normal: &str) -> Result<Dir, Refused> {
    let mut here = base.try_clone().map_err(|err| disk(normal, &err))?;
    for name in Path::new(normal).iter().filter(|name| *name != ".") {
        if here.kind(name).map_err(|err| disk(normal, &err))? == walked::Kind::File {
            return Err((Refusal::NotAFolder, format!("{normal} is not a folder")));
        }
        here = here.open_dir(name).map_err(|err| disk(normal, &err))?;
    }
    Ok(here)
}

/// one directory entry as listed: what it is (a link is `other`, never
/// followed), and bare of size and time where the disk won't say
fn entry(folder: &Dir, name: &OsStr, found: walked::Kind) -> DirEntry {
    let meta = match found {
        walked::Kind::File | walked::Kind::Dir => folder
            .open_file(name)
            .and_then(|opened| opened.metadata())
            .ok(),
        _ => None,
    };
    let name = name.to_string_lossy().into_owned();
    let kind = match found {
        walked::Kind::Dir => {
            let inner = folder.open_dir(OsStr::new(&name)).ok();
            if inner.is_some_and(|inner| {
                inner
                    .kind(OsStr::new(".microspace"))
                    .is_ok_and(|kind| kind == walked::Kind::Dir)
            }) {
                Kind::Microspace
            } else {
                Kind::Folder
            }
        }
        walked::Kind::File => Kind::File,
        _ => Kind::Other,
    };
    let (size, modified) = match &meta {
        Some(meta) => (
            if meta.is_dir() { 0 } else { meta.len() },
            meta.modified().ok().map(offset_aware).unwrap_or_default(),
        ),
        None => (0, String::new()),
    };
    DirEntry {
        name,
        kind,
        size,
        modified,
        head: None,
    }
}

fn offset_aware(time: SystemTime) -> String {
    LocalTime::at(time).iso_seconds()
}

/// a page of the conversation `id` in `dir` (its directory: an old agent
/// folder, or a package's `conversation/`): `limit` entries (0: the replay's
/// default), those before `before` when it is a cursor this module gave for
/// that conversation (its stamp) and segment
pub fn history(dir: &Path, id: &str, before: Option<&str>, limit: u64) -> Result<Reply, Refused> {
    let id = id.to_owned();
    let (segment_name, entries) = match segment::load(dir) {
        Ok(found) => (found.name, found.entries),
        Err(segment::Refusal::Empty { .. }) => (String::new(), Vec::new()),
        Err(segment::Refusal::Unreadable { .. }) if !segment::segments_dir(dir).exists() => {
            (String::new(), Vec::new())
        }
        Err(other) => return Err((Refusal::Failed, other.to_string())),
    };
    let count = if limit == 0 {
        replay::DEFAULT_ENTRIES
    } else {
        usize::try_from(limit).unwrap_or(usize::MAX)
    };
    let field = replay::DEFAULT_FIELD_BYTES;
    let (page, omitted) = match before {
        None => replay::replay(&entries, count, field),
        Some(cursor) => {
            let seq = parse_cursor(cursor, &id, &segment_name).ok_or_else(|| {
                (
                    Refusal::BadCursor,
                    format!("{cursor:?} is not a cursor for {id}"),
                )
            })?;
            replay::more(&entries, seq, count, count, field)
        }
    };
    let next = page.first().and_then(|first| first.seq());
    let more = omitted > 0 && next.is_some();
    Ok(Reply::HistoryPage {
        conversation: id.clone(),
        before: next
            .filter(|_| more)
            .map(|seq| cursor(&id, &segment_name, seq)),
        entries: page,
        more,
    })
}

const CURSOR: &str = "h1";

/// the cursor for the page before `seq`
fn cursor(id: &str, segment: &str, seq: u64) -> String {
    format!("{CURSOR}:{}:{segment}:{seq}", conversations::stamp(id))
}

/// the `seq` a cursor names, when it is for this conversation's current segment
fn parse_cursor(text: &str, id: &str, segment: &str) -> Option<u64> {
    let mut parts = text.splitn(4, ':');
    (parts.next()? == CURSOR).then_some(())?;
    (parts.next()? == conversations::stamp(id)).then_some(())?;
    (parts.next()? == segment).then_some(())?;
    parts.next()?.parse().ok()
}
