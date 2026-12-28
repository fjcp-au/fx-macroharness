//! `fx-macroharness --check-data`: everything the hub reads and doesn't
//! rebuild, in every location it reads it, checked against the current format;
//! read-only (nothing is written, locked or moved). It prints one JSON line
//! per file that can't be read, `{"path": ..., "reason": ...}`, and exits 0
//! when all is current, 1 when it listed anything, 2 when the check itself
//! failed. The installer runs it and archives what it lists
//! (docs/fresh-install-design.md in the suite's design repo); the same check runs at
//! startup, which refuses on any finding.
//!
//! What it covers:
//!
//! - the macrospace config: the user's two tier files and the macrospace's two
//!   (`config.toml`, `config.local.toml`), each against format
//!   `fx-macrospace-config` version 2 and the `[macroharness]` keys
//! - the macrospace's `harness.local.json` (the viewers, editors and agents
//!   kept; a `devices` left from before the secrets folder is a finding),
//!   and `secrets/credentials.json` (the phones
//!   registered for pushes); neither's reason quotes a value
//! - `apns.toml` and the `.p8` key it names (when there are any)
//! - the conversations of every microspace the hub serves (those under the
//!   root, the scratch ones, and an anonymous harness's folders): each
//!   `meta.json` and current segment
//!
//! Not covered, because the hub rebuilds it when it is missing or stale:
//! `convos/files.toml` (the file conversations' index). An anonymous harness
//! checks the folders it was given; a folder added later is checked as MICA
//! opens it.

use std::path::{Path, PathBuf};

use macroharness_push::Config as Apns;
use macroharness_sessions::secrets::Credentials;
use macroharness_sessions::viewer::Remembered;
use macroharness_spaces::{config, conversations, microspaces, scratch};
use microharness_convos::{meta::META_FILE, Meta, Store};
use microprotocol::segment;
use microprotocol_util::datacheck::{self, DataFinding};

use crate::hub::Settings;

/// the conversations directory of each microspace the hub serves
fn conversation_dirs(settings: &Settings) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if settings.anonymous {
        for location in &settings.folders {
            let dir = Path::new(location);
            dirs.push(if macroharness_wire::walked::is_dir(&dir.join(".microspace")) {
                conversations::directory(dir)
            } else {
                conversations::anonymous_directory(&settings.state_dir, location)
            });
        }
    } else {
        for found in microspaces::find(&settings.root, &settings.user_config) {
            dirs.push(conversations::directory(
                &settings.root.join(found.location),
            ));
        }
    }
    // rooted at the scratch macrospace, the walk has them all already
    let rooted = !settings.anonymous && scratch::is_root(&settings.scratch, &settings.root);
    if !rooted {
        for found in scratch::items(&settings.scratch) {
            dirs.push(conversations::directory(Path::new(&found.location)));
        }
    }
    dirs
}

/// one conversation's files: its `meta.json` and its current segment
fn conversation(path: &Path, findings: &mut Vec<DataFinding>) {
    if let Err(err) = Meta::load(path) {
        findings.push(DataFinding::new(path.join(META_FILE), err.to_string()));
    }
    findings.extend(segment::check_conversation(path));
}

/// every finding for what the hub `settings` read
pub fn check(settings: &Settings) -> Vec<DataFinding> {
    let mut findings = Vec::new();
    let layers = config::layers(
        &settings.user_config,
        (!settings.anonymous).then_some(settings.root.as_path()),
    );
    for (path, reason) in config::check_data(&layers) {
        findings.push(DataFinding::new(path, reason));
    }
    if !settings.anonymous {
        if let Err(message) = Remembered::read(&settings.root) {
            let file = Remembered::file(&settings.root);
            findings.push(DataFinding::new(&file, without_path(&message, &file)));
        }
        if let Err(message) = Credentials::read(&settings.root) {
            let file = Credentials::file(&settings.root);
            findings.push(DataFinding::new(&file, without_path(&message, &file)));
        }
    }
    if let Some(file) = &settings.apns {
        for (path, reason) in Apns::check_data(file) {
            findings.push(DataFinding::new(path, reason));
        }
    }
    for convos in conversation_dirs(settings) {
        let mut paths = Store::new(&convos).paths();
        paths.sort();
        for path in paths {
            conversation(&path, &mut findings);
        }
    }
    once_each(findings)
}

/// `message` without the `<path>: ` it starts with
fn without_path(message: &str, path: &Path) -> String {
    let prefix = format!("{}: ", path.display());
    message.strip_prefix(&prefix).unwrap_or(message).to_string()
}

/// a file two walks see (a conversation under the root and in the scratch
/// macrospace, say) is listed once
fn once_each(mut findings: Vec<DataFinding>) -> Vec<DataFinding> {
    let mut seen = std::collections::BTreeSet::new();
    findings.retain(|f| seen.insert((f.path.clone(), f.reason.clone())));
    findings
}

/// the findings as the lines `--check-data` prints
pub fn lines(findings: &[DataFinding]) -> Vec<String> {
    findings.iter().map(DataFinding::line).collect()
}

/// the refusal a startup finding makes: the findings' lines, then why and
/// what to do
pub fn refusal(findings: &[DataFinding]) -> String {
    format!(
        "{}\n\nerror: fx-macroharness reads only the current format of its data, and can't read the files above. Run \
         fx-agents-install, which archives them and installs the current release; or start fx-microscope's safe \
         mode (microscope --safe-mode) to look at them with MICA's help",
        lines(findings).join("\n")
    )
}

/// the command: print the findings for `settings` and give the exit code
pub fn main(settings: &Settings) -> i32 {
    datacheck::run(
        || Ok(check(settings)),
        &mut std::io::stdout(),
        &mut std::io::stderr(),
    )
}

#[cfg(test)]
mod tests;
