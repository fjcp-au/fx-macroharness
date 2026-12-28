//! What an agent that is not running will start with (fx-microprotocol's
//! `agents::StartsWith`): MICA's own resolution (microharness-config's
//! `starts_with`), run on the microspace's config chain and the
//! conversation's pins, with no provider started and nothing written.
//!
//! - **Once per microspace:** `Resolver::at` reads the chain once, and its
//!   answer resolves every conversation of a listing or a summary
//! - **Absent, never a guess:** a chain that does not load, a provider the
//!   config does not bind, or a `meta.json` that will not read give none
//! - **The emergency provider** the chain names (`[inference]
//!   emergency-provider`) comes from the same read, for the listing's
//!   `emergency_provider`
//! - **One protocol crate:** microharness-config's `StartsWith` comes back
//!   through serde (`bridged`), a type the wire keeps compatible

use std::path::{Path, PathBuf};

use microharness_config::config::{inference, tiers};
use microharness_convos::Meta;
use microprotocol::agents::StartsWith;
use microprotocol_sandbox::config_tiers;
use microprotocol_util::locations::{freeze_microspace, DEFAULT_DOTDIR};

/// a conversation's pins to what a start on them is
type Resolve = Box<dyn Fn(&Meta) -> Option<StartsWith>>;

/// what a start on a conversation's pins resolves to, in one microspace,
/// and the emergency provider its config names
pub struct StartsIn {
    resolve: Resolve,
    /// `[inference] emergency-provider`, by the microspace's chain; none
    /// when unset or the chain does not load
    pub emergency_provider: Option<String>,
}

impl StartsIn {
    /// a resolution, and the microspace's emergency provider
    pub fn new(
        resolve: impl Fn(&Meta) -> Option<StartsWith> + 'static,
        emergency_provider: Option<String>,
    ) -> Self {
        Self {
            resolve: Box::new(resolve),
            emergency_provider,
        }
    }

    /// one that resolves nothing, and names no emergency provider
    pub fn none() -> Self {
        Self::new(|_| None, None)
    }

    /// what a start on `meta`'s pins resolves to
    pub fn of(&self, meta: &Meta) -> Option<StartsWith> {
        (self.resolve)(meta)
    }
}

/// resolves the starts of a microspace's agents
pub trait Resolver: Send {
    /// the resolution in the microspace at `root`, its config read now
    fn at(&self, root: &Path) -> StartsIn;
}

/// the real one: the microspace's config chain, and the Claude account
/// the record at `accounts` names
pub struct ConfigResolver {
    accounts: PathBuf,
}

impl ConfigResolver {
    /// `accounts`: the Claude accounts record (`claude_accounts::FILE_NAME`
    /// in the state dir)
    pub fn new(accounts: PathBuf) -> Self {
        Self { accounts }
    }
}

impl Resolver for ConfigResolver {
    fn at(&self, root: &Path) -> StartsIn {
        // the config crate's tier walk (v3.114.1 on) finds the macrospace from the frozen root and panics
        // when none is frozen: this hub process never froze one, so freeze the microspace being read (a
        // re-freeze is legitimate, and the walk is handed its dotdir whatever the frozen root is)
        freeze_microspace(Some(&root.to_string_lossy()));
        let parsed = tiers::read_chain(&root.join(DEFAULT_DOTDIR))
            .ok()
            .and_then(|tiers| inference::parse(&config_tiers::merge_settings(&tiers)).ok());
        let accounts = self.accounts.clone();
        let emergency = parsed
            .as_ref()
            .and_then(|parsed| parsed.emergency_provider.clone());
        StartsIn::new(
            move |meta| bridged(parsed.as_ref()?.starts_with(meta, &accounts)?),
            emergency,
        )
    }
}

/// MICA's `StartsWith` as this workspace's, by its wire form; none when it
/// will not convert
fn bridged<T: serde::Serialize>(theirs: T) -> Option<StartsWith> {
    serde_json::to_value(theirs)
        .ok()
        .and_then(|value| serde_json::from_value(value).ok())
}

/// a resolver that resolves nothing
pub struct NoResolver;

impl Resolver for NoResolver {
    fn at(&self, _root: &Path) -> StartsIn {
        StartsIn::none()
    }
}

/// the pins of the conversation at `path` (none yet: an empty `Meta`, the
/// microspace's defaults); None when its `meta.json` won't read
pub fn pins(path: Option<&Path>) -> Option<Meta> {
    match path {
        None => Some(Meta::default()),
        Some(path) => Meta::load(path).ok().map(Option::unwrap_or_default),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_conversation_pins_nothing_and_a_meta_that_wont_read_gives_none() {
        assert_eq!(pins(None).unwrap().model, None);
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            pins(Some(dir.path())).unwrap().model,
            None,
            "no meta.json yet"
        );
        std::fs::write(
            dir.path().join("meta.json"),
            r#"{"format":"mica-conversation-meta","version":2,"model":"sonnet"}"#,
        )
        .unwrap();
        assert_eq!(
            pins(Some(dir.path())).unwrap().model.as_deref(),
            Some("sonnet")
        );
        std::fs::write(dir.path().join("meta.json"), "{ not json").unwrap();
        assert!(pins(Some(dir.path())).is_none());
    }

    /// fx-microharness 3.39.0 ships its tiers as `{ model, effort }`
    /// tables: the shipped defaults read cleanly with the pinned config
    /// crate, and a start in the large tier resolves
    #[test]
    fn the_shipped_defaults_read_and_resolve_a_tier() {
        let defaults = tiers::defaults_table();
        let parsed = inference::parse(&defaults).expect("the shipped defaults read");
        let dir = tempfile::tempdir().unwrap();
        let meta = Meta {
            tier: Some("large".into()),
            ..Meta::default()
        };
        let starts = parsed
            .starts_with(&meta, &dir.path().join("no-accounts.json"))
            .expect("the large tier resolves");
        assert_eq!(starts.tier.as_deref(), Some("large"));
    }

    /// the hub never freezes a microspace root, and the config crate's tier walk panics on an
    /// unfrozen one ("microspace root not frozen"): a resolver at a microspace must read its chain anyway
    #[test]
    fn a_resolver_reads_a_microspace_with_no_root_frozen() {
        // an agent's shell holds `MICA_MICROSPACE_ROOT`, which the links' expansion would use instead of the frozen
        // root and so never panic; FXMacroscope's start has none (the test's own process, as nextest runs each alone)
        std::env::remove_var("MICA_MICROSPACE_ROOT");
        std::env::remove_var("MICA_MICROSPACE_DOTDIR");
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(DEFAULT_DOTDIR)).unwrap();
        // the user's own tiers, not this Mac's: one link, which is what needs a root to expand
        let (home, config) = (dir.path().join("home"), dir.path().join("config"));
        std::fs::create_dir_all(config.join("fx-agents")).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(
            config.join("fx-agents/microspace.local.toml"),
            "format = \"fx-microspace-config\"\nversion = 2\n\n[toolbox.links]\n\"~/home-link\" = {}\n",
        )
        .unwrap();
        std::env::set_var("HOME", &home);
        std::env::set_var("XDG_CONFIG_HOME", &config);
        let resolver = ConfigResolver::new(dir.path().join("no-accounts.json"));
        let _ = resolver.at(dir.path());
    }

    #[test]
    fn no_resolver_resolves_nothing() {
        let none = NoResolver.at(Path::new("/nowhere"));
        assert!(none.of(&Meta::default()).is_none());
        assert!(none.emergency_provider.is_none());
    }
}
