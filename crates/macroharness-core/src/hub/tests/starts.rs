//! What an agent no session runs will start with (fx-microprotocol's
//! `agents::StartsWith`): on each `conversations` item with no session,
//! resolved once per listing. A file's view has none: it runs no agent. The
//! resolver is a fake: the real one reads the user's own config chain.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};

use macroharness_spaces::starts::{Resolver, StartsIn};
use microharness_convos::Meta;
use microprotocol::agents::StartsWith;

use super::files::{convos, file_package, A, B};
use super::*;
use macroharness_spaces::files;
use macroharness_wire::wire::ConversationInfo;

/// resolves every start to `claude-code`, the pinned model or `opus`, the
/// pinned tier and the account set: once told to answer
#[derive(Clone, Default)]
pub(super) struct FakeStarts {
    answers: Arc<AtomicBool>,
    account: Arc<Mutex<Option<String>>>,
    calls: Arc<AtomicUsize>,
    emergency: Arc<Mutex<Option<String>>>,
}

impl FakeStarts {
    fn answer(&self) {
        self.answers.store(true, SeqCst);
    }

    /// every microspace's config names `name` its emergency provider
    pub(super) fn emergency(&self, name: &str) {
        *self.emergency.lock().unwrap() = Some(name.into());
    }

    /// how many times a microspace's config was read
    fn calls(&self) -> usize {
        self.calls.load(SeqCst)
    }
}

impl Resolver for FakeStarts {
    fn at(&self, _root: &Path) -> StartsIn {
        self.calls.fetch_add(1, SeqCst);
        let answers = self.answers.load(SeqCst);
        let account = self.account.lock().unwrap().clone();
        let emergency = self.emergency.lock().unwrap().clone();
        StartsIn::new(
            move |meta: &Meta| {
                answers.then(|| StartsWith {
                    provider: "claude-code".into(),
                    model: meta.model.clone().unwrap_or_else(|| "opus".into()),
                    tier: meta.tier.clone(),
                    account: account.clone(),
                })
            },
            emergency,
        )
    }
}

fn starts(model: &str, tier: Option<&str>, account: Option<&str>) -> StartsWith {
    StartsWith {
        provider: "claude-code".into(),
        model: model.into(),
        tier: tier.map(Into::into),
        account: account.map(Into::into),
    }
}

const TABS: &str = "2026-11-05-100000+1100-tabs";
const TABS_STAMP: &str = "2026-11-05-100000+1100";
const OLDER: &str = "2026-11-01-100000+1100-older";
const OLDER_STAMP: &str = "2026-11-01-100000+1100";

/// a folder conversation of `ms`, its meta `extra`
fn convo(rig: &Rig, id: &str, extra: Value) {
    let dir = convos(rig.root.path()).join(id);
    std::fs::create_dir_all(&dir).unwrap();
    let mut meta = json!({"format":"mica-conversation-meta","version":2});
    meta.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    std::fs::write(dir.join("meta.json"), meta.to_string()).unwrap();
}

/// `ms`'s `conversations` listing
fn items(client: &Watcher) -> Vec<ConversationInfo> {
    client.send(json!({"type":"conversations","location":"ms"}));
    let Outbound::Conversations { items, .. } =
        client.until(|line| matches!(line, Outbound::Conversations { .. }))
    else {
        unreachable!()
    };
    items
}

fn item(items: &[ConversationInfo], stamp: &str) -> ConversationInfo {
    items
        .iter()
        .find(|item| item.stamp == stamp)
        .cloned()
        .unwrap()
}

#[test]
fn a_listed_agent_with_no_session_says_what_it_starts_with_and_a_running_one_does_not() {
    let rig = Rig::new();
    rig.starts.answer();
    convo(&rig, TABS, json!({}));
    convo(&rig, OLDER, json!({"model":"sonnet","tier":"fast"}));
    let a = rig.client();
    let (_session, mica) = rig.start(&a);
    mica.says(json!({"type":"conversation-changed","id":"tabs","stamp":TABS_STAMP}));
    a.event();

    let before = rig.starts.calls();
    let listed = items(&a);
    assert_eq!(
        rig.starts.calls(),
        before + 1,
        "the config read once a listing"
    );
    let tabs = item(&listed, TABS_STAMP);
    assert!(tabs.session.is_some());
    assert_eq!(
        tabs.starts_with, None,
        "a session has it: its live status says"
    );
    let older = item(&listed, OLDER_STAMP);
    assert_eq!(
        older.starts_with,
        Some(starts("sonnet", Some("fast"), None))
    );
}

