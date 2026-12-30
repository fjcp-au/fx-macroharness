//! A pending stop told to the running agent (item 033259): the
//! `stop-pending` line, sent only to a MICA that names the feature.

use super::starting::answer;
use super::stopping::{rig_with, running};
use super::viewer::sent_up;
use super::*;

const BOSS: &str = "2026-11-13-080000+1100";
const TABS: &str = "2026-11-13-100000+1100";

/// MICA says hello, naming `stop-pending` or not
fn hello(mica: &Fake, hears: bool) {
    let features: &[&str] = if hears { &["stop-pending"] } else { &[] };
    mica.says(json!({"type":"hello","protocol":2,"version":"t","features":features}));
}

/// the `active` values of the `stop-pending` lines this MICA was sent, in order
fn told(mica: &Fake) -> Vec<bool> {
    sent_up(mica)
        .iter()
        .filter(|line| line["type"] == "stop-pending")
        .map(|line| line["active"].as_bool().unwrap())
        .collect()
}

/// `boss` stops the agent `name`
fn boss_stops(boss: &Fake, name: &str) {
    boss.says(json!({"type":"stop-after-turn","req":"st","agent":name}));
    assert_eq!(answer(boss, "st")["ok"], true);
}

#[test]
fn a_pending_stop_is_told_and_a_carry_on_withdraws_it() {
    let rig = rig_with(|_| {});
    let (_, boss) = running(&rig, BOSS, "boss");
    let (_, tabs) = running(&rig, TABS, "tabs");
    hello(&tabs, true);
    // mid-turn: no prompt line, so the stop is pending
    boss_stops(&boss, "tabs");
    wait_for("the pending line", || told(&tabs) == vec![true]);
    let a = rig.client();
    a.settle();
    a.send(json!({"type":"carry-on","agent":"ms/tabs"}));
    wait_for("the withdrawal", || told(&tabs) == vec![true, false]);
}

#[test]
fn reaching_the_prompt_withdraws_it() {
    let rig = rig_with(|_| {});
    let (_, boss) = running(&rig, BOSS, "boss");
    let (_, tabs) = running(&rig, TABS, "tabs");
    hello(&tabs, true);
    boss_stops(&boss, "tabs");
    wait_for("the pending line", || told(&tabs) == vec![true]);
    tabs.says(prompt());
    wait_for("the withdrawal", || told(&tabs) == vec![true, false]);
}

#[test]
fn a_new_session_that_names_the_feature_is_told_at_its_hello() {
    let rig = rig_with(|_| {});
    let (_, boss) = running(&rig, BOSS, "boss");
    let (_, tabs) = running(&rig, TABS, "tabs");
    hello(&tabs, true);
    boss_stops(&boss, "tabs");
    wait_for("the pending line", || told(&tabs) == vec![true]);
    // its MICA exits (the mark stays) and the agent is started again
    rig.fake(1).events.exited(Some(0));
    let a = rig.client();
    a.settle();
    let (_, again) = rig.start(&a);
    again.says(json!({"type":"conversation-changed","id":"tabs","stamp":TABS}));
    a.settle();
    assert!(told(&again).is_empty(), "nothing before its hello");
    hello(&again, true);
    wait_for("the pending line", || told(&again) == vec![true]);
}

#[test]
fn an_older_mica_is_sent_nothing() {
    let rig = rig_with(|_| {});
    let (_, boss) = running(&rig, BOSS, "boss");
    let (_, tabs) = running(&rig, TABS, "tabs");
    hello(&tabs, false);
    boss_stops(&boss, "tabs");
    let a = rig.client();
    a.settle();
    a.send(json!({"type":"carry-on","agent":"ms/tabs"}));
    a.settle();
    assert!(told(&tabs).is_empty());
}
