//! Declared processes on disk (docs/protocol.md, "Declared processes"): a
//! microspace names the curated scripts the harness keeps running in
//! `.microspace/services.toml` (`services.local.toml` replaces it, as
//! `agents::standing` reads `config.local.toml`; the old
//! `processes.toml` and `processes.local.toml` are read when neither is
//! there, item 231716). The running is
//! `macroharness_sessions::declared`'s.
//!
//! ```toml
//! [[process]]
//! name   = "install-page"
//! title  = "FXIsoscope install page"
//! script = "_ota_server.py"
//! args   = ["build/ota/public", "8791"]
//! ```
//!
//! - **`name`:** letters, digits, `-` and `_`, unique in the file
//! - **`title`:** the row's label in the apps, optional; any text but
//!   control characters, not empty
//! - **`script`:** a bare file name, ending `.py`, found in the microspace's
//!   `reported-scripts.local/`, `reported-scripts/`, `safe-scripts.local/`
//!   or `safe-scripts/` (the first that holds it), then the same four folders
//!   of each level package (`[level] packages`, 122607): only the human's curated,
//!   write-protected scripts run on the host this way
//! - **`args`:** strings, optional
//! - **Anything else is refused,** with its reason, and the rest still run

use std::path::{Path, PathBuf};

use microprotocol_util::locations::DEFAULT_DOTDIR;

/// the declaration's file in a microspace's `.microspace/`
pub const FILE: &str = "services.toml";
/// this machine's own, which replaces `FILE` when it reads
pub const LOCAL_FILE: &str = "services.local.toml";
/// the old names, read only when neither of the new ones reads (231716)
pub const OLD_FILE: &str = "processes.toml";
pub const OLD_LOCAL_FILE: &str = "processes.local.toml";

/// the curated folders a declared script may come from, first match wins
const FOLDERS: [&str; 4] = [
    "reported-scripts.local",
    "reported-scripts",
    "safe-scripts.local",
    "safe-scripts",
];

/// a declared process that may run
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Declared {
    pub name: String,
    /// its label in the apps, when the file gives one
    pub title: Option<String>,
    /// the script, absolute, in a curated folder
    pub script: PathBuf,
    pub args: Vec<String>,
    /// whether it runs inside the microspace's sandbox, started through the toolbox (default: on the host)
    pub sandboxed: bool,
}

/// a declared process that may not run, and why
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    /// its `name` as written (empty when it has none)
    pub name: String,
    /// its `script` as written (empty when it has none)
    pub script: String,
    pub reason: String,
}

/// a microspace's declaration, read
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Read {
    pub declared: Vec<Declared>,
    pub refused: Vec<Refused>,
    /// a file that exists but won't parse, and why (it is skipped)
    pub unreadable: Vec<(PathBuf, String)>,
    /// a word on the old names (231716): an old file read, to be renamed,
    /// or one left unread beside a services file; the hub logs each
    pub old_names: Vec<String>,
}

/// read a microspace's declared processes: the first of
/// `services.local.toml`, `services.toml`, `processes.local.toml` and
/// `processes.toml` that exists and parses; none when none does
pub fn read(microspace: &Path) -> Read {
    read_with_packages(microspace, &[])
}

/// the level package folders (`[level] packages`) of a microspace, the
/// microspace's own first, then the macrospace's, then the user's
pub fn package_folders(user_config: &Path, macrospace: Option<&Path>, microspace: &Path) -> Result<Vec<PathBuf>, String> {
    let macro_config = macrospace.map(|root| root.join(".macrospace"));
    let packages = microprotocol_sandbox::config_tiers::level_packages(user_config, macro_config.as_deref(), &microspace.join(DEFAULT_DOTDIR))?;
    Ok(packages.microspace.into_iter().chain(packages.macrospace).chain(packages.user).collect())
}

