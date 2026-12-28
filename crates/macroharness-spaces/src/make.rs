//! Making a folder a microspace (`make-microspace`): every check first, so
//! nothing runs if anything would fail, then the two inits, each owning its
//! own files, run in the folder off the hub's thread:
//!
//! - `fx-microharness --init microspace`: the `.microspace/` (skipped for a
//!   microspace whose microbox step failed before)
//! - `fx-macromail init --microbox . --address CODE`: the microbox, its
//!   `.microspace/mail/` (a microspace has mail when that is a folder)
//!
//! The folder must be one the walk would list once it is a microspace: in
//! the macrospace, not the root, a real folder all the way down (no
//! symlink, nothing excluded), not inside a microspace, holding none, and
//! not one already. The address is fx-macromail's rule: lowercased, then
//! letters and digits only (`a-z`, `0-9`); by default the folder's name,
//! lowercased, with everything else dropped. It must be free in the
//! macrospace (`fx-macromail addresses`), which `init` checks again.
//!
//! `folders` (`list-folders`) lists a folder's subfolders with the same
//! checks, each marked whether a make would take it, for a client browsing
//! for one (a phone, which can't open the Mac's folder picker).

use std::ffi::CString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;

use microprotocol_util::workdir;

use crate::microspaces;
use macroharness_wire::walked::{self, Kind};
use macroharness_wire::wire::FolderInfo;

/// a folder to make a microspace, checked
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// its location, normalised
    pub location: String,
    pub dir: PathBuf,
    /// the microbox's address
    pub address: String,
    /// the `.microspace/` is still to make (false: a microspace whose
    /// microbox step failed before)
    pub microspace: bool,
}

/// why it couldn't be made, and whether the folder changed all the same
/// (its `.microspace/` made, its microbox not)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub message: String,
    pub changed: bool,
}

impl Failure {
    fn before(message: String) -> Self {
        Self {
            message,
            changed: false,
        }
    }
}

/// the address the microbox gets: `given`, lowercased, or the folder's
/// `name` with all but letters and digits dropped
pub fn address(given: Option<&str>, name: &str) -> Result<String, String> {
    let ok = |text: &str| {
        !text.is_empty()
            && text
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    };
    match given {
        Some(given) => {
            let address = given.to_lowercase();
            if ok(&address) {
                Ok(address)
            } else {
                Err(format!(
                    "the address {given:?} isn't one: an address is letters and digits only"
                ))
            }
        }
        None => {
            let address: String = name
                .to_lowercase()
                .chars()
                .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
                .collect();
            if address.is_empty() {
                Err(format!(
                    "the name {name:?} has no letters or digits to make an address of: give one"
                ))
            } else {
                Ok(address)
            }
        }
    }
}

/// the folder at `location` in the macrospace at `root`, checked: what to
/// make, or why it can't be (the user's config at `user_config`, for the
/// walk's `exclude`)
pub fn plan(
    root: &Path,
    user_config: &Path,
    location: &str,
    given: Option<&str>,
) -> Result<Plan, String> {
    let exclude = microspaces::patterns(root, user_config);
    let reached = reach(root, location, &exclude)?;
    let normal = reached.location;
    if normal == workdir::ROOT {
        return Err("the macrospace root can't be a microspace".into());
    }
    if let Some(holder) = reached.inside {
        return Err(inside(&normal, &holder));
    }
    let has_microspace = state(&reached.dir, &normal, &exclude)?;
    let name = normal.rsplit('/').next().expect("not empty");
    let address = address(given, name)?;
    Ok(Plan {
        address,
        location: normal,
        dir: reached.dir,
        microspace: !has_microspace,
    })
}

/// a folder of the macrospace, reached from the root
struct Reached {
    /// its location, normalised (`.`: the root)
    location: String,
    dir: PathBuf,
    /// the microspace it is inside, if any (an ancestor, not itself)
    inside: Option<String>,
}

