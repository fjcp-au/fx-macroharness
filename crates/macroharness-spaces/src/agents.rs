//! A microspace's active agents, read from their agent store: who is
//! running, who started them and for what. Agents starting agents (the
//! design is the suite's design `agent-starting-design.md`) caps the
//! agents a microspace has running, and `list-agents` names them.
//!
//! - **Counted by the lock's pid,** never by probing the flock: a crash
//!   leaves the lock's payload behind, so a lock counts when its pid is
//!   alive and is a MICA (`lock::recorded`, as the other tools check), and a
//!   MICA starting at that moment can't lose a probe's instant
//! - **Every agent counts** (one kind of agent, 084222): one attached to a
//!   file is an agent like any other; a view of a file runs no MICA, holds
//!   no lock, and so never counts
//! - **The starter and role** are in the conversation's `meta.json`
//!   (`starter`, `role`, `started`; MICA writes them, and keeps the keys it
//!   doesn't know); the starter is kept by code and stamp (`CODE/STAMP`), so
//!   a rename of the starter shows as its new name; `human` is the human's

use std::path::{Path, PathBuf};

use microharness_convos::{lock, names, Meta, Store};
use microprotocol::agents::{Role, SummaryFields, STARTER_FELIX};
use microprotocol::file_session::About;


/// the most agents a microspace has active when an agent starts one, unless
/// the config's `[macroharness] agents-per-microspace` says otherwise
pub const DEFAULT_CAP: usize = 99;

/// the keys MICA writes to a conversation's `meta.json` for an agent
/// started by another (or by the human)
pub const STARTER_KEY: &str = "starter";
pub const ROLE_KEY: &str = "role";
pub const STARTED_KEY: &str = "started";
/// the tier a conversation pins, and its home (model-tiers and agent-home
/// designs): written by a MICA that knows them, kept by one that doesn't
pub const TIER_KEY: &str = "tier";
pub const HOME_KEY: &str = "home";

/// a conversation's pinned tier, if any
pub fn tier_of(meta: &Meta) -> Option<String> {
    // the store reads it (`Meta::tier`, miha 3.29); an older store left it in `other`
    meta.tier
        .as_deref()
        .or_else(|| meta.other.get(TIER_KEY).and_then(|tier| tier.as_str()))
        .filter(|tier| !tier.is_empty())
        .map(str::to_owned)
}

/// a conversation's home, read leniently: a missing or unreadable one is
/// the root (`.`), the default home of a folder agent
pub fn home_of(meta: &Meta) -> String {
    microprotocol_util::workdir::or_root(meta.other.get(HOME_KEY).and_then(|home| home.as_str()))
}

/// one agent, as its agent store has it: active, unless `inactive_in` gave it
#[derive(Debug, Clone, PartialEq)]
pub struct Active {
    /// the conversation's stamp
    pub stamp: String,
    /// its directory's name
    pub id: String,
    /// the name it is addressed by: its slug, else its short name
    pub short: String,
    /// the name as typed, when it was named
    pub name: Option<String>,
    /// the pid its lock names; 0 for an inactive one
    pub pid: i32,
    pub provider: Option<String>,
    pub model: Option<String>,
    /// `meta.json`'s `starter`, as written (`CODE/STAMP`, or `human`)
    pub starter: Option<String>,
    pub role: Option<Role>,
    /// `meta.json`'s `tier`: the tier it pins, if any
    pub tier: Option<String>,
    /// `meta.json`'s `started`, when MICA wrote it
    pub started: Option<String>,
    /// the file's path (relative to its microspace) for an agent attached to
    /// a file that is still there; none otherwise
    pub file: Option<String>,
}

/// every active agent in a store, oldest first: its lock names a live MICA,
/// whether or not it is attached to a file (one kind of agent, 084222: all
/// counted towards the cap)
pub fn active_in(convos: &Path) -> Vec<Active> {
    let mut found = held_or_not(convos, true);
    found.sort_by(|a, b| a.stamp.cmp(&b.stamp));
    found
}

