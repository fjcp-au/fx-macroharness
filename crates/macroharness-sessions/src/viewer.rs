//! Viewer sessions: a read-only view of one file, for the human. The
//! open-file-viewer process (`fx-microtoolbox --open-file-viewer`) reads the file under
//! the `[toolbox]` rules of its microspace's config chain (every tier, loaded
//! by the toolbox, not here), watches it and sends it again when it
//! changes; the harness relays its frames to the watchers and theirs to it
//! (fx-microprotocol's docs/viewer-protocol.md), and keeps no copy of the
//! content.
//!
//! - **Where:** the file is in a microspace (one under the root, or a listed
//!   folder); the process runs at that microspace's root, and the session's
//!   location is the file's folder
//! - **Tags:** a watcher's frame goes up with a tag of the harness's own
//!   (the watcher's client id, then the watcher's tag if it gave one); the
//!   answers echo it, so they go to that watcher alone, its own tag restored.
//!   A frame down with no tag is for every watcher
//! - **State:** the last `viewer-state` is kept for the summary, nothing else
//! - **Remembered:** the open viewers' and editors' paths are kept in the
//!   macrospace's `.macrospace/harness.local.json` (`Remembered`), so a
//!   harness starting there opens them again
//! - **Shared with editors:** the file a start names, its microspace, and
//!   the tags (`editor` uses them too)

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use macroharness_process::Launch;
use macroharness_wire::kind::{Catchup, ClientId, Delivery, Forward, Outcome, Route, Runtime};
use macroharness_wire::walked;

/// the kind's name on the wire
pub const KIND: &str = microprotocol::viewer::KIND;

/// the frames a watcher may send up: there is none that writes or closes
///
/// copies microprotocol's `viewer::INPUT_TYPES` until this repo's pin reaches the release that has
/// it, and then reads it
const INPUT_TYPES: &[&str] = &[
    "viewer-resource-request",
    "viewer-refresh",
    "viewer-link-request",
];

/// the file a viewer start names
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct StartOptions {
    /// relative to the start's location, `/`-separated
    path: String,
}

/// the file a start payload (of a viewer or editor: `kind`) names under `dir`, as its real path (its
/// folder walked, no link followed, so one file is always one path): refused
/// when the path is absolute or climbs out, its folder doesn't exist or is
/// reached through a link, or it is a folder itself. The file needn't exist:
/// the process says `missing`
pub fn file(kind: &str, dir: &Path, payload: &Value) -> Result<PathBuf, String> {
    let options: StartOptions = serde_json::from_value(payload.clone())
        .map_err(|err| format!("bad {kind} start payload: {err}"))?;
    let path = options.path;
    let relative = microprotocol_util::workdir::normalise(&path)
        .filter(|normal| normal != microprotocol_util::workdir::ROOT)
        .ok_or_else(|| format!("path {path:?} is not a file within the location"))?;
    let given = dir.join(relative);
    let (Some(folder), Some(name)) = (given.parent(), given.file_name()) else {
        return Err(format!("path {path:?} is not a file within the location"));
    };
    let folder = walked::real(folder).map_err(|err| match walked::link_refused(&err) {
        Some(link) => format!(
            "path {path:?}: its folder: {} is a link (to {})",
            link.path.display(),
            link.target.display()
        ),
        None => format!("path {path:?}: its folder: {err}"),
    })?;
    let real = folder.join(name);
    if walked::is_dir(&real) {
        return Err(format!("path {path:?} is a folder, not a file"));
    }
    Ok(real)
}

