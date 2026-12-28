//! Starred agents (fx-microprotocol `docs/star-agents.md`): an agent's
//! summary carries `starred` from its `meta.json`, MICA's `meta-changed`
//! overrides it and is never relayed, and a switch takes the new
//! conversation's star at once.

use super::files::convos;
use super::*;

const TABS: &str = "2026-11-05-100000+1100-tabs";
const TABS_STAMP: &str = "2026-11-05-100000+1100";
const OLDER: &str = "2026-11-01-100000+1100";
const OLDER_STAMP: &str = OLDER;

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

/// the summary `list` gives `session` now
fn summary(client: &Watcher, session: &str) -> Value {
    client.send(json!({"type":"list"}));
    let Outbound::Sessions { sessions, .. } = client.next() else {
        panic!("not sessions")
    };
    sessions
        .into_iter()
        .find(|info| info.session == session)
        .and_then(|info| info.summary)
        .unwrap()
}

/// the agent's `starred` as `list` gives it: `None` when absent
fn starred(client: &Watcher, session: &str) -> Option<Value> {
    summary(client, session).get("starred").cloned()
}

/// a `session-updated` for `session` with `starred` as given arrives
fn updated_with(client: &Watcher, session: &str, want: Option<Value>) {
    loop {
        let Outbound::SessionUpdated {
            session: of,
            summary,
        } = client.next_updated()
        else {
            unreachable!()
        };
        if of == session && summary.get("starred").cloned() == want {
            return;
        }
    }
}

/// an agent at `ms` on `tabs` (its meta `extra`), its conversation announced
fn agent(rig: &Rig, extra: Value) -> (Watcher, String, Fake) {
    convo(rig, TABS, extra);
    let a = rig.client();
    let (session, mica) = rig.start(&a);
    mica.says(json!({"type":"conversation-changed","id":"tabs","stamp":TABS_STAMP}));
    a.event();
    (a, session, mica)
}

#[test]
fn meta_changed_stars_and_unstars_the_summary_and_is_never_relayed() {
    let rig = Rig::new();
    let (a, session, mica) = agent(&rig, json!({}));
    assert_eq!(starred(&a, &session), None);
    mica.says(json!({"type":"meta-changed","starred":true}));
    updated_with(&a, &session, Some(json!(true)));
    // no client sees the event itself
    a.quiet();
    assert_eq!(starred(&a, &session), Some(json!(true)));
    // a field left out is left as it was
    mica.says(json!({"type":"meta-changed"}));
    a.quiet();
    assert_eq!(starred(&a, &session), Some(json!(true)));
    // unstarred: the key goes, never `false`
    mica.says(json!({"type":"meta-changed","starred":false}));
    updated_with(&a, &session, None);
    a.quiet();
    assert_eq!(starred(&a, &session), None);
}

#[test]
fn the_meta_json_star_shows_until_meta_changed_overrides_it() {
    let rig = Rig::new();
    let (a, session, mica) = agent(&rig, json!({"starred":true}));
    assert_eq!(starred(&a, &session), Some(json!(true)));
    // the event wins over the cached read, and stays after more lines
    mica.says(json!({"type":"meta-changed","starred":false}));
    a.quiet();
    assert_eq!(starred(&a, &session), None);
    mica.says(json!({"type":"cwd-changed","cwd":"ms"}));
    a.event();
    assert_eq!(starred(&a, &session), None);
}

#[test]
fn a_switch_takes_the_new_conversations_star_at_once() {
    let rig = Rig::new();
    convo(&rig, OLDER, json!({}));
    let (a, session, mica) = agent(&rig, json!({}));
    mica.says(json!({"type":"meta-changed","starred":true}));
    a.quiet();
    assert_eq!(starred(&a, &session), Some(json!(true)));
    // to an unstarred conversation: no star, before any `meta-changed`
    mica.says(json!({"type":"conversation-changed","id":"100000","stamp":OLDER_STAMP}));
    a.event();
    assert_eq!(starred(&a, &session), None);
    // and back to one whose meta says starred (as `/star` wrote it)
    convo(&rig, TABS, json!({"starred":true}));
    mica.says(json!({"type":"conversation-changed","id":"tabs","stamp":TABS_STAMP}));
    a.event();
    assert_eq!(starred(&a, &session), Some(json!(true)));
}