/// every inactive agent in a store, newest first: no live MICA holds its
/// lock (120156: `list-agents` lists them after the active ones); its `pid`
/// is 0. An archived agent is not in the store, so not here
pub fn inactive_in(convos: &Path) -> Vec<Active> {
    let mut found = held_or_not(convos, false);
    found.sort_by(|a, b| b.stamp.cmp(&a.stamp));
    found
}

/// the store's agents whose lock names a live MICA (`held`), or whose lock
/// doesn't: the old store's and the packages (a copy is not a second agent;
/// a lost or orphaned one still runs, so it counts, with no file)
fn held_or_not(convos: &Path, held: bool) -> Vec<Active> {
    let packages = crate::conversations::scanned_packages(convos);
    crate::conversations::list_in(convos)
        .into_iter()
        .filter(|entry| !entry.copy)
        .filter_map(|entry| {
            let holder = lock::recorded(&entry.path).filter(|holder| holder.is_mica());
            let pid = match (held, holder) {
                (true, Some(holder)) => holder.pid,
                (false, None) => 0,
                _ => return None,
            };
            Some(agent_of(entry, pid, packages.as_slice()))
        })
        .collect()
}

/// an agent of the store as `Active` has it, its lock's `pid` given
fn agent_of(entry: microharness_convos::Entry, pid: i32, packages: &[microharness_convos::Package]) -> Active {
    let meta = Meta::read(&entry.path);
    let file = match entry.lost {
        true => None,
        false => crate::conversations::about_entry(&entry)
            .live_file()
            .map(str::to_owned),
    };
    let mut fields = fields_of(&meta);
    // a package's `agent.json` holds the real role, not its meta (001218)
    if let Some(found) = entry.package.as_ref().and_then(|id| packages.iter().find(|p| &p.id == id)) {
        fields.role = package_role(found).or(fields.role);
    }
    // the slug, else the stamp's time (`names::conversation_id`)
    let id = entry
        .slug
        .clone()
        .unwrap_or_else(|| names::conversation_time(Path::new(&entry.stamp)));
    Active {
        stamp: entry.stamp,
        id,
        short: entry.short,
        name: entry.name,
        pid,
        provider: meta.provider.clone(),
        model: meta.model.clone(),
        starter: fields.starter,
        role: fields.role,
        tier: fields.tier,
        started: meta
            .other
            .get(STARTED_KEY)
            .and_then(|started| started.as_str())
            .map(str::to_owned),
        file,
    }
}

/// a package's role from its `agent.json`, crossed by its wire form (the
/// two protocol versions need not match)
fn package_role(found: &microharness_convos::Package) -> Option<Role> {
    let role = found.agent.role.clone()?;
    serde_json::from_value(serde_json::to_value(role).ok()?).ok()
}

/// the starter, role and star a conversation's meta holds
pub fn fields_of(meta: &Meta) -> SummaryFields {
    SummaryFields {
        starter: meta
            .other
            .get(STARTER_KEY)
            .and_then(|starter| starter.as_str())
            .filter(|starter| !starter.is_empty())
            .map(str::to_owned),
        role: meta
            .other
            .get(ROLE_KEY)
            .and_then(|role| serde_json::from_value(role.clone()).ok()),
        starred: meta.starred(),
        // a limit is the live agent's, never its meta's: the session's
        // summary carries it
        limit: None,
        // the pin, for an agent that hasn't told its resolved tier
        tier: tier_of(meta),
        // the meta's home, for an agent that hasn't told its own
        home: Some(home_of(meta)),
        // `stay_awake` is the live agent's, as its `meta-changed` says; the
        // package fields are the store's listing's (`fields_in`)
        ..SummaryFields::default()
    }
}

