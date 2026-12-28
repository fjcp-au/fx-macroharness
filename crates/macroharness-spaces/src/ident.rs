//! What the platform says about a file's identity: the volume's UUID, the
//! path a file ID names now (`fsgetpath`), and a file's content hash. The
//! pieces of the re-pairing ladder (`repair`) that touch the system;
//! fx-microprotocol's `FileId` and `FileHash` are the shapes
//! (docs/file-sessions.md, "Re-pairing")
//!
//! - **macOS:** `getattrlist` (`ATTR_VOL_UUID`) gives the volume, `fsgetpath`
//!   turns `{volume, inode}` into a path in one call, with no walk
//! - **Elsewhere:** no volume, no lookup; the caller walks

use std::fs::File;
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::SystemTime;

use microprotocol::file_session::{FileHash, FileId};
use macroharness_wire::walked::{self, Kind};
use microprotocol_util::clock::LocalTime;
use sha2::{Digest, Sha256};

/// the largest file the harness hashes (a bigger one has no `hash`, and is
/// never searched for by content)
pub const MAX_HASH_SIZE: u64 = 16 * 1024 * 1024;

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::{c_char, c_int, c_ulong, c_void, CStr, CString, OsString};
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::path::{Path, PathBuf};

    /// `struct attrlist` (sys/attr.h)
    #[repr(C)]
    struct AttrList {
        bitmapcount: u16,
        reserved: u16,
        commonattr: u32,
        volattr: u32,
        dirattr: u32,
        fileattr: u32,
        forkattr: u32,
    }

    const ATTR_BIT_MAP_COUNT: u16 = 5;
    const ATTR_VOL_INFO: u32 = 0x8000_0000;
    const ATTR_VOL_UUID: u32 = 0x0004_0000;

    extern "C" {
        fn getattrlist(
            path: *const c_char,
            list: *mut AttrList,
            buf: *mut c_void,
            size: usize,
            options: c_ulong,
        ) -> c_int;
        fn fsgetpath(buf: *mut c_char, size: usize, fsid: *mut [i32; 2], id: u64) -> isize;
    }

    /// the UUID of the volume `path` is on, in the usual 8-4-4-4-12 form
    pub fn volume_of(path: &Path) -> Option<String> {
        let path = CString::new(path.as_os_str().as_bytes()).ok()?;
        let mut list = AttrList {
            bitmapcount: ATTR_BIT_MAP_COUNT,
            reserved: 0,
            commonattr: 0,
            volattr: ATTR_VOL_INFO | ATTR_VOL_UUID,
            dirattr: 0,
            fileattr: 0,
            forkattr: 0,
        };
        // the answer: its own length (u32), then the 16 bytes of the UUID
        let mut buf = [0u8; 4 + 16];
        // SAFETY: `path` is a C string, `list` and `buf` live through the call, and `buf`'s size is passed
        let result = unsafe {
            getattrlist(
                path.as_ptr(),
                &mut list,
                buf.as_mut_ptr().cast(),
                buf.len(),
                0,
            )
        };
        if result != 0 {
            return None;
        }
        let u = &buf[4..];
        Some(format!(
            "{:02X}{:02X}{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
            u[0], u[1], u[2], u[3], u[4], u[5], u[6], u[7], u[8], u[9], u[10], u[11], u[12], u[13], u[14], u[15]
        ))
    }

    /// the file system ID (`f_fsid`) of the volume `path` is on
    fn fsid_of(path: &Path) -> Option<[i32; 2]> {
        let path = CString::new(path.as_os_str().as_bytes()).ok()?;
        // SAFETY: statfs fills a zeroed struct; `path` is a C string
        let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statfs(path.as_ptr(), &mut stat) } != 0 {
            return None;
        }
        // SAFETY: `fsid_t` is two 32-bit integers
        Some(unsafe {
            std::ptr::read_unaligned(std::ptr::addr_of!(stat.f_fsid).cast::<[i32; 2]>())
        })
    }

    /// the path the inode has now on the volume `path` is on
    pub fn path_of(path: &Path, inode: u64) -> Option<PathBuf> {
        let mut fsid = fsid_of(path)?;
        let mut buf = vec![0u8; 4 * libc::PATH_MAX as usize];
        // SAFETY: `buf` is the size passed, and fsgetpath writes a NUL-terminated path into it
        let length = unsafe { fsgetpath(buf.as_mut_ptr().cast(), buf.len(), &mut fsid, inode) };
        if length <= 0 {
            return None;
        }
        let text = CStr::from_bytes_until_nul(&buf).ok()?;
        Some(PathBuf::from(OsString::from_vec(text.to_bytes().to_vec())))
    }
}

