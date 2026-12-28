//! A microspace's old agent store moved into packages when it opens
//! (fx-microprotocol `docs/agent-packages.md`, phase 2), before any agent
//! there is resumed: the store's `migrate`, through
//! `conversations::migrate_in`
//!
//! - **When:** a resume's microspaces (before its queue is built), a
//!   `rescan` always try again (a store with nothing to move costs a
//!   folder read); an agent session's start only the first time, and
//!   while the last try left an agent unmoved (214230); a
//!   `conversations` listing only the first time this harness lists it
//! - **Audit:** each agent moved is an `agent` entry, `event` `moved`,
//!   written as that agent, with `from`, `to`, `archived` and, for a
//!   fallback placement, `placed` (miha's entry, the same fields)
//! - **Left behind** (a live session holds it, a move failed): a line on
//!   stderr naming the folder and why, and the next try moves it
//! - A plain folder's (anonymous) store has no microspace, so never moves

use std::path::Path;

use serde_json::{json, Map};

use macroharness_spaces::{agents, conversations};
use microharness_convos::store::Migrated;
use microprotocol_util::audit::Who;

use super::Hub;

/// whether a start migrates its store: the store never was, or the last try
/// left an agent unmoved
fn start_migrates(migrated: bool, unmoved: bool) -> bool {
    !migrated || unmoved
}

#[cfg(test)]
mod tests {
    use super::start_migrates;

    #[test]
    fn a_start_migrates_a_new_store_or_one_with_an_agent_left_unmoved_only() {
        assert!(start_migrates(false, false));
        assert!(start_migrates(true, true));
        assert!(!start_migrates(true, false));
    }
}

/// the release named in the old store's `MOVED` note
const RELEASE: &str = concat!("fx-macroharness ", env!("CARGO_PKG_VERSION"));

impl Hub {
    /// migrate the microspace at `dir` the first time this harness opens it
    pub(super) fn migrate_once(&mut self, location: &str, dir: &Path) {
        let convos = self.convos(location, dir);
        if !self.migrated.contains(&convos) {
            self.migrate_at(location, dir);
        }
    }

    /// an agent session's start: migrate only while the last try left an
    /// agent unmoved; the first look at a store is `migrate_once`'s (214230)
    pub(super) fn migrate_for_start(&mut self, location: &str, dir: &Path) {
        let convos = self.convos(location, dir);
        if start_migrates(self.migrated.contains(&convos), self.unmoved.contains(&convos)) {
            self.migrate_at(location, dir);
        }
    }

    /// migrate the microspace at `dir` (its location `location`) when its old
    /// store holds any agent to move
    pub(super) fn migrate_at(&mut self, location: &str, dir: &Path) {
        let convos = self.convos(location, dir);
        self.migrated.insert(convos.clone());
        self.unmoved.remove(&convos);
        if conversations::root_of(&convos).is_none() {
            return;
        }
        let code = self.code_of(location);
        let mut moved = Vec::new();
        let Some(done) = conversations::migrate_in(&convos, RELEASE, |m| moved.push(m.clone())) else {
            return;
        };
        if !done.left.is_empty() {
            self.unmoved.insert(convos.clone());
        }
        for m in &moved {
            self.audit_moved(&convos, &code, dir, m);
        }
        for (folder, why) in &done.left {
            tracing::warn!(
                "agent {} not moved to a package yet: {why}",
                folder.display()
            );
        }
    }

    /// the `agent` `moved` entry of one agent the migration moved
    fn audit_moved(&self, convos: &Path, code: &str, dir: &Path, m: &Migrated) {
        if !self.audit.is_on() {
            return;
        }
        let address = agents::audit_address_in(convos, code, &m.stamp);
        let who = Who::new(Some(&address), Some(&m.stamp), &dir.display().to_string());
        let mut entry = Map::new();
        entry.insert("event".into(), json!("moved"));
        entry.insert("from".into(), json!(m.from.to_string_lossy()));
        entry.insert("to".into(), json!(m.to.to_string_lossy()));
        entry.insert("archived".into(), json!(m.archived));
        if let Some(note) = &m.note {
            entry.insert("placed".into(), json!(note));
        }
        self.audit.append(who, "agent", entry);
    }
}