/// the starter, role and star of the conversation with this stamp in a store:
/// an agent of the old store's from its meta (an old agent keeps its stamp
/// over a package's copy of it, and its name over a package's, so it has no
/// notice); else a package's, from its `agent.json` and meta, with its
/// `package`, `about`, `lost`, `copy` and `clash`, and its folder as its home
/// (fx-microprotocol `docs/agent-packages.md`)
pub fn fields_in(convos: &Path, stamp: &str) -> SummaryFields {
    if let Some(path) = Store::new(convos)
        .paths()
        .iter()
        .find(|path| names::stamp_of(path).as_deref() == Some(stamp))
    {
        return fields_of(&Meta::read(path));
    }
    // the agent before a copy
    let Some(entry) = crate::conversations::known_fresh(convos, |entry| entry.stamp == stamp)
        .into_iter()
        .min_by_key(|entry| entry.copy)
    else {
        return SummaryFields::default();
    };
    let mut fields = fields_of(&Meta::read(&entry.path));
    if let Some(id) = &entry.package {
        if let Some(found) = crate::conversations::scanned_packages(convos).iter().find(|p| &p.id == id) {
            fields.starter = found.agent.starter.clone().filter(|s| !s.is_empty()).or(fields.starter);
            // MICA's crates may pin an older protocol than ours: the role
            // crosses by its wire form, so the two versions need not match
            fields.role = package_role(&found).or(fields.role);
        }
        // the home is the package's owner: the folder above it, or above
        // its `agents/` folder (105022)
        let folder = Some(microprotocol_util::locations::package_owner(Path::new(id)).to_string_lossy().into_owned());
        fields.home = Some(microprotocol_util::workdir::or_root(folder.as_deref().filter(|f| !f.is_empty())));
    }
    // a package's file, its name beside the package; never the old store's
    // object (084222)
    let about = entry
        .package
        .as_ref()
        .and(entry.about.as_ref())
        .and_then(|about| about.as_str())
        .map(str::to_owned);
    SummaryFields {
        package: entry.package,
        about,
        lost: entry.lost,
        copy: entry.copy,
        clash: entry.clash,
        ..fields
    }
}

/// whether a conversation of the store already has this name, or one whose
/// slug is the same; a name with no slug (no letters or digits) names nothing
/// and is `None`
pub fn name_taken(convos: &Path, name: &str) -> Option<bool> {
    let wanted = names::slug(name);
    if wanted.is_empty() {
        return None;
    }
    Some(taken_slugs(convos).contains(&wanted))
}

/// the first free name of the asked name's role (134844): its slug, any
/// trailing `-<digits>` stripped, then `-2`, `-3` and on to `-99`, the first
/// that `name_taken` would let pass; none when all are taken
pub fn free_name(convos: &Path, asked: &str) -> Option<String> {
    let slug = names::slug(asked);
    let base = match slug.rsplit_once('-') {
        Some((base, digits))
            if !base.is_empty() && !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) =>
        {
            base
        }
        _ => slug.as_str(),
    };
    if base.is_empty() {
        return None;
    }
    let taken = taken_slugs(convos);
    (2..=99)
        .map(|n| format!("{base}-{n}"))
        .find(|name| !taken.contains(name))
}

