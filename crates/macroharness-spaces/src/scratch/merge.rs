//! The older scratch folders merged into the one `scratch/`, at each start
//! (the suite's design repo's docs/2026-12-02-one-scratch-place-design.md): every
//! folder of the scratch macrospace with a `.microspace/`, other than
//! `scratch/`, is emptied into `scratch/`, then put in the Bin.
//!
//! - **What moves:** each entry of the folder, agent packages included;
//!   never `tmp/` at its top, nor a name starting with `.` at any level
//!   (those go to the Bin with the folder)
//! - **`notes/` and `z_archive/`:** their entries go into `scratch/`'s own
//!   (an archived agent stays archived)
//! - **A name taken:** `-2`, `-3`, ... before the last extension
//!   (`fx-agents-help-2.agent`, `bug-2.md`); a file agent's package moves
//!   with its file, under its new name, and says so (`about`)
//! - **A typed name taken:** a folder agent whose name an agent of
//!   `scratch/` has already has its name cleared (in `agent.json` and its
//!   meta), so no two answer to one name
//! - **Left for the next start:** a folder with a held agent (a session
//!   another harness runs), and one whose old store still holds agents
//!   (MICA moves them into packages when it next opens the folder)
//! - **A source gone** (another harness merging at once) counts as moved;
//!   any other failure stops that folder, and what moved stays moved
//! - **A moved agent resumes from its new place:** MICA sees its root has
//!   changed (`check_root`)

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use microharness_convos::store::{read_agent_json, write_agent_json};
use microharness_convos::{Meta, ARCHIVE_DIR};
use microprotocol::scratch as templates;
use microprotocol_util::locations;

use macroharness_wire::walked;

use super::{held_conversation, move_folder, start, Trasher, FOLDER};
use crate::conversations;

/// what became of one older folder
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// emptied into `scratch/` and put in the Bin
    Merged(Moved),
    /// left for the next start: an agent of it (named) is held
    Held(String),
    /// left: its old store still holds agents
    OldStore,
    /// stopped part way, what moved staying moved: why, and what had moved
    Failed(String, Moved),
}

/// what moved out of one folder
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Moved {
    /// the entries moved (a source already gone counted too)
    pub count: usize,
    /// those moved under a new name: from, to (paths from the folder)
    pub renamed: Vec<(String, String)>,
    /// the agents whose typed names were cleared, by those names
    pub unnamed: Vec<String>,
}

/// one older folder, and what became of it
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Merge {
    pub folder: PathBuf,
    pub outcome: Outcome,
}

impl Merge {
    /// whether anything changed on disk
    pub fn changed(&self) -> bool {
        match &self.outcome {
            Outcome::Merged(_) => true,
            Outcome::Failed(_, moved) => moved.count > 0,
            Outcome::Held(_) | Outcome::OldStore => false,
        }
    }
}

impl fmt::Display for Moved {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} moved", self.count)?;
        for (from, to) in &self.renamed {
            write!(f, "; {from} as {to}")?;
        }
        for name in &self.unnamed {
            write!(f, "; {name:?}'s name cleared, as one in scratch has it")?;
        }
        Ok(())
    }
}

impl fmt::Display for Merge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let folder = self.folder.display();
        match &self.outcome {
            Outcome::Merged(moved) => write!(f, "{folder} merged into {FOLDER}/ ({moved}), and is in the Bin"),
            Outcome::Held(agent) => write!(f, "{folder} left till the next start: its agent {agent} is in use"),
            Outcome::OldStore => write!(f, "{folder} left: its old agent store still holds agents"),
            Outcome::Failed(why, moved) => write!(f, "{folder} not merged ({moved}): {why}"),
        }
    }
}

