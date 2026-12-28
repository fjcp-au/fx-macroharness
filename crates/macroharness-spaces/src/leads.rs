//! Where a link or a Finder alias in the tree leads (the suite's design repo's
//! `docs/2026-12-05-link-arrow-design.md`), found without touching anything
//! outside the root (the macrospace's, or an anonymous harness's folder).
//!
//! - **A symbolic link** leads to its text, joined to its folder
//! - **A Finder alias** (macOS only) is a regular file whose
//!   `com.apple.FinderInfo` has `kIsAlias` set; it leads to the path its
//!   bookmark stores, read and never resolved, so nothing outside is read and
//!   nothing blocks
//! - **One hop at a time,** at most [`MAX_HOPS`]:
//!   - each hop's path is normalised lexically (`.` and `..` folded), never
//!     with `canonicalize`, which would stat what lies outside
//!   - it is checked to be under the root before anything is looked at
//!   - it is walked from the root a component at a time; a link on the way
//!     is the next hop
//! - **What it gives:**
//!   - a hop out of the root: that hop's path alone
//!   - a loop, too many hops or a missing part: gone
//!   - an original reached inside: its path from the root, and whether it
//!     is a folder
//! - **The root** is matched as given and as resolved, so a root reached
//!   through `/tmp` or a link still matches

use std::ffi::OsStr;
use std::io;
use std::path::{Component, Path, PathBuf};

use macroharness_wire::walked::{self, Dir, Kind};

/// at most this many hops from a link to its original
pub const MAX_HOPS: usize = 32;

/// where a link or an alias leads
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Lead {
    /// the original's absolute path, as far as it could be told; `None` for
    /// an alias that holds no path
    pub to: Option<PathBuf>,
    /// the original, on disk inside the root: its path from the root (`.`
    /// the root itself), and whether it is a folder
    pub inside: Option<(String, bool)>,
    /// the original should be inside the root but isn't there, or the chain
    /// loops or runs past [`MAX_HOPS`]
    pub gone: bool,
}

impl Lead {
    fn outside(to: PathBuf) -> Lead {
        Lead { to: Some(to), ..Lead::default() }
    }

    fn gone(to: Option<PathBuf>) -> Lead {
        Lead { to, gone: true, ..Lead::default() }
    }
}

/// the links and aliases below one root
pub struct Leads {
    root: Dir,
    /// the root as given, made absolute and folded lexically
    given: PathBuf,
}

/// one walk from the root, as far as it got
enum Walk {
    /// the original, and whether it is a folder
    Found(bool),
    /// a link on the way: the path it leads on to
    Next(PathBuf),
    Gone,
}

impl Leads {
    /// the root opened (resolved once, as a start folder)
    pub fn new(root: &Path) -> io::Result<Leads> {
        let given = lexical(&std::path::absolute(root)?);
        Ok(Leads { root: walked::root(root)?, given })
    }

    /// the folder at `rel` below the root, walked: a link or a file on the
    /// way is an error
    pub fn folder(&self, rel: &Path) -> io::Result<Dir> {
        let mut here = self.root.try_clone()?;
        for name in rel.iter().filter(|name| *name != ".") {
            if here.kind(name)? != Kind::Dir {
                return Err(io::ErrorKind::NotADirectory.into());
            }
            here = here.open_dir(name)?;
        }
        Ok(here)
    }

    /// where the entry `name` of `folder` (a folder below the root) leads,
    /// when it is a link or an alias
    pub fn of(&self, folder: &Dir, name: &OsStr) -> Option<Lead> {
        match folder.kind(name).ok()? {
            Kind::Link => Some(match folder.read_link(name) {
                Ok(target) => self.follow(&folder.path().join(target)),
                Err(_) => Lead::gone(None),
            }),
            Kind::File if alias::is_alias(folder, name) => Some(match alias::path(&folder.join(name)) {
                Some(path) => self.follow(&path),
                None => Lead::default(),
            }),
            _ => None,
        }
    }

    /// where the entry at `rel` (a path from the root) leads, when it is a
    /// link or an alias
    pub fn at(&self, rel: &Path) -> Option<Lead> {
        let name = rel.file_name()?;
        let folder = self.folder(rel.parent().unwrap_or(Path::new(""))).ok()?;
        self.of(&folder, name)
    }

    /// the chain from `start`, one hop at a time
    fn follow(&self, start: &Path) -> Lead {
        let mut at = lexical(start);
        for _ in 0..MAX_HOPS {
            let Some(rel) = self.below(&at) else {
                return Lead::outside(at);
            };
            match self.walk(&rel) {
                Walk::Found(folder) => {
                    let text = if rel.as_os_str().is_empty() { ".".to_owned() } else { rel.to_string_lossy().into_owned() };
                    return Lead { to: Some(at), inside: Some((text, folder)), gone: false };
                }
                Walk::Next(next) => at = lexical(&next),
                Walk::Gone => return Lead::gone(Some(at)),
            }
        }
        Lead::gone(Some(at))
    }

    /// `at`'s path from the root, matched as resolved or as given; `None`
    /// outside it
    fn below(&self, at: &Path) -> Option<PathBuf> {
        let rel = at.strip_prefix(self.root.path()).or_else(|_| at.strip_prefix(&self.given)).ok()?;
        Some(rel.to_path_buf())
    }

