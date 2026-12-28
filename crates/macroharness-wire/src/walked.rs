//! The harness's one door to the no-follow walk (`microprotocol-util`'s `nofollow`): how its code, which runs
//! outside the sandbox, touches a path an agent can write (a microspace, the macrospace's tree, an agent's package).
//!
//! - **No link is followed,** unless it is declared or a system link (macOS's `/tmp`, `/var`, `/etc`): any other is
//!   refused with a `LinkRefused` naming the link and where it leads
//! - **A start folder** (a microspace's or the macrospace's root) is opened with [`root`], which resolves it once, so
//!   a link in the path to it is followed; everything below it is walked
//! - **Every other path** is walked from `/`, one component at a time, with `O_NOFOLLOW`
//! - **Deleting never follows:** [`remove`] unlinks a link, declared or not, and never enters it
//! - **The declarations** come from `[toolbox.links]`, read by MICA's config crate; until the harness pins the
//!   release of it that reads the table, none are declared ([`declare`] is where they go)
//! - **Not through here:** the harness's own state (`$(user-state)/`) and the config chain, which no agent can write

use std::ffi::{OsStr, OsString};
use std::fs::{File, Metadata};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

pub use microprotocol_util::nofollow::{link_refused, Declared, Dir, Kind, LinkRefused};

static DECLARED: OnceLock<Declared> = OnceLock::new();

/// set the links every walk may follow, once, at start: false if they were set (or read) already
pub fn declare(links: Declared) -> bool {
    DECLARED.set(links).is_ok()
}

/// the links every walk may follow (none until [`declare`])
pub fn declared() -> &'static Declared {
    DECLARED.get_or_init(Declared::none)
}

/// `path` made absolute (from the working directory), with `.` dropped; a `..` is left for the walk to refuse
fn absolute(path: &Path) -> io::Result<PathBuf> {
    let full = if path.is_absolute() { path.to_path_buf() } else { std::env::current_dir()?.join(path) };
    Ok(full.components().filter(|c| !matches!(c, Component::CurDir)).collect())
}

/// the folder of `path` (walked) and the last name in it
pub fn parent(path: &Path) -> io::Result<(Dir, OsString)> {
    parent_declaring(path, declared())
}

/// [`parent`], following only the links in `links`
fn parent_declaring(path: &Path, links: &Declared) -> io::Result<(Dir, OsString)> {
    let full = absolute(path)?;
    let name = full.file_name().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, format!("'{}' names no entry", full.display())))?;
    let name = name.to_owned();
    let folder = full.parent().unwrap_or(Path::new("/"));
    Ok((Dir::open(folder, links)?, name))
}

/// a start folder: resolved once (a link in the path to it is followed), then opened; the walk refuses links below it
pub fn root(path: &Path) -> io::Result<Dir> {
    Dir::open_root_declaring(path, declared().clone())
}

/// the folder at `path`, walked
pub fn dir(path: &Path) -> io::Result<Dir> {
    Dir::open(&absolute(path)?, declared())
}

/// the folder at `path`, walked, as a descriptor for the `*at` calls (`openat`, `renameat`, `unlinkat`)
pub fn folder_fd(path: &Path) -> io::Result<std::os::fd::OwnedFd> {
    let full = absolute(path)?;
    if full.parent().is_none() {
        return Ok(File::open(&full)?.into());
    }
    let (up, name) = parent(&full)?;
    // a link is judged by the walk (refused unless declared)
    if matches!(up.kind(&name)?, Kind::File | Kind::Other) {
        return Err(io::Error::new(io::ErrorKind::NotADirectory, format!("{} is not a folder", full.display())));
    }
    Ok(up.open_file(&name)?.into())
}

/// the file or folder at `path`, walked and opened for reading; anything else (a FIFO, a socket, a device) is
/// refused, so an open never waits on a FIFO: here by `lstat` before the open, and by the walk itself (`O_NONBLOCK`,
/// then `fstat`) for one reached through a declared link or swapped in after the check
pub fn open(path: &Path) -> io::Result<File> {
    open_declaring(path, declared())
}

/// [`open`], following only the links in `links`
fn open_declaring(path: &Path, links: &Declared) -> io::Result<File> {
    let full = absolute(path)?;
    if full.parent().is_none() {
        return File::open(&full);
    }
    let (folder, name) = parent_declaring(&full, links)?;
    // a link is judged by the open (refused unless declared)
    if folder.kind(&name)? == Kind::Other {
        return Err(io::Error::new(io::ErrorKind::Unsupported, format!("{} is not a file or a folder", full.display())));
    }
    folder.open_file(&name)
}

/// the bytes of the file at `path`, walked
pub fn read(path: &Path) -> io::Result<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    open(path)?.read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// the text of the file at `path`, walked
pub fn read_to_string(path: &Path) -> io::Result<String> {
    String::from_utf8(read(path)?).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
}