/// the folder at `location`, every step of the way a real folder the walk
/// would enter: within the macrospace, existing, no symlink, nothing excluded
fn reach(root: &Path, location: &str, exclude: &[CString]) -> Result<Reached, String> {
    let normal = workdir::normalise(location)
        .ok_or_else(|| format!("location {location:?} is not a folder within the macrospace"))?;
    let mut dir = root.to_path_buf();
    let mut inside = None;
    if normal == workdir::ROOT {
        return Ok(Reached {
            location: normal,
            dir,
            inside,
        });
    }
    let mut walked = String::new();
    let parts: Vec<&str> = normal.split('/').collect();
    for (at, &name) in parts.iter().enumerate() {
        dir.push(name);
        if !walked.is_empty() {
            walked.push('/');
        }
        walked.push_str(name);
        if microspaces::excluded(name, exclude) {
            return Err(format!(
                "{walked} is excluded from the macrospace (its `exclude` patterns), so it would never be listed"
            ));
        }
        match walked::kind(&dir) {
            Err(_) => return Err(format!("{walked} doesn't exist")),
            Ok(Kind::Link) => return Err(format!("{walked} is a symlink: name the folder itself")),
            Ok(Kind::Dir) => {}
            Ok(_) => return Err(format!("{walked} isn't a folder")),
        }
        if inside.is_none()
            && at + 1 < parts.len()
            && microspaces::is_real_dir(&dir.join(".microspace"))
        {
            inside = Some(walked.clone());
        }
    }
    Ok(Reached {
        location: normal,
        dir,
        inside,
    })
}

fn inside(location: &str, holder: &str) -> String {
    format!("{location} is inside the microspace {holder}: a microspace holds no other")
}

/// the folder `dir` itself (at `location`, inside no microspace) as
/// `make-microspace` takes it: whether it has its `.microspace/` already
/// (half made), or why it can't be made one
fn state(dir: &Path, location: &str, exclude: &[CString]) -> Result<bool, String> {
    let microspace = dir.join(".microspace");
    let has_microspace = microspaces::is_real_dir(&microspace);
    if !has_microspace && walked::kind(&microspace).is_ok() {
        return Err(format!("{location} has a .microspace that isn't a folder"));
    }
    if has_microspace {
        return if has_mail(dir) {
            Err(format!("{location} is a microspace already"))
        } else {
            Ok(true)
        };
    }
    match microspaces::find_under(dir, location, exclude).first() {
        Some(held) => Err(format!(
            "{location} holds the microspace {}: a microspace holds no other",
            held.location
        )),
        None => Ok(false),
    }
}

/// whether the microspace at `dir` has mail: its `.microspace/mail/` is a
/// folder (fx-macromail 2)
pub fn has_mail(dir: &Path) -> bool {
    walked::is_dir(&dir.join(".microspace").join("mail"))
}

/// the subfolders of the folder at `location`, as `list-folders` gives
/// them: its location (normalised) and each real subfolder the walk would
/// enter (no symlink, nothing excluded, no dot-folder), in walk order,
/// marked whether `make-microspace` would take it
pub fn folders(
    root: &Path,
    user_config: &Path,
    location: &str,
) -> Result<(String, Vec<FolderInfo>), String> {
    let exclude = microspaces::patterns(root, user_config);
    let reached = reach(root, location, &exclude)?;
    let here = reached.location;
    // a microspace's subfolders are inside it, as is everything below one
    let holder = reached.inside.or_else(|| {
        (here != workdir::ROOT && microspaces::is_real_dir(&reached.dir.join(".microspace")))
            .then(|| here.clone())
    });
    let entries = walked::entries(&reached.dir).map_err(|err| format!("can't read {here}: {err}"))?;
    let mut names: Vec<String> = entries
        .into_iter()
        // the entry's own type: a symlink is a symlink, not what it points at
        .filter(|(_, kind)| *kind == Kind::Dir)
        .filter_map(|(name, _)| name.into_string().ok())
        .filter(|name| !name.starts_with('.') && !microspaces::excluded(name, &exclude))
        .collect();
    // code-point order, as the walk
    names.sort();
    let infos = names
        .into_iter()
        .map(|name| {
            let child = if here == workdir::ROOT {
                name.clone()
            } else {
                format!("{here}/{name}")
            };
            let verdict = match &holder {
                Some(holder) => Err(inside(&child, holder)),
                None => state(&reached.dir.join(&name), &child, &exclude),
            };
            FolderInfo {
                eligible: verdict.is_ok(),
                reason: verdict.err(),
                name,
                location: child,
            }
        })
        .collect();
    Ok((here, infos))
}