    /// `rel` walked from the root, a component at a time, no link followed
    fn walk(&self, rel: &Path) -> Walk {
        let parts: Vec<&OsStr> = rel.iter().collect();
        let Ok(mut here) = self.root.try_clone() else {
            return Walk::Gone;
        };
        for (index, name) in parts.iter().enumerate() {
            let last = index + 1 == parts.len();
            match here.kind(name) {
                Ok(Kind::Dir) if last => return Walk::Found(true),
                Ok(Kind::Dir) => match here.open_dir(name) {
                    Ok(inner) => here = inner,
                    Err(_) => return Walk::Gone,
                },
                Ok(Kind::Link) => {
                    let Ok(target) = here.read_link(name) else {
                        return Walk::Gone;
                    };
                    let mut next = here.path().join(target);
                    next.extend(&parts[index + 1..]);
                    return Walk::Next(next);
                }
                Ok(Kind::File | Kind::Other) if last => return Walk::Found(false),
                _ => return Walk::Gone,
            }
        }
        // the root itself
        Walk::Found(true)
    }
}

/// `path` (absolute) with `.` dropped and each `..` taking the name before
/// it; nothing on disk is looked at
fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::from("/");
    for part in path.components() {
        match part {
            Component::Normal(name) => out.push(name),
            Component::ParentDir => {
                out.pop();
            }
            Component::RootDir | Component::CurDir | Component::Prefix(_) => {}
        }
    }
    out
}

/// Finder aliases: found by a flag, and their stored path read, never
/// resolved
#[cfg(target_os = "macos")]
mod alias {
    use std::ffi::{c_char, CStr, OsStr};
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};

    use core_foundation_sys::base::{kCFAllocatorDefault, CFGetTypeID, CFIndex, CFRelease};
    use core_foundation_sys::string::{
        kCFStringEncodingUTF8, CFStringGetCString, CFStringGetLength, CFStringGetMaximumSizeForEncoding,
        CFStringGetTypeID, CFStringRef,
    };
    use core_foundation_sys::url::{
        kCFURLPathKey, CFURLCreateBookmarkDataFromFile, CFURLCreateFromFileSystemRepresentation,
        CFURLCreateResourcePropertyForKeyFromBookmarkData,
    };
    use macroharness_wire::walked::Dir;

    const FINDER_INFO: &CStr = c"com.apple.FinderInfo";
    /// `kIsAlias`, in the finder flags (bytes 8 and 9, big-endian)
    const IS_ALIAS: u16 = 0x8000;

    /// the regular file `name` of `folder` is an alias: its finder flags,
    /// read from the open file (no link followed)
    pub(super) fn is_alias(folder: &Dir, name: &OsStr) -> bool {
        let Ok(file) = folder.open_file(name) else {
            return false;
        };
        let mut info = [0u8; 32];
        // SAFETY: the descriptor is open for the call, and the buffer is
        // `info.len()` bytes long
        let read = unsafe {
            libc::fgetxattr(file.as_raw_fd(), FINDER_INFO.as_ptr(), info.as_mut_ptr().cast(), info.len(), 0, 0)
        };
        read >= 10 && u16::from_be_bytes([info[8], info[9]]) & IS_ALIAS != 0
    }

    /// the path the alias file at `alias` stores (`kCFURLPathKey` of its
    /// bookmark); `None` when it holds none
    pub(super) fn path(alias: &Path) -> Option<PathBuf> {
        let bytes = alias.as_os_str().as_bytes();
        let len = CFIndex::try_from(bytes.len()).ok()?;
        // SAFETY: each object made here is released once; `bytes` outlives
        // the call that reads it; the property is checked to be a string
        // before it is read as one
        unsafe {
            let url = CFURLCreateFromFileSystemRepresentation(kCFAllocatorDefault, bytes.as_ptr(), len, 0);
            if url.is_null() {
                return None;
            }
            let mut error = std::ptr::null_mut();
            let data = CFURLCreateBookmarkDataFromFile(kCFAllocatorDefault, url, &mut error);
            CFRelease(url.cast());
            if !error.is_null() {
                CFRelease(error.cast());
            }
            if data.is_null() {
                return None;
            }
            let value = CFURLCreateResourcePropertyForKeyFromBookmarkData(kCFAllocatorDefault, kCFURLPathKey, data);
            CFRelease(data.cast());
            if value.is_null() {
                return None;
            }
            let text = if CFGetTypeID(value) == CFStringGetTypeID() { string(value.cast()) } else { None };
            CFRelease(value);
            text.map(PathBuf::from)
        }
    }

    /// a CFString's text, as UTF-8
    ///
    /// # Safety
    /// `text` is a valid CFString
    unsafe fn string(text: CFStringRef) -> Option<String> {
        let size = CFStringGetMaximumSizeForEncoding(CFStringGetLength(text), kCFStringEncodingUTF8) + 1;
        let mut buffer = vec![0u8; usize::try_from(size).ok()?];
        if CFStringGetCString(text, buffer.as_mut_ptr().cast::<c_char>(), size, kCFStringEncodingUTF8) == 0 {
            return None;
        }
        let text = CStr::from_bytes_until_nul(&buffer).ok()?;
        Some(text.to_string_lossy().into_owned())
    }
}

/// no aliases off macOS
#[cfg(not(target_os = "macos"))]
mod alias {
    use std::ffi::OsStr;
    use std::path::{Path, PathBuf};

    use macroharness_wire::walked::Dir;

    pub(super) fn is_alias(_: &Dir, _: &OsStr) -> bool {
        false
    }

    pub(super) fn path(_: &Path) -> Option<PathBuf> {
        None
    }
}

#[cfg(test)]
mod tests;