/// [`read`], a script also found in the `packages` folders when the
/// microspace's own don't hold it
pub fn read_with_packages(microspace: &Path, packages: &[PathBuf]) -> Read {
    let dot = microspace.join(DEFAULT_DOTDIR);
    let mut out = Read::default();
    for file in [LOCAL_FILE, FILE, OLD_LOCAL_FILE, OLD_FILE] {
        let path = dot.join(file);
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        match text.parse::<toml::Table>() {
            Ok(table) => {
                take(&dot, packages, &table, &mut out);
                out.old_names = old_names(&dot, file);
                return out;
            }
            Err(error) => {
                let why = error.to_string().lines().next().unwrap_or_default().to_owned();
                out.unreadable.push((path, why));
            }
        }
    }
    out
}

/// what to say of the old names, `file` being the one read
fn old_names(dot: &Path, file: &str) -> Vec<String> {
    let renamed = [(OLD_LOCAL_FILE, LOCAL_FILE), (OLD_FILE, FILE)];
    if let Some((_, new)) = renamed.iter().find(|(old, _)| *old == file) {
        return vec![format!("read the old `{file}`: rename it `{new}`")];
    }
    [OLD_LOCAL_FILE, OLD_FILE]
        .iter()
        .filter(|old| dot.join(old).is_file())
        .map(|old| format!("`{old}` ignored: `{file}` is read"))
        .collect()
}

/// each `[[process]]` of a parsed file, declared or refused
fn take(dot: &Path, packages: &[PathBuf], table: &toml::Table, out: &mut Read) {
    let Some(list) = table.get("process") else {
        return;
    };
    let Some(list) = list.as_array() else {
        out.refused.push(Refused {
            name: String::new(),
            script: String::new(),
            reason: "`process` isn't a list of tables ([[process]])".into(),
        });
        return;
    };
    for entry in list {
        let text = |key: &str| {
            entry
                .get(key)
                .and_then(toml::Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        let (name, script) = (text("name"), text("script"));
        let checked = check(dot, packages, entry, &name, &script, &out.declared);
        match checked {
            Ok(declared) => out.declared.push(declared),
            Err(reason) => out.refused.push(Refused {
                name,
                script,
                reason,
            }),
        }
    }
}

fn check(
    dot: &Path,
    packages: &[PathBuf],
    entry: &toml::Value,
    name: &str,
    script: &str,
    taken: &[Declared],
) -> Result<Declared, String> {
    let Some(table) = entry.as_table() else {
        return Err("an entry that isn't a table".into());
    };
    if let Some(key) = table
        .keys()
        .find(|key| !matches!(key.as_str(), "name" | "title" | "script" | "args" | "sandboxed"))
    {
        return Err(format!("an unknown key `{key}`"));
    }
    if !valid_name(name) {
        return Err("`name` must be letters, digits, `-` and `_`".into());
    }
    if taken.iter().any(|other| other.name == name) {
        return Err(format!("a second process named `{name}`"));
    }
    let title = match table.get("title") {
        None => None,
        Some(value) => Some(
            value
                .as_str()
                .filter(|title| !title.trim().is_empty())
                .filter(|title| !title.chars().any(char::is_control))
                .ok_or("`title` must be text, not empty, with no control characters")?
                .to_owned(),
        ),
    };
    let args = match table.get("args") {
        None => Vec::new(),
        Some(value) => strings(value).ok_or("`args` must be a list of strings")?,
    };
    let sandboxed = match table.get("sandboxed") {
        None => false,
        Some(value) => value.as_bool().ok_or("`sandboxed` must be true or false")?,
    };
    if script.is_empty() || script.contains('/') || script.starts_with('.') {
        return Err("`script` must be a bare file name".into());
    }
    if Path::new(script).extension().and_then(|ext| ext.to_str()) != Some("py") {
        return Err("only a Python script (`.py`) may be declared".into());
    }
    let found = std::iter::once(dot)
        .chain(packages.iter().map(PathBuf::as_path))
        .flat_map(|base| FOLDERS.iter().map(move |folder| base.join(folder).join(script)))
        .find(|path| path.is_file())
        .ok_or("`script` isn't in the reported or safe scripts of the microspace or its packages")?;
    Ok(Declared {
        name: name.into(),
        title,
        script: found,
        args,
        sandboxed,
    })
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn strings(value: &toml::Value) -> Option<Vec<String>> {
    value
        .as_array()?
        .iter()
        .map(|item| item.as_str().map(str::to_owned))
        .collect()
}

#[cfg(test)]
mod tests;
