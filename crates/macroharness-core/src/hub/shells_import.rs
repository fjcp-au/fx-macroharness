//! The running shells an older harness kept in its book (each remembered
//! agent's `shells`, in `harness.local.json`), moved once into the agents'
//! packages (122005: the toolbox holds them now)
//!
//! - **When:** at start, in `resume_begin`, after the book's microspaces
//!   move to packages and before the queue reads the packages' shells; so
//!   before any agent starts and its toolbox reruns them
//! - **How:** each agent's shells written to a temporary
//!   `shells.<stamp>.import` in its microspace's `.microspace/`, given to
//!   `fx-microtoolbox shells import --package P --file F`, then removed; the
//!   toolbox skips a label the package holds already, so one tried again is
//!   harmless, and a file a harness stopped mid-way left is swept
//! - **Done:** the book's shells cleared, and a `harness` `chore` entry
//!   (`shells-migration`, ok)
//! - **No package** (its microspace or its conversation not found): the
//!   shells are dropped from the book, with a `harness` `shells-dropped`
//!   entry naming them and the chore's entry, not ok
//! - **A failed import** keeps them in the book, so the next start tries
//!   again (the chore's entry, not ok)

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use macroharness_spaces::conversations;
use microprotocol::audit::EVENT_SHELLS_DROPPED;
use microprotocol::resume::RememberedShell;
use microprotocol::shell_link::{ResumeShell, ShellsFile, FILE_VERSION};

use super::Hub;

/// the chore's name in the audit trail
const CHORE: &str = "shells-migration";

/// the start of a temporary import file's name
const PREFIX: &str = "shells.";

/// the end of a temporary import file's name
const SUFFIX: &str = ".import";

/// an agent the book still holds shells for: its microspace, its stamp and
/// the shells
type Owed = (String, String, Vec<RememberedShell>);

/// removes the temporary import files a harness stopped mid-migration left in `config`
fn sweep(config: &Path) {
    let Ok(entries) = std::fs::read_dir(config) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(PREFIX) && name.ends_with(SUFFIX) {
            if let Err(err) = std::fs::remove_file(entry.path()) {
                tracing::warn!("can't remove {name}: {err}");
            }
        }
    }
}

/// the import file's text: the package's own format (`shells.json`)
fn file_text(shells: &[RememberedShell]) -> String {
    let file = ShellsFile {
        version: FILE_VERSION,
        shells: shells
            .iter()
            .map(|shell| ResumeShell {
                label: shell.label.clone(),
                cwd: shell.cwd.clone(),
                command: shell.command.clone(),
            })
            .collect(),
    };
    serde_json::to_string(&file).unwrap_or_else(|_| "[]".into())
}

impl Hub {
    /// the book's shells moved into the packages, `dirs` holding each
    /// microspace of the book found (by the book's name for it)
    pub(super) fn shells_import(&mut self, dirs: &BTreeMap<String, PathBuf>) {
        for dir in dirs.values() {
            sweep(&dir.join(".microspace"));
        }
        let owed: Vec<Owed> = self
            .remembered
            .agents
            .iter()
            .filter(|entry| !entry.shells.is_empty())
            .map(|entry| (entry.microspace.clone(), entry.stamp.clone(), entry.shells.clone()))
            .collect();
        let mut done = BTreeSet::new();
        for (space, stamp, shells) in owed {
            if self.shells_import_one(dirs.get(&space), &space, &stamp, &shells) {
                done.insert((space, stamp));
            }
        }
        if done.is_empty() {
            return;
        }
        self.book_edit(|book| {
            for entry in book.iter_mut() {
                if done.contains(&(entry.microspace.clone(), entry.stamp.clone())) {
                    entry.shells.clear();
                }
            }
        });
    }