/// every slug a conversation of the store is named by: its folder's, and its
/// name's as typed (`name_taken` compares both)
fn taken_slugs(convos: &Path) -> std::collections::HashSet<String> {
    let mut taken = std::collections::HashSet::new();
    let mut add = |slug: Option<String>, typed: Option<&str>| {
        taken.extend(slug);
        taken.extend(typed.map(names::slug).filter(|slug| !slug.is_empty()));
    };
    for path in Store::new(convos).paths() {
        add(names::slug_of(&path), Meta::read(&path).name.as_deref());
    }
    let kept = packages_in(convos);
    for entry in &kept {
        add(entry.slug.clone(), entry.name.as_deref());
    }
    // a package folder the kept scan lacks (another harness made it since):
    // found by listing the folders the kept packages sit in, taken by its
    // folder's name; the typed names come from the kept scan (214230)
    let known: std::collections::HashSet<PathBuf> = kept
        .iter()
        .map(|entry| names::package_of(&entry.path).unwrap_or(&entry.path).to_path_buf())
        .collect();
    let mut parents: std::collections::BTreeSet<PathBuf> = kept
        .iter()
        .filter_map(|entry| {
            names::package_of(&entry.path)
                .unwrap_or(&entry.path)
                .parent()
                .map(Path::to_path_buf)
        })
        .collect();
    parents.extend(crate::conversations::root_of(convos).map(Path::to_path_buf));
    // each folder's `agents/` holds packages too (105022)
    let agents: Vec<PathBuf> = parents
        .iter()
        .map(|parent| parent.join(microprotocol_util::locations::AGENTS_FOLDER))
        .collect();
    parents.extend(agents);
    for parent in parents {
        let Ok(listing) = std::fs::read_dir(&parent) else {
            continue;
        };
        for found in listing.flatten() {
            let folder = found.path();
            let is_package = folder
                .to_str()
                .is_some_and(|text| crate::conversations::is_package(text));
            if !is_package || known.contains(&folder) {
                continue;
            }
            add(
                Some(names::slug(&crate::conversations::package_name(
                    &folder.to_string_lossy(),
                ))),
                None,
            );
        }
    }
    taken
}

/// the packages' agents of a store's microspace (none for a plain folder's
/// store), copies too, from the kept scan: no meta read per agent (214230);
/// an agent another harness made since the last scan is missing until the
/// next (`conversations::start_rescanner`)
fn packages_in(convos: &Path) -> Vec<microharness_convos::Entry> {
    if crate::conversations::root_of(convos).is_none() {
        return Vec::new();
    }
    crate::conversations::known_where(convos, |entry| entry.package.is_some())
}

/// the package's agent with this stamp: the agent before a copy
/// (from the last scan: a hot lookup, never a scan on a miss)
fn package_by_stamp(convos: &Path, stamp: &str) -> Option<microharness_convos::Entry> {
    crate::conversations::root_of(convos)?;
    crate::conversations::known_where(convos, |entry| {
        entry.package.is_some() && entry.stamp == stamp
    })
    .into_iter()
    .min_by_key(|entry| entry.copy)
}

/// the address of a conversation (by its stamp) in a store: `CODE/NAME`
pub fn address_in(convos: &Path, code: &str, stamp: &str) -> Option<String> {
    let store = Store::new(convos);
    let paths = store.paths();
    let Some(path) = paths
        .iter()
        .find(|path| names::stamp_of(path).as_deref() == Some(stamp))
    else {
        return package_by_stamp(convos, stamp).map(|entry| format!("{code}/{}", entry.short));
    };
    Some(format!("{code}/{}", names::short_name(path, &paths)))
}

/// the address an audit entry gives a conversation (by its stamp), as
/// macromail resolves it: `CODE/` and the slug of its name as typed
/// (`meta.json`'s `name`), else the slug in its folder's name, else the code
/// alone; never a stamp or a six-digit time
pub fn audit_address_in(convos: &Path, code: &str, stamp: &str) -> String {
    let path = Store::new(convos)
        .paths()
        .into_iter()
        .find(|path| names::stamp_of(path).as_deref() == Some(stamp));
    let typed = |name: Option<String>| name.map(|typed| names::slug(&typed)).filter(|slug| !slug.is_empty());
    let name = match path {
        Some(path) => typed(Meta::read(&path).name).or_else(|| names::slug_of(&path)),
        None => package_by_stamp(convos, stamp).and_then(|entry| typed(entry.name).or(entry.slug)),
    };
    match name {
        Some(name) => format!("{code}/{name}"),
        None => code.to_owned(),
    }
}