/// `path` under `folder`, `/`-separated; `None` when it isn't under it, is
/// the folder itself, or isn't UTF-8
pub fn relative(folder: &Path, path: &Path) -> Option<String> {
    let parts: Vec<&str> = path
        .strip_prefix(folder)
        .ok()?
        .iter()
        .map(|part| part.to_str())
        .collect::<Option<_>>()?;
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// the outermost folder under `root` that holds `file` and is a microspace
/// (it has a `.microspace/`), as the walk of the root finds them; both paths
/// real. `None`: the file is outside every microspace
pub fn microspace_of(root: &Path, file: &Path) -> Option<PathBuf> {
    let inside = file.parent()?.strip_prefix(root).ok()?;
    let mut dir = root.to_path_buf();
    for part in inside {
        dir.push(part);
        if walked::is_dir(&dir.join(".microspace")) {
            return Some(dir);
        }
    }
    None
}

/// how to run the open-file-viewer process for `path` (relative to
/// `microspace`, its root, where it runs)
pub fn launch(microspace: &Path, path: &str, toolbox: &str, level: &str) -> Launch {
    toolbox_launch("--open-file-viewer", microspace, path, toolbox, level)
}

/// the toolbox's `flag` process for `path` (relative to `microspace`, its
/// root, where it runs), logging at the harness's own `level` (070947)
pub(crate) fn toolbox_launch(
    flag: &str,
    microspace: &Path,
    path: &str,
    toolbox: &str,
    level: &str,
) -> Launch {
    Launch {
        program: toolbox.into(),
        args: vec![
            flag.into(),
            path.into(),
            "--microspace".into(),
            microspace.display().to_string(),
        ],
        dir: microspace.into(),
        env: vec![("FX_LOG_LEVEL".into(), level.into())],
        pty: None,
    }
}

/// a line of a viewer's or editor's log (`<time> <level> pid <pid>
/// [agent <address>] <target>: <text>`): its level and its text, from the
/// target on (the level as its word). `None`: not a log line (a panic, a sandbox message)
pub fn parse_log_line(line: &str) -> Option<(&str, &str)> {
    let mut words = line.splitn(3, ' ');
    let (_time, level, rest) = (words.next()?, words.next()?, words.next()?);
    if !matches!(
        level,
        "trace" | "debug" | "info" | "warning" | "error" | "critical"
    ) {
        return None;
    }
    let rest = rest.strip_prefix("pid ")?;
    let (pid, rest) = rest.split_once(' ')?;
    pid.parse::<u32>().ok()?;
    let rest = match rest.strip_prefix("agent ") {
        Some(after) => after.split_once(' ')?.1,
        None => rest,
    };
    rest.contains(": ").then_some((level, rest))
}

/// a viewer session's runtime: the file it shows, and its last state
#[derive(Debug)]
pub struct Viewer {
    /// the file, relative to its microspace's root
    path: String,
    /// its microspace's location
    microspace: String,
    /// the last `viewer-state`'s state (`None`: the process hasn't said)
    state: Option<String>,
}

impl Viewer {
    pub fn new(path: impl Into<String>, microspace: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            microspace: microspace.into(),
            state: None,
        }
    }
}

/// the tag a watcher's frame goes up with: its client id, then its own tag
pub(crate) fn tag_up(from: ClientId, own: Option<&str>) -> String {
    match own {
        Some(own) => format!("{from}/{own}"),
        None => from.to_string(),
    }
}

/// a tag coming down, if it is one of the harness's: the watcher it names,
/// and that watcher's own tag
pub(crate) fn tag_down(tag: &str) -> Option<(ClientId, Option<&str>)> {
    let (watcher, own) = match tag.split_once('/') {
        Some((watcher, own)) => (watcher, Some(own)),
        None => (tag, None),
    };
    Some((watcher.parse().ok()?, own))
}

impl Runtime for Viewer {
    fn output(&mut self, mut payload: Value) -> Outcome {
        if payload.get("type").and_then(Value::as_str) == Some("viewer-state") {
            if let Some(state) = payload.get("state").and_then(Value::as_str) {
                self.state = Some(state.into());
            }
        }
        let tagged = payload
            .get("tag")
            .and_then(Value::as_str)
            .and_then(tag_down)
            .map(|(watcher, own)| (watcher, own.map(str::to_owned)));
        let to = match tagged {
            Some((watcher, own)) => {
                if let Value::Object(fields) = &mut payload {
                    match own {
                        Some(own) => fields.insert("tag".into(), own.into()),
                        None => fields.remove("tag"),
                    };
                }
                Route::Only(watcher)
            }
            None => Route::All,
        };
        Outcome {
            deliveries: vec![Delivery { to, payload }],
            to_instance: vec![],
        }
    }

    fn input(&mut self, from: ClientId, payload: &Value) -> Result<Forward, String> {
        let kind = payload.get("type").and_then(Value::as_str);
        if !kind.is_some_and(|kind| INPUT_TYPES.contains(&kind)) {
            return Err(format!(
                "a viewer's input is {}: nothing writes the file, and only `stop` closes it",
                INPUT_TYPES.join(" or ")
            ));
        }
        let own = match payload.get("tag") {
            None | Some(Value::Null) => None,
            Some(Value::String(own)) => Some(own.as_str()),
            Some(_) => return Err("a viewer frame's `tag` is a string".into()),
        };
        let mut line = payload.clone();
        line["tag"] = tag_up(from, own).into();
        Ok(Forward {
            line: Some(line.to_string()),
            resolved: None,
            deliveries: vec![],
        })
    }