    /// one agent's shells to its package: whether the book is done with
    /// them (imported, or dropped for want of a package)
    fn shells_import_one(
        &mut self,
        dir: Option<&PathBuf>,
        space: &str,
        stamp: &str,
        shells: &[RememberedShell],
    ) -> bool {
        let package = dir.and_then(|dir| {
            conversations::package_of(dir, stamp).map(|package| (dir, dir.join(package)))
        });
        let Some((dir, package)) = package else {
            let detail = format!("the shells of agent {stamp} in {space} were dropped: it has no package");
            tracing::warn!("{detail}");
            self.audit_shells(EVENT_SHELLS_DROPPED, stamp, shells);
            self.audit_chore(CHORE, false, &detail);
            return true;
        };
        let file = dir.join(".microspace").join(format!("{PREFIX}{stamp}{SUFFIX}"));
        if let Err(err) = std::fs::write(&file, file_text(shells)) {
            let detail = format!("agent {stamp} in {space}: {}: {err}", file.display());
            tracing::warn!("shells import: {detail}");
            self.audit_chore(CHORE, false, &detail);
            return false;
        }
        let args = vec![
            "import".to_owned(),
            "--package".to_owned(),
            package.display().to_string(),
            "--file".to_owned(),
            file.display().to_string(),
        ];
        let toolbox = self.settings.toolbox.clone();
        let ran = self.shells_command.run(&toolbox, &args);
        let _ = std::fs::remove_file(&file);
        match ran {
            Ok(said) => {
                let detail = format!("agent {stamp} in {space}: {said}");
                self.audit_chore(CHORE, true, &detail);
                true
            }
            Err(why) => {
                let detail = format!("agent {stamp} in {space}: {why}");
                tracing::warn!("shells import: {detail}");
                self.audit_chore(CHORE, false, &detail);
                false
            }
        }
    }
}

/// a toolbox's `shells` as a test sees it: each call's arguments and its
/// file's text, recorded; an `import` adds the file's shells to the
/// package's `shells.json`, as the toolbox would; every call fails once
/// the test says
#[cfg(test)]
#[derive(Clone, Default)]
pub struct FakeShells(pub std::sync::Arc<std::sync::Mutex<FakeShellsState>>);

#[cfg(test)]
#[derive(Default)]
pub struct FakeShellsState {
    /// each call: its arguments, and its file's text
    pub calls: Vec<(Vec<String>, Option<String>)>,
    /// every call fails, with this
    pub fail: Option<String>,
}

#[cfg(test)]
impl FakeShells {
    /// the calls so far
    pub fn calls(&self) -> Vec<(Vec<String>, Option<String>)> {
        self.0.lock().unwrap().calls.clone()
    }

    /// every call fails from now, with `why`
    pub fn fail(&self, why: &str) {
        self.0.lock().unwrap().fail = Some(why.to_owned());
    }
}

#[cfg(test)]
impl super::schedules::ToolboxRun for FakeShells {
    fn run(&mut self, _toolbox: &str, args: &[String]) -> Result<String, String> {
        let after = |flag: &str| {
            let at = args.iter().position(|arg| arg == flag)?;
            args.get(at + 1).cloned()
        };
        let mut state = self.0.lock().unwrap();
        let text = after("--file").and_then(|file| std::fs::read_to_string(file).ok());
        state.calls.push((args.to_vec(), text.clone()));
        if let Some(why) = &state.fail {
            return Err(why.clone());
        }
        let (Some(package), Some(text)) = (after("--package"), text) else {
            return Err("import needs --package and a --file".into());
        };
        let given: ShellsFile = serde_json::from_str(&text).map_err(|err| err.to_string())?;
        let path = Path::new(&package).join(microprotocol::shell_link::SHELLS_FILE);
        let mut kept: ShellsFile = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        kept.version = FILE_VERSION;
        for shell in given.shells {
            if !kept.shells.iter().any(|was| was.label == shell.label) {
                kept.shells.push(shell);
            }
        }
        let text = serde_json::to_string(&kept).unwrap();
        std::fs::write(&path, text).map_err(|err| err.to_string())?;
        Ok("imported".into())
    }
}