/// a conversation (by its stamp) as macromail's reports named it
/// (fx-macromail `reports.py`'s `_named`): `CODE/` and the slug in its
/// folder's name, else `CODE/STAMP`; the pairs `first_from_other` marks are
/// kept in this form, so the ones mama reported are not marked twice
pub fn mail_name_in(convos: &Path, code: &str, stamp: &str) -> String {
    let slug = match Store::new(convos)
        .paths()
        .into_iter()
        .find(|path| names::stamp_of(path).as_deref() == Some(stamp))
    {
        Some(path) => names::slug_of(&path),
        None => package_by_stamp(convos, stamp).and_then(|entry| entry.slug),
    };
    format!("{code}/{}", slug.as_deref().unwrap_or(stamp))
}

/// the starter as the wire shows it: `human`, or the agent's current
/// address; `convos_of` gives the agent store of the microspace with a
/// macromail code. Kept by code and stamp (`CODE/STAMP`) so a rename shows;
/// one that isn't a stamp, or whose conversation is gone, shows as written
pub fn starter_address(raw: &str, convos_of: impl Fn(&str) -> Option<PathBuf>) -> String {
    if raw == STARTER_FELIX {
        return raw.to_owned();
    }
    raw.split_once('/')
        .filter(|(_, rest)| names::stamp_of(Path::new(rest)).as_deref() == Some(*rest))
        .and_then(|(code, stamp)| address_in(&convos_of(code)?, code, stamp))
        .unwrap_or_else(|| raw.to_owned())
}

/// the folder conversation of a store with this stamp
pub fn folder_by_stamp(convos: &Path, stamp: &str) -> Option<microharness_convos::Entry> {
    crate::conversations::list_in(convos).into_iter().find(|entry| {
        entry.stamp == stamp && !entry.copy && crate::conversations::about_entry(entry) == About::Folder
    })
}

/// the file conversation of a store with this stamp (a file agent's)
pub fn file_by_stamp(convos: &Path, stamp: &str) -> Option<microharness_convos::Entry> {
    crate::conversations::list_in(convos).into_iter().find(|entry| {
        entry.stamp == stamp
            && !entry.copy
            && matches!(crate::conversations::about_entry(entry), About::File { .. })
    })
}

/// the conversation of a store named `name` (by its slug, as `name_taken`
/// compares), attached to a file or not
pub fn by_name(convos: &Path, name: &str) -> Option<microharness_convos::Entry> {
    let wanted = names::slug(name);
    if wanted.is_empty() {
        return None;
    }
    crate::conversations::list_in(convos).into_iter().find(|entry| {
        !entry.copy
            && (entry.slug.as_deref() == Some(wanted.as_str())
                || entry
                    .name
                    .as_deref()
                    .is_some_and(|typed| names::slug(typed) == wanted))
    })
}

/// the folder agents of a store kept awake (`/stay-awake`: their
/// `meta.json`'s `"stay-awake": true`), in the store's order
pub fn staying_awake(convos: &Path) -> Vec<microharness_convos::Entry> {
    crate::conversations::list_in(convos)
        .into_iter()
        .filter(|entry| !entry.copy && crate::conversations::about_entry(entry) == About::Folder)
        .filter(|entry| Meta::read(&entry.path).stay_awake())
        .collect()
}

/// the names `[agents] standing = [...]` gives in a microspace's config
/// (`config.local.toml`'s list replaces `config.toml`'s), in the config's
/// order; none when there is no list or a file won't read
pub fn standing(microspace: &Path) -> Vec<String> {
    let dot = microspace.join(microprotocol_util::locations::DEFAULT_DOTDIR);
    let read = |file: &str| -> Option<Vec<String>> {
        let text = std::fs::read_to_string(dot.join(file)).ok()?;
        let table: toml::Table = text.parse().ok()?;
        let list = table.get("agents")?.get("standing")?.as_array()?;
        Some(
            list.iter()
                .filter_map(|name| name.as_str().map(str::to_owned))
                .collect(),
        )
    };
    read("config.local.toml")
        .or_else(|| read("config.toml"))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests;