/// called once a make is over
pub type MakeDone = Box<dyn FnOnce(Result<(), Failure>) + Send>;

/// runs the inits for a plan (a seam, for the tests)
pub trait Maker: Send {
    /// make it, off the caller's thread, then call `done`
    fn make(&mut self, plan: Plan, done: MakeDone);
}

/// the real inits: `fx-microharness` and `fx-macromail`, as named, for the
/// macrospace at `root`
pub struct CommandMaker {
    pub mica: String,
    pub macromail: String,
    pub root: PathBuf,
}

impl Maker for CommandMaker {
    fn make(&mut self, plan: Plan, done: MakeDone) {
        let (mica, macromail, root) =
            (self.mica.clone(), self.macromail.clone(), self.root.clone());
        thread::spawn(move || done(run(&mica, &macromail, &root, &plan)));
    }
}

/// the address is free, then `--init microspace` (unless it is one
/// already), then the microbox
pub fn run(mica: &str, macromail: &str, root: &Path, plan: &Plan) -> Result<(), Failure> {
    let listed = command(macromail, ["addresses", "--root"], root)
        .arg(root)
        .output()
        .map_err(|err| Failure::before(format!("can't run {macromail}: {err}")))?;
    if !listed.status.success() {
        return Err(Failure::before(failed(macromail, "addresses", &listed)));
    }
    let used = String::from_utf8_lossy(&listed.stdout)
        .lines()
        .find_map(|line| {
            let (address, path) = line.trim().split_once(char::is_whitespace)?;
            (address == plan.address).then(|| path.trim().to_owned())
        });
    if let Some(path) = used {
        return Err(Failure::before(format!(
            "the address {} is taken already, by {path}: give another",
            plan.address
        )));
    }
    if plan.microspace {
        let init = command(mica, ["--init", "microspace"], &plan.dir)
            .output()
            .map_err(|err| Failure::before(format!("can't run {mica}: {err}")))?;
        if !init.status.success() {
            return Err(Failure::before(failed(mica, "--init microspace", &init)));
        }
    }
    let half = |message: String| {
        Failure {
        message: format!(
            "{} is a microspace, but its microbox wasn't made: {message}; make-microspace again makes the microbox alone",
            plan.location
        ),
        changed: true,
    }
    };
    let init = command(
        macromail,
        ["init", "--microbox", ".", "--address", &plan.address],
        &plan.dir,
    )
    .output()
    .map_err(|err| half(format!("can't run {macromail}: {err}")))?;
    if !init.status.success() {
        return Err(half(failed(macromail, "init", &init)));
    }
    Ok(())
}

fn command<'a>(program: &str, args: impl IntoIterator<Item = &'a str>, dir: &Path) -> Command {
    let mut command = Command::new(program);
    command.args(args).current_dir(dir).stdin(Stdio::null());
    command
}

fn failed(program: &str, what: &str, output: &std::process::Output) -> String {
    let said = String::from_utf8_lossy(&output.stderr);
    let said = said.trim();
    let said = if said.is_empty() {
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    } else {
        said.to_owned()
    };
    format!("{program} {what} failed ({}): {said}", output.status)
}

#[cfg(test)]
mod tests;