/// every older folder of the scratch macrospace `scratch` merged into its
/// one `scratch/` (made if need be), the emptied ones put in the Bin by
/// `trasher`; what became of each, oldest first. Nothing when there is none
pub fn merge_older(scratch: &Path, trasher: &mut dyn Trasher) -> Vec<Merge> {
    let scratch = start(scratch);
    let folders = older_folders(&scratch);
    if folders.is_empty() {
        return Vec::new();
    }
    let into = match templates::ensure_microspace(&scratch) {
        Ok(into) => into,
        Err(err) => {
            let why = format!("{FOLDER}/ can't be made: {err}");
            return folders
                .into_iter()
                .map(|folder| Merge {
                    folder,
                    outcome: Outcome::Failed(why.clone(), Moved::default()),
                })
                .collect();
        }
    };
    folders
        .into_iter()
        .map(|folder| {
            let outcome = merge_one(&folder, &into, trasher);
            Merge { folder, outcome }
        })
        .collect()
}

/// the folders of the scratch macrospace with a `.microspace/`, other than
/// `scratch/`, by name
fn older_folders(scratch: &Path) -> Vec<PathBuf> {
    let Ok(entries) = walked::entries(scratch) else {
        return Vec::new();
    };
    let mut folders: Vec<PathBuf> = entries
        .into_iter()
        .filter(|(name, kind)| {
            *kind == walked::Kind::Dir && name != FOLDER && !name.to_string_lossy().starts_with('.')
        })
        .map(|(name, _)| scratch.join(name))
        .filter(|dir| walked::is_dir(&dir.join(locations::DEFAULT_DOTDIR)))
        .collect();
    folders.sort();
    folders
}

/// one older folder merged into `into`
fn merge_one(folder: &Path, into: &Path, trasher: &mut dyn Trasher) -> Outcome {
    if let Some(agent) = held_conversation(folder) {
        return Outcome::Held(agent);
    }
    if !conversations::store(folder).old_paths().is_empty() {
        return Outcome::OldStore;
    }
    let mut moved = Moved::default();
    if let Err(err) = merge_dir(folder, into, Place::Top, &mut moved) {
        return Outcome::Failed(err.to_string(), moved);
    }
    match trasher.trash(folder) {
        Ok(()) => Outcome::Merged(moved),
        // another harness's merge put it in the Bin first
        Err(_) if walked::kind(folder).is_err() => Outcome::Merged(moved),
        Err(why) => Outcome::Failed(format!("emptied, but not in the Bin: {why}"), moved),
    }
}

/// where in the folder a merge is
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    /// its top level
    Top,
    /// its `notes/`
    Notes,
    /// its `z_archive/`: archived agents, which hold no name
    Archive,
}

impl Place {
    fn prefix(self) -> &'static str {
        match self {
            Place::Top => "",
            Place::Notes => "notes/",
            Place::Archive => "z_archive/",
        }
    }
}

/// the entries of `from` moved into `into`
fn merge_dir(from: &Path, into: &Path, place: Place, moved: &mut Moved) -> io::Result<()> {
    let entries = match walked::entries(from) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    };
    let suffix = locations::package_suffix();
    let followers = followers(from, &entries, &suffix);
    for (name, kind) in entries {
        let text = name.to_string_lossy();
        if text.starts_with('.') || (place == Place::Top && text == locations::TMP_DIR) {
            continue;
        }
        if followers.values().any(|package| *package == name) {
            continue; // it moves with its file
        }
        let source = from.join(&name);
        if place == Place::Top && kind == walked::Kind::Dir && (text == "notes" || text == ARCHIVE_DIR) {
            let inner = if text == "notes" { Place::Notes } else { Place::Archive };
            let dest = into.join(&name);
            walked::create_dir_all(&dest)?;
            merge_dir(&source, &dest, inner, moved)?;
            continue;
        }
        let follower = followers.get(&name);
        let target = free_name(into, &name, follower.map(|_| suffix.as_str()));
        let clash = match place {
            Place::Archive => None,
            _ => typed_name_taken(&source, into, &suffix),
        };
        move_entry(&source, &into.join(&target), kind, moved)?;
        if target != name {
            let prefix = place.prefix();
            moved.renamed.push((
                format!("{prefix}{}", name.to_string_lossy()),
                format!("{prefix}{}", target.to_string_lossy()),
            ));
        }
        if let Some(typed) = clash {
            clear_name(&into.join(&target))?;
            moved.unnamed.push(typed);
        }
        if let Some(package) = follower {
            let mut package_target = target.clone();
            package_target.push(&suffix);
            move_entry(&from.join(package), &into.join(&package_target), walked::Kind::Dir, moved)?;
            if target != name {
                set_about(&into.join(&package_target), &target)?;
            }
        }
    }
    Ok(())
}