/// the metadata of what `path` reaches, walked (`fstat` of the open entry, so it is never a link's)
pub fn metadata(path: &Path) -> io::Result<Metadata> {
    open(path)?.metadata()
}

/// what the last component of `path` is, by `lstat` (a link is a link); its folders walked
pub fn kind(path: &Path) -> io::Result<Kind> {
    if absolute(path)?.parent().is_none() {
        return Ok(Kind::Dir);
    }
    let (folder, name) = parent(path)?;
    folder.kind(&name)
}

/// whether `path` is a real folder, reached with no undeclared link
pub fn is_dir(path: &Path) -> bool {
    kind(path).is_ok_and(|kind| kind == Kind::Dir)
}

/// whether `path` is a regular file, reached with no undeclared link
pub fn is_file(path: &Path) -> bool {
    kind(path).is_ok_and(|kind| kind == Kind::File)
}

/// the entries of the folder at `path`, with what each is (by `lstat`), sorted by name
pub fn entries(path: &Path) -> io::Result<Vec<(OsString, Kind)>> {
    dir(path)?.entries()
}

/// the real path the walk reaches for `path` (the folders resolved through declared and system links only): what
/// `canonicalize` gave, without following an agent's link; a link at the end is refused unless declared
pub fn real(path: &Path) -> io::Result<PathBuf> {
    let full = absolute(path)?;
    if full.parent().is_none() {
        return Ok(full);
    }
    let (folder, name) = parent(&full)?;
    match folder.kind(&name)? {
        Kind::Dir | Kind::Link => Ok(folder.open_dir(&name).or_else(|err| refused_or_file(&folder, &name, err))?.path().to_path_buf()),
        _ => Ok(folder.join(&name)),
    }
}

/// the link the walk refuses on the way to `path`, or at it, as a message (`<link> is a link (to <target>)`); None
/// when `path` is reached with none, or isn't there
pub fn through_link(path: &Path) -> Option<String> {
    let err = real(path).err()?;
    link_refused(&err).map(|link| format!("{} is a link (to {})", link.path.display(), link.target.display()))
}

/// `real`'s fallback, for a link that leads to a file: refuse it unless declared, as `open_file` judges it
fn refused_or_file(folder: &Dir, name: &OsStr, err: io::Error) -> io::Result<Dir> {
    if link_refused(&err).is_some() {
        return Err(err);
    }
    folder.open_file(name)?;
    Err(io::Error::new(io::ErrorKind::Unsupported, format!("{} leads to a file, not a folder", folder.join(name).display())))
}

/// the folder at `path`, made where it is missing: the deepest folder that exists is walked, the rest made below it
pub fn create_dir_all(path: &Path) -> io::Result<Dir> {
    let full = absolute(path)?;
    let mut base = full.as_path();
    let mut rest = Vec::new();
    loop {
        match Dir::open(base, declared()) {
            Ok(found) => {
                let rel: PathBuf = rest.iter().rev().collect();
                return found.create_dir_all(&rel);
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                let (Some(name), Some(up)) = (base.file_name(), base.parent()) else { return Err(err) };
                rest.push(name.to_owned());
                base = up;
            }
            Err(err) => return Err(err),
        }
    }
}

/// replace the file at `path` whole: written to a fresh name beside it, then renamed over it, its folder walked; a
/// link at `path` is replaced, never written through
pub fn write_whole(path: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
    let (folder, name) = parent(path)?;
    write_whole_in(&folder, &name, bytes, mode)
}

/// [`write_whole`] for `name` in `folder`
pub fn write_whole_in(folder: &Dir, name: &OsStr, bytes: &[u8], mode: u32) -> io::Result<()> {
    let stage = stage_name(name);
    folder.write_new_with_mode(&stage, bytes, mode)?;
    folder.rename_into(&stage, folder, name).inspect_err(|_| {
        let _ = folder.remove_entry(&stage);
    })
}

/// a fresh name for a file staged beside `name`
fn stage_name(name: &OsStr) -> OsString {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
    let mut stage = OsString::from(".");
    stage.push(name);
    stage.push(format!(".{}-{nanos:09}.tmp", std::process::id()));
    stage
}

/// move `from` to `to` (`renameat` between their walked folders): the entry itself moves, whatever it is
pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
    let (source, name) = parent(from)?;
    let (dest, dest_name) = parent(to)?;
    source.rename_into(&name, &dest, &dest_name)
}

/// remove `path`: a file or a link is unlinked (a link's target is never touched), a folder emptied by handles, then
/// removed
pub fn remove(path: &Path) -> io::Result<()> {
    let (folder, name) = parent(path)?;
    folder.remove_entry(&name)
}

#[cfg(test)]
mod tests;