#[test]
fn a_listed_agent_whose_meta_wont_read_or_config_wont_resolve_has_none() {
    let rig = Rig::new();
    convo(&rig, OLDER, json!({}));
    let a = rig.client();
    // the config resolves nothing: no starts_with, never the defaults
    assert_eq!(item(&items(&a), OLDER_STAMP).starts_with, None);
    rig.starts.answer();
    assert_eq!(
        item(&items(&a), OLDER_STAMP).starts_with,
        Some(starts("opus", None, None))
    );
    std::fs::write(
        convos(rig.root.path()).join(OLDER).join("meta.json"),
        "{ not json",
    )
    .unwrap();
    assert_eq!(item(&items(&a), OLDER_STAMP).starts_with, None);
}

#[test]
fn a_listed_agent_says_whether_it_is_on_the_emergency_provider_and_which_one_it_could_use() {
    let rig = Rig::new();
    let switched = json!({"provider":"fireworks","since":"2026-11-28 14:00:00+11:00","by":microprotocol::agents::STARTER_FELIX});
    convo(&rig, OLDER, json!({"emergency": switched}));
    convo(&rig, TABS, json!({}));
    let a = rig.client();
    // no emergency provider set: the override is still told, the offer not
    let listed = items(&a);
    assert!(item(&listed, OLDER_STAMP).emergency);
    assert_eq!(item(&listed, OLDER_STAMP).emergency_provider, None);
    rig.starts.emergency("fireworks");
    let listed = items(&a);
    let (older, tabs) = (item(&listed, OLDER_STAMP), item(&listed, TABS_STAMP));
    assert!(older.emergency);
    assert_eq!(older.emergency_provider.as_deref(), Some("fireworks"));
    assert!(!tabs.emergency, "no override in its meta");
    assert_eq!(tabs.emergency_provider.as_deref(), Some("fireworks"));
    let wire = serde_json::to_value(&tabs).unwrap();
    assert!(wire.get("emergency").is_none(), "sent only when true");
}

/// a rig with `ms/docs/a.md`, telling every summary change at once and
/// reading the accounts record every 50 ms
fn file_rig() -> Rig {
    let rig = Rig::with(|settings| {
        settings.summary_interval = Duration::ZERO;
        settings.account_check = Duration::from_millis(50);
    });
    std::fs::write(rig.root.path().join("ms/docs/a.md"), "# A\n").unwrap();
    rig.starts.answer();
    drop(rig.client());
    rig
}

#[test]
fn an_orphan_lists_with_no_starts_with_and_a_lost_agent_as_any_agent() {
    let rig = file_rig();
    let root = rig.root.path().to_owned();
    file_package(&root, "docs/gone.md.agent-test", A);
    file_package(&root, "docs/b.md.agent-test", B);
    std::fs::write(root.join("ms/docs/b.md"), "# B\n").unwrap();
    let mut about = serde_json::to_value(files::linked(&root.join("ms"), "docs/a.md")).unwrap();
    about["orphaned"] = json!(true);
    convo(&rig, OLDER, json!({"about":about}));
    rig.starts.emergency("fireworks");
    let a = rig.client();
    let listed = items(&a);
    // a lost agent starts on its folder, as any agent does (maha-13)
    let lost = item(&listed, A);
    assert!(lost.lost);
    assert_eq!(lost.starts_with, Some(starts("opus", None, None)), "lost");
    assert_eq!(lost.emergency_provider.as_deref(), Some("fireworks"), "lost");
    // an old store's orphan starts on nothing
    let orphan = item(&listed, OLDER_STAMP);
    assert_eq!(orphan.starts_with, None, "an orphan");
    assert_eq!(orphan.emergency_provider, None, "an orphan");
    let found = item(&listed, B);
    assert_eq!(found.starts_with, Some(starts("opus", None, None)));
    assert_eq!(found.emergency_provider.as_deref(), Some("fireworks"));
}
