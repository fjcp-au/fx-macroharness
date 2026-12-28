//! Deleting a conversation: the harness never removes a conversation's
//! directory itself. MICA's own `fx-microharness --delete-convo ID --json`,
//! run in the microspace, takes the conversation's lock, moves it to the Bin
//! (on macOS; elsewhere it removes it), and clears the microspace's mail
//! recipient if it named it.
//!
//! - **`resolve`:** a request's `conversation` (a directory name, a stamp or
//!   a leading part of one, the time, or the slug: the store's `resolve`) to
//!   the directory's name
//! - **`Deleter`:** what runs the removal; `CommandDeleter` runs MICA's command

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use microharness_convos::{names, Unresolved};
use serde_json::Value;

/// what a removal reports on success
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deleted {
    /// the conversation directory's name
    pub deleted: String,
    /// where it went in the Bin; none when MICA removed it (off macOS, or a
    /// MICA before 3.67.0)
    pub bin: Option<String>,
    pub mail_recipient_cleared: bool,
}

/// what a removal calls when it is over; `Err` is a message for the requester
pub type DeleteDone = Box<dyn FnOnce(Result<Deleted, String>) + Send>;

/// what runs the removal of a conversation, in a microspace
pub trait Deleter: Send {
    /// delete it off the caller's thread (the hub's), then call `done`
    fn delete(&mut self, microspace: PathBuf, id: String, done: DeleteDone);
}

/// `fx-microharness --delete-convo ID --json`, in the microspace
pub struct CommandDeleter {
    pub program: String,
    /// how long the command may run before it is killed
    pub timeout: Duration,
}

impl CommandDeleter {
    pub const PROGRAM: &str = "fx-microharness";
    pub const TIMEOUT: Duration = Duration::from_secs(30);

    /// run the command here, waiting for it up to the timeout
    pub fn run(&self, microspace: &Path, id: &str) -> Result<Deleted, String> {
        let mut child = Command::new(&self.program)
            .args(["--delete-convo", id, "--json"])
            .current_dir(microspace)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|err| format!("can't run {}: {err}", self.program))?;
        let give_up = Instant::now() + self.timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < give_up => thread::sleep(Duration::from_millis(10)),
                Ok(None) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!(
                        "agent not moved to the Bin (timeout): {} took more than {} s",
                        self.program,
                        self.timeout.as_secs_f32()
                    ));
                }
                Err(err) => return Err(format!("can't wait for {}: {err}", self.program)),
            }
        };
        let read = |pipe: Option<&mut dyn Read>| {
            let mut bytes = Vec::new();
            if let Some(pipe) = pipe {
                let _ = pipe.read_to_end(&mut bytes);
            }
            bytes
        };
        let stdout = read(child.stdout.as_mut().map(|p| p as &mut dyn Read));
        let stderr = read(child.stderr.as_mut().map(|p| p as &mut dyn Read));
        if status.success() {
            return parse_deleted(&stdout);
        }
        Err(describe_failure(&stderr, status.to_string()))
    }
}

impl Default for CommandDeleter {
    fn default() -> Self {
        let installed = crate::installed::installed_program(Self::PROGRAM);
        Self {
            program: installed
                .map_or_else(|| Self::PROGRAM.into(), |path| path.display().to_string()),
            timeout: Self::TIMEOUT,
        }
    }
}

impl Deleter for CommandDeleter {
    fn delete(&mut self, microspace: PathBuf, id: String, done: DeleteDone) {
        let this = Self {
            program: self.program.clone(),
            timeout: self.timeout,
        };
        thread::spawn(move || done(this.run(&microspace, &id)));
    }
}

fn parse_deleted(stdout: &[u8]) -> Result<Deleted, String> {
    let said: Value = serde_json::from_slice(stdout).map_err(|err| {
        format!("fx-microharness --delete-convo said something unreadable: {err}")
    })?;
    let deleted = said
        .get("deleted")
        .and_then(Value::as_str)
        .ok_or("fx-microharness --delete-convo named no conversation")?;
    Ok(Deleted {
        deleted: deleted.into(),
        bin: said.get("bin").and_then(Value::as_str).map(Into::into),
        mail_recipient_cleared: said
            .get("mail_recipient_cleared")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

/// the failure line MICA's command writes (`{"error":KIND,"message":TEXT}`),
/// as a sentence
fn describe_failure(stderr: &[u8], status: String) -> String {
    let text = String::from_utf8_lossy(stderr);
    match said_failure(&text) {
        Some((kind, message)) => format!("agent not moved to the Bin ({kind}): {message}"),
        None => format!("agent not moved to the Bin ({status}): {}", text.trim()),
    }
}

/// the last failure line MICA's command wrote to `stderr`
/// (`{"error":KIND,"message":TEXT}`), as its kind and text; none when no
/// line is JSON
pub(crate) fn said_failure(stderr: &str) -> Option<(String, String)> {
    let said = stderr
        .lines()
        .rev()
        .find_map(|line| serde_json::from_str::<Value>(line).ok())?;
    let field = |name: &str, fallback: &str| {
        said.get(name)
            .and_then(Value::as_str)
            .unwrap_or(fallback)
            .to_owned()
    };
    Some((field("error", "failed"), field("message", "")))
}

/// the id `asked` means in `convos`, as the store resolves a target (never
/// by a prefix of a name, which a delete must not guess): a full name (which
/// wins), a leading part of a stamp, the six-digit time, or the slug; an old
/// agent's id is its directory's name, a package's its path from the
/// microspace root (the store is the microspace's, packages and all:
/// `conversations::store_in`)
pub fn resolve(convos: &Path, asked: &str) -> Result<String, String> {
    if asked.is_empty() {
        return Err(format!("no conversation {asked:?} here"));
    }
    let store = crate::conversations::store_in(convos);
    let name_of = |path: &Path| {
        if let Some(package) = names::package_of(path) {
            let id = crate::conversations::known_where(convos, |entry| {
                entry.package.is_some() && (entry.path == path || entry.path == package)
            })
            .into_iter()
            .next()
            .map(|entry| entry.id);
            if let Some(id) = id {
                return id;
            }
        }
        path.file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    match store.resolve(asked) {
        Ok(path) => Ok(name_of(&path)),
        Err(Unresolved::NotFound { .. }) => Err(format!("no conversation {asked:?} here")),
        Err(Unresolved::Ambiguous { .. }) => {
            Err(format!("{asked:?} matches more than one conversation"))
        }
    }
}

#[cfg(test)]
mod tests;
