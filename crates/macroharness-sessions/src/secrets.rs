//! The macrospace's credentials, kept apart from its state: the phones'
//! APNs device tokens live in `.macrospace/secrets/credentials.json` (the
//! folder `0700`, the file `0600`), so `harness.local.json` stays readable
//! by agents while the tokens are not (MICA's sandbox denies the folder).
//!
//! - **Never a value in a message:** a file that won't read is reported by
//!   the kind of fault and its line and column, never with serde's text,
//!   which can quote what it found

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use macroharness_push::Device;
use serde::{Deserialize, Serialize};

/// the folder's mode: its owner only
const DIR_MODE: u32 = 0o700;
/// the file's mode: its owner only, read and write
const FILE_MODE: u32 = 0o600;

/// what the macrospace keeps secret: the phones registered for pushes
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Credentials {
    /// the phones registered for pushes (`push-register`)
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<Device>,
}

impl Credentials {
    /// the secrets folder of the macrospace at `root`
    pub fn dir(root: &Path) -> PathBuf {
        root.join(".macrospace").join("secrets")
    }

    /// the credentials file of the macrospace at `root`
    pub fn file(root: &Path) -> PathBuf {
        Self::dir(root).join("credentials.json")
    }

    /// what the macrospace at `root` keeps: nothing when there is no file;
    /// an error, naming no value, when there is one that is not the current
    /// format
    pub fn read(root: &Path) -> Result<Self, String> {
        let file = Self::file(root);
        let text = match fs::read_to_string(&file) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(err) => return Err(format!("{}: can't read it: {}", file.display(), err.kind())),
        };
        serde_json::from_str(&text).map_err(|err| format!("{}: {}", file.display(), fault(&err)))
    }

    /// keep it, replacing the file whole: written beside it with mode
    /// `0600`, synced, then moved in, and the folder synced; the folder is
    /// made (`0700`) when missing, and put back to `0700` when it is not;
    /// a macrospace with no `.macrospace/` is left without one
    pub fn save(&self, root: &Path) -> std::io::Result<()> {
        if !root.join(".macrospace").is_dir() {
            return Ok(());
        }
        let dir = Self::dir(root);
        // (never through a link, nor over something else of the name)
        match fs::symlink_metadata(&dir) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => {
                return Err(std::io::Error::new(
                    ErrorKind::AlreadyExists,
                    "the secrets folder is a link or not a folder",
                ));
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {
                DirBuilder::new().mode(DIR_MODE).create(&dir)?;
            }
            Err(err) => return Err(err),
        }
        fs::set_permissions(&dir, fs::Permissions::from_mode(DIR_MODE))?;
        let file = Self::file(root);
        let text = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        let beside = file.with_extension("json.tmp");
        {
            let mut out = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(FILE_MODE)
                .open(&beside)?;
            // (a file left by a crash keeps its old mode: put it right)
            out.set_permissions(fs::Permissions::from_mode(FILE_MODE))?;
            out.write_all(text.as_bytes())?;
            out.write_all(b"\n")?;
            out.sync_all()?;
        }
        fs::rename(&beside, &file)?;
        File::open(&dir)?.sync_all()
    }
}

/// a JSON fault, by its kind and place only: serde's own text can quote a
/// value
pub(crate) fn fault(err: &serde_json::Error) -> String {
    let kind = match err.classify() {
        serde_json::error::Category::Io => "can't read it",
        serde_json::error::Category::Syntax => "not JSON",
        serde_json::error::Category::Data => "not the current format",
        serde_json::error::Category::Eof => "cut short",
    };
    format!("{kind} (line {}, column {})", err.line(), err.column())
}

#[cfg(test)]
mod tests;