    /// nothing: the harness keeps no copy, so a late watcher asks
    /// (`viewer-refresh`)
    fn attached(&mut self, _watcher: ClientId) -> Catchup {
        Catchup::default()
    }

    fn detached(&mut self, _watcher: ClientId) -> Vec<String> {
        vec![]
    }

    fn moved(&mut self, path: &str) {
        self.path = path.into();
        self.state = None;
    }

    /// the file (relative to its microspace's root), its microspace's
    /// location, and the state once the process has said it
    fn summary(&self) -> Option<Value> {
        let mut summary = json!({"path": self.path, "microspace": self.microspace});
        if let Some(state) = &self.state {
            summary["state"] = state.as_str().into();
        }
        Some(summary)
    }
}

/// what a macrospace's harness remembers between harnesses: the open
/// viewers and editors, and the agents to resume; state, not config,
/// beside the `config.local.toml`; never a credential (those are in
/// [`crate::secrets`])
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Remembered {
    /// each viewer's file, relative to the macrospace root
    #[serde(default)]
    pub viewers: Vec<String>,
    /// each editor's file, relative to the macrospace root
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub editors: Vec<String>,
    /// the agents running, as the harness last knew them: what a relaunch
    /// resumes (`hub::resuming`); a shutdown leaves it as it was
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<microprotocol::resume::RememberedAgent>,
    /// the agents marked to stop after their turn, or stopped so
    /// (`hub::stopping`): the mark outlives a relaunch
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stops: Vec<RememberedStop>,
    /// each agent's last end, and how many times mail started it after
    /// it failed (`hub::ends`): what an off agent's row says after a
    /// relaunch
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ends: Vec<RememberedEnd>,
    /// the last time the harness was known to run (an aware local time,
    /// `2026-12-02 11:05:00+11:00`), stamped each minute
    /// (`hub::resuming`): a relaunch's age hold reads how long it was down
    /// from it (fx-microprotocol's docs/resume-queue.md, "Running shells")
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alive: Option<String>,
}

/// an agent's stop mark, as the state file keeps it
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RememberedStop {
    /// the agent's microspace, as the hub locates it
    pub microspace: String,
    /// the agent's start stamp
    pub stamp: String,
    /// the mark: its state, who set it and when
    pub stop: microprotocol::agents::Stop,
}

/// how an agent's last session ended by itself
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum End {
    /// with code 0
    Exited,
    /// with another code, or by a signal
    Failed,
}

/// an agent's last end and its fail count, as the state file keeps them
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RememberedEnd {
    /// the agent's microspace, as the hub locates it
    pub microspace: String,
    /// the agent's start stamp
    pub stamp: String,
    /// its last session's end; none once a start cleared it
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<End>,
    /// the starts for mail after a failure, in a row
    #[serde(default, skip_serializing_if = "is_zero")]
    pub fails: u32,
}

fn is_zero(count: &u32) -> bool {
    *count == 0
}

impl Remembered {
    /// the state file of the macrospace at `root`
    pub fn file(root: &Path) -> PathBuf {
        root.join(".macrospace").join("harness.local.json")
    }

    /// what the macrospace at `root` remembers: nothing when there is no
    /// file; an error, naming no value (an old file may hold tokens), when
    /// there is one that is not the current format
    pub fn read(root: &Path) -> Result<Self, String> {
        let file = Self::file(root);
        let text = match walked::read_to_string(&file) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(err) => return Err(format!("{}: can't read it: {}", file.display(), err.kind())),
        };
        serde_json::from_str(&text)
            .map_err(|err| format!("{}: {}", file.display(), crate::secrets::fault(&err)))
    }

    /// keep it, replacing the file whole (written beside it, then moved
    /// in, its folder walked: a link there is replaced, never written
    /// through); a macrospace with no `.macrospace/` is left without one
    pub fn save(&self, root: &Path) -> std::io::Result<()> {
        let file = Self::file(root);
        if !file.parent().is_some_and(walked::is_dir) {
            return Ok(());
        }
        let text = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        walked::write_whole(&file, (text + "\n").as_bytes(), 0o600)
    }
}

#[cfg(test)]
mod tests;