/// the file agents' packages beside their files in a folder's `entries`:
/// each file's name, to its package's
fn followers(
    dir: &Path,
    entries: &[(OsString, walked::Kind)],
    suffix: &str,
) -> HashMap<OsString, OsString> {
    let names: Vec<&OsString> = entries.iter().map(|(name, _)| name).collect();
    entries
        .iter()
        .filter(|(name, kind)| *kind == walked::Kind::Dir && name.to_string_lossy().ends_with(suffix))
        .filter_map(|(package, _)| {
            let about = OsString::from(read_agent_json(&dir.join(package))?.about?);
            let mut expected = about.clone();
            expected.push(suffix);
            (expected == *package && names.contains(&&about)).then(|| (about, package.clone()))
        })
        .collect()
}

/// `name` in `dir` if it is free, else the first free of `-2`, `-3`, ...
/// before its last extension (a leading dot no extension); with `suffix`,
/// that name with the suffix too must be free (for a file agent's package)
fn free_name(dir: &Path, name: &OsStr, suffix: Option<&str>) -> OsString {
    let taken = |candidate: &OsStr| {
        let with = suffix.map(|suffix| {
            let mut with = candidate.to_os_string();
            with.push(suffix);
            with
        });
        walked::kind(&dir.join(candidate)).is_ok()
            || with.is_some_and(|with| walked::kind(&dir.join(with)).is_ok())
    };
    if !taken(name) {
        return name.to_os_string();
    }
    let text = name.to_string_lossy();
    let (stem, extension) = match text.rfind('.') {
        Some(dot) if dot > 0 => text.split_at(dot),
        _ => (&*text, ""),
    };
    (2..)
        .map(|n| OsString::from(format!("{stem}-{n}{extension}")))
        .find(|candidate| !taken(candidate))
        .expect("a free name")
}

/// a folder agent's package's typed name, when an agent of `into` (the one
/// scratch microspace) answers to it already
fn typed_name_taken(source: &Path, into: &Path, suffix: &str) -> Option<String> {
    if !source.to_string_lossy().ends_with(suffix) {
        return None;
    }
    let agent = read_agent_json(source)?;
    if agent.about.is_some() {
        return None;
    }
    let name = agent.name?;
    conversations::store(into).holder_of_name(&name).map(|_| name)
}

/// a package's typed name cleared: in its `agent.json` and its meta
fn clear_name(package: &Path) -> io::Result<()> {
    if let Some(mut agent) = read_agent_json(package) {
        agent.name = None;
        write_agent_json(package, &agent)?;
    }
    let conversation = locations::package_conversation(package);
    if walked::is_file(&conversation.join("meta.json")) {
        Meta::update(&conversation, |meta| meta.name = None)?;
    }
    Ok(())
}

/// a file agent's package told its file's new name
fn set_about(package: &Path, file: &OsStr) -> io::Result<()> {
    let Some(mut agent) = read_agent_json(package) else {
        return Ok(());
    };
    agent.about = Some(file.to_string_lossy().into_owned());
    write_agent_json(package, &agent)
}

/// one entry moved; a source already gone counts as moved
fn move_entry(from: &Path, to: &Path, kind: walked::Kind, moved: &mut Moved) -> io::Result<()> {
    let done = if kind == walked::Kind::Dir {
        move_folder(from, to)
    } else {
        walked::rename(from, to)
    };
    match done {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound && walked::kind(from).is_err() => {}
        Err(err) => {
            return Err(io::Error::new(
                err.kind(),
                format!("{} not moved: {err}", from.display()),
            ))
        }
    }
    moved.count += 1;
    Ok(())
}

#[cfg(test)]
mod tests;