/// the UUID of the volume `path` is on, where the platform has one
pub fn volume_of(path: &Path) -> Option<String> {
    #[cfg(target_os = "macos")]
    return mac::volume_of(path);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        None
    }
}

/// the identity of the file or folder at `path` now, with its `volume`
/// where the platform has one
pub fn id_of(path: &Path) -> Option<FileId> {
    let id = FileId::of(path)?;
    Some(match volume_of(path) {
        Some(volume) => id.on_volume(volume),
        None => id,
    })
}

/// the path, relative to the microspace root `root`, that `id` names now: by
/// the platform's own lookup, on the volume `root` is on and only when that
/// is the volume `id` names (the recorded `device` where it names none); a
/// path in a dot-folder, or the root itself, is none. None where the
/// platform has no lookup, and when nothing is there
pub fn locate(root: &Path, id: &FileId) -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        // a start folder: a link on the way to it is resolved once
        let real = walked::root(root).ok()?.path().to_path_buf();
        match &id.volume {
            Some(volume) => {
                if volume_of(&real).as_ref() != Some(volume) {
                    return None;
                }
            }
            None => {
                if walked::metadata(&real).ok()?.dev() != id.device {
                    return None;
                }
            }
        }
        let found = mac::path_of(&real, id.inode)?;
        let relative = found.strip_prefix(&real).ok()?;
        let hidden = relative
            .components()
            .any(|part| part.as_os_str().to_string_lossy().starts_with('.'));
        if relative.as_os_str().is_empty() || hidden {
            return None;
        }
        // what it names is what was asked for (the inode is the key, the
        // device a check); a link is never followed to it
        let meta = regular_or_folder(&real.join(relative))?.metadata().ok()?;
        if meta.ino() != id.inode {
            return None;
        }
        Some(relative.to_str()?.to_owned())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (root, id);
        None
    }
}

/// the content's hash, as `about` records it; None for a file that won't
/// read or is over `MAX_HASH_SIZE`
pub fn hash_of(path: &Path) -> Option<FileHash> {
    let file = regular(path)?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_HASH_SIZE {
        return None;
    }
    let value = sha256_read(file)?;
    let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
    Some(FileHash::sha256(
        value,
        meta.len(),
        LocalTime::at(modified).iso_seconds(),
    ))
}

/// whether the file at `path` may have changed since `hash` was taken: its
/// size or its time (to the second) differ, or it won't stat
pub fn changed_since(path: &Path, hash: &FileHash) -> bool {
    let Some(meta) = regular(path).and_then(|file| file.metadata().ok()) else {
        return true;
    };
    let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
    meta.len() != hash.size || LocalTime::at(modified).iso_seconds() != hash.at
}

/// the hash an editor reported for the file at `path` (`sha256`, from its
/// `editor-saved`), with the file's size and time as they are now; None for
/// a file that won't stat, is over `MAX_HASH_SIZE`, or a value no search
/// could match on
pub fn hash_with(path: &Path, sha256: &str) -> Option<FileHash> {
    let meta = regular(path)?.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_HASH_SIZE {
        return None;
    }
    let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
    let hash = FileHash::sha256(sha256, meta.len(), LocalTime::at(modified).iso_seconds());
    hash.is_usable().then_some(hash)
}

/// the SHA-256 of `bytes`, lowercase hex
pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// the SHA-256 of a file's bytes, lowercase hex
pub fn sha256_of(path: &Path) -> Option<String> {
    sha256_read(regular(path)?)
}

/// the file at `path`, walked and opened, when it is a regular file (never a
/// link, and never a FIFO, which would block the open)
fn regular(path: &Path) -> Option<File> {
    (walked::kind(path).ok()? == Kind::File)
        .then(|| walked::open(path).ok())
        .flatten()
}

/// the file or folder at `path`, walked and opened (never a link)
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn regular_or_folder(path: &Path) -> Option<File> {
    matches!(walked::kind(path).ok()?, Kind::File | Kind::Dir)
        .then(|| walked::open(path).ok())
        .flatten()
}

/// the SHA-256 of what `file` reads, lowercase hex
fn sha256_read(mut file: File) -> Option<String> {
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buf).ok()?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    Some(
        hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
    )
}

#[cfg(test)]
mod tests;