#[test]
fn a_meta_changed_before_the_conversation_is_known_still_holds() {
    let rig = Rig::new();
    convo(&rig, TABS, json!({}));
    let a = rig.client();
    let (session, mica) = rig.start(&a);
    mica.says(json!({"type":"meta-changed","starred":true}));
    a.quiet();
    mica.says(json!({"type":"conversation-changed","id":"tabs","stamp":TABS_STAMP}));
    a.event();
    assert_eq!(starred(&a, &session), Some(json!(true)));
}

/// the agent's `stay_awake` as `list` gives it: `None` when absent
fn stay_awake(client: &Watcher, session: &str) -> Option<Value> {
    summary(client, session).get("stay_awake").cloned()
}

#[test]
fn meta_changed_sets_and_clears_stay_awake_beside_the_star() {
    let rig = Rig::new();
    let (a, session, mica) = agent(&rig, json!({"starred":true}));
    assert_eq!(stay_awake(&a, &session), None);
    mica.says(json!({"type":"meta-changed","starred":true,"stay_awake":true}));
    a.quiet();
    assert_eq!(stay_awake(&a, &session), Some(json!(true)));
    // more lines, and a `meta-changed` that leaves it out, keep it
    mica.says(json!({"type":"cwd-changed","cwd":"ms"}));
    a.event();
    mica.says(json!({"type":"meta-changed","starred":false}));
    a.quiet();
    assert_eq!(stay_awake(&a, &session), Some(json!(true)));
    assert_eq!(starred(&a, &session), None);
    // cleared: the key goes, never `false`
    mica.says(json!({"type":"meta-changed","stay_awake":false}));
    a.quiet();
    assert_eq!(stay_awake(&a, &session), None);
}

#[test]
fn a_switch_leaves_stay_awake_behind_and_one_told_early_holds() {
    let rig = Rig::new();
    convo(&rig, OLDER, json!({}));
    convo(&rig, TABS, json!({}));
    let a = rig.client();
    let (session, mica) = rig.start(&a);
    // told before its conversation is known
    mica.says(json!({"type":"meta-changed","stay_awake":true}));
    a.quiet();
    mica.says(json!({"type":"conversation-changed","id":"tabs","stamp":TABS_STAMP}));
    a.event();
    assert_eq!(stay_awake(&a, &session), Some(json!(true)));
    // another conversation starts awake-unset, before its `meta-changed`
    mica.says(json!({"type":"conversation-changed","id":"100000","stamp":OLDER_STAMP}));
    a.event();
    assert_eq!(stay_awake(&a, &session), None);
}

/// 081024 maha-1: an agent named in its microspace's `[agents] standing` has
/// `standing` in its summary, so a client can leave it out of a window
/// close's stops; another conversation of the same session has none, and
/// the key is never `false`
#[test]
fn a_standing_agents_summary_says_standing() {
    let rig = Rig::new();
    let config = convos(rig.root.path()).parent().unwrap().join("config.toml");
    std::fs::write(config, "[agents]\nstanding = [\"tabs\"]\n").unwrap();
    convo(&rig, OLDER, json!({}));
    let (a, session, mica) = agent(&rig, json!({}));
    assert_eq!(summary(&a, &session).get("standing"), Some(&json!(true)));
    // a switch to a conversation the list doesn't name
    mica.says(json!({"type":"conversation-changed","id":"100000","stamp":OLDER_STAMP}));
    a.event();
    assert_eq!(summary(&a, &session).get("standing"), None);
}
