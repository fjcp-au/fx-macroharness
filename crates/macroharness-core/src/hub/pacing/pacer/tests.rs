//! The pacer on a fake clock: every time is epoch seconds passed in

use serde_json::json;

use super::*;

const SOURCE: &str = "claude-subscription";

/// one source's figures: `(window, utilization, resets_at, status)`
fn figures(observed_at: i64, windows: &[(&str, f64, i64, &str)]) -> UsageLimits {
    let windows: Vec<_> = windows
        .iter()
        .map(|(name, u, resets_at, status)| {
            json!({"name": name, "utilization": u, "resets_at": resets_at, "status": status})
        })
        .collect();
    serde_json::from_value(json!({"source": SOURCE, "observed_at": observed_at, "windows": windows})).unwrap()
}

fn spend(used_minor: i64) -> UsageSpend {
    serde_json::from_value(json!({
        "source": SOURCE, "fetched_at": 0,
        "used": {"amount_minor": used_minor, "currency": "USD", "exponent": 2}
    }))
    .unwrap()
}

fn config() -> Config {
    Config {
        policy: Policy::Finish,
        ..Config::default()
    }
}

fn input(figures: &[UsageLimits], in_use: u32) -> Input<'_> {
    Input {
        figures,
        spend: None,
        in_use,
        wanting: 0,
        today: 0,
        account: None,
        reserve: None,
    }
}

/// a pacer that has seen a rise from `from` to `to` over 20 minutes with
/// one agent in a turn, the 5-hour window resetting at `resets_at`
fn learned(from: f64, to: f64, resets_at: i64) -> Pacer {
    let mut pacer = Pacer::new(config(), Kept::default(), 0);
    pacer.record_load(0, 1);
    pacer.observe(&[figures(0, &[("five_hour", from, resets_at, "allowed")])], 0);
    pacer.observe(&[figures(1200, &[("five_hour", to, resets_at, "allowed")])], 1200);
    pacer
}

#[test]
fn the_worked_example_one_slot_with_two_hours_left_six_with_twenty_minutes() {
    // 50% used, 10% reserve, 0.3% a minute for one agent
    let mut pacer = learned(0.44, 0.50, 1200 + 7200);
    let now = figures(1200, &[("five_hour", 0.50, 1200 + 7200, "allowed")]);
    let pacing = pacer.compute(input(&[now], 1), 1200);
    assert_eq!(pacing.slots, 1);
    assert_eq!(pacing.reason, Reason::Window);
    assert_eq!(pacing.limiting_window.as_deref(), Some("five_hour"));
    assert_eq!(pacing.speed, Speed::OnCourse);
    let target = &pacing.windows[0];
    assert_eq!(target.target_fraction(), Some(0.9));
    // 50% + 0.3% a minute for 120 minutes
    assert_eq!(target.projected_fraction(), Some(0.86));
    let mut pacer = learned(0.44, 0.50, 1200 + 1200);
    let now = figures(1200, &[("five_hour", 0.50, 1200 + 1200, "allowed")]);
    assert_eq!(pacer.compute(input(&[now], 1), 1200).slots, 6);
}

#[test]
fn the_rate_is_per_agent_in_a_turn() {
    // the same rise from two agents is half the rate each: twice the slots
    let mut pacer = Pacer::new(config(), Kept::default(), 0);
    pacer.record_load(0, 2);
    pacer.observe(&[figures(0, &[("five_hour", 0.44, 2400, "allowed")])], 0);
    let now = figures(1200, &[("five_hour", 0.50, 2400, "allowed")]);
    assert_eq!(pacer.compute(input(&[now], 2), 1200).slots, 8);
}

#[test]
fn the_least_window_wins_and_names_itself() {
    let mut pacer = Pacer::new(config(), Kept::default(), 0);
    pacer.record_load(0, 1);
    let at = |t: i64, u5: f64, u7: f64| {
        figures(t, &[("five_hour", u5, 2400, "allowed"), ("seven_day", u7, 600_000, "allowed")])
    };
    pacer.observe(&[at(0, 0.44, 0.85)], 0);
    let pacing = pacer.compute(input(&[at(1200, 0.50, 0.95)], 1), 1200);
    // seven_day is past its reserve
    assert_eq!(pacing.slots, 0);
    assert_eq!(pacing.reason, Reason::Reserve);
    assert_eq!(pacing.limiting_window.as_deref(), Some("seven_day"));
    assert_eq!(pacing.speed, Speed::Stopped);
    assert_eq!(pacing.windows.len(), 2);
}

#[test]
fn only_the_five_hour_and_weekly_windows_are_paced() {
    let mut pacer = learned(0.44, 0.50, 2400);
    let at = |t: i64, opus: &str| {
        figures(t, &[("five_hour", 0.50, 2400, "allowed"), ("seven_day_opus", 0.97, 600_000, opus)])
    };
    pacer.observe(&[at(1200, "rejected")], 1200);
    assert!(pacer.kept.samples.keys().all(|key| key.ends_with("/five_hour")), "{:?}", pacer.kept.samples);
    // a model's window past its reserve, even rejected, holds nothing
    let pacing = pacer.compute(input(&[at(1200, "rejected")], 1), 1200);
    assert_eq!((pacing.slots, pacing.reason), (6, Reason::Window));
    assert_eq!(pacing.windows.len(), 1);
    // a figure rejected as a whole on it still meets the credit rule (no
    // overage: it stops)
    let mut whole = at(1210, "rejected");
    whole.status = Some("rejected".into());
    whole.limiting_window = Some("seven_day_opus".into());
    whole.resets_at = Some(600_000);
    let pacing = pacer.compute(input(&[whole], 1), 1210);
    assert_eq!((pacing.slots, pacing.reason), (0, Reason::Window));
    assert_eq!(pacing.limiting_window.as_deref(), Some("seven_day_opus"));
}

#[test]
fn the_reserve_stops_at_once_even_from_a_higher_value() {
    let mut pacer = learned(0.44, 0.50, 2400);
    let now = figures(1200, &[("five_hour", 0.50, 2400, "allowed")]);
    assert_eq!(pacer.compute(input(&[now], 1), 1200).slots, 6);
    let now = figures(1210, &[("five_hour", 0.92, 2400, "allowed")]);
    let pacing = pacer.compute(input(&[now], 1), 1210);
    assert_eq!((pacing.slots, pacing.reason, pacing.speed), (0, Reason::Reserve, Speed::Stopped));
}

/// another account free to switch to: the input's reserve of 0 (091334)
#[test]
fn a_reserve_given_in_the_input_takes_the_place_of_the_config_s() {
    let mut pacer = learned(0.44, 0.50, 2400);
    let now = figures(1210, &[("five_hour", 0.92, 2400, "allowed")]);
    let pacing = pacer.compute(Input { reserve: Some(0.0), ..input(&[now], 1) }, 1210);
    assert_ne!(pacing.reason, Reason::Reserve);
    assert!(pacing.slots > 0);
    // at 100%: stopped
    let now = figures(1220, &[("five_hour", 1.0, 2400, "allowed")]);
    let pacing = pacer.compute(Input { reserve: Some(0.0), ..input(&[now], 1) }, 1220);
    assert_eq!((pacing.slots, pacing.reason), (0, Reason::Reserve));
}

/// a rejected 5-hour window, with `overage` as given
fn rejected_with(overage: serde_json::Value) -> UsageLimits {
    let mut limits = figures(100, &[("five_hour", 0.5, 5000, "rejected")]);
    limits.overage = serde_json::from_value(overage).unwrap();
    limits
}

#[test]
fn a_rejected_window_stops_unless_extra_usage_is_open() {
    // maximum: no learning cap on the slots
    let maximum = Config { policy: Policy::Maximum, ..config() };
    let mut pacer = Pacer::new(maximum.clone(), Kept::default(), 0);
    for closed in [json!({"in_use": false}), json!({"status": "rejected", "in_use": false}), json!({})] {
        let pacing = pacer.compute(input(&[rejected_with(closed.clone())], 0), 100);
        assert_eq!((pacing.slots, pacing.reason), (0, Reason::Window), "{closed}");
    }
    // open, with no daily cap: the most slots
    for open in [json!({"in_use": true}), json!({"status": "allowed", "in_use": false}), json!({"status": "allowed_warning"})] {
        let pacing = pacer.compute(input(&[rejected_with(open.clone())], 0), 110);
        assert_eq!((pacing.slots, pacing.reason, pacing.speed), (8, Reason::Credit, Speed::OnCourse), "{open}");
    }
    // US$5 a day: the most slots until the day's spend reaches it
    let mut pacer = Pacer::new(Config { credit_per_day: 5.0, ..maximum }, Kept::default(), 0);
    let figures = [rejected_with(json!({"in_use": true}))];
    fn at<'a>(figures: &'a [UsageLimits], used: &'a UsageSpend, today: i64) -> Input<'a> {
        Input { spend: Some(used), today, ..input(figures, 0) }
    }
    let start = spend(1000);
    assert_eq!(pacer.compute(at(&figures, &start, 7), 100).slots, 8);
    let later = spend(1499);
    assert_eq!(pacer.compute(at(&figures, &later, 7), 110).slots, 8);
    let past = spend(1500);
    let pacing = pacer.compute(at(&figures, &past, 7), 120);
    assert_eq!((pacing.slots, pacing.reason), (0, Reason::Credit));
    // a new day starts from that day's spend
    assert_eq!(pacer.compute(at(&figures, &past, 8), 130).slots, 8);
    let more = spend(2100);
    assert_eq!(pacer.compute(at(&figures, &more, 8), 140).slots, 0);
    // a cap with the spend unknown: none
    let pacing = pacer.compute(input(&figures, 0), 150);
    assert_eq!((pacing.slots, pacing.reason), (0, Reason::Credit));
}

#[test]
fn the_reserve_still_stops_with_extra_usage_open() {
    let mut pacer = Pacer::new(Config { policy: Policy::Maximum, ..config() }, Kept::default(), 0);
    let mut full = figures_at_reserve();
    full.overage = serde_json::from_value(json!({"status": "allowed", "in_use": true})).unwrap();
    let pacing = pacer.compute(input(&[full], 1), 100);
    assert_eq!((pacing.slots, pacing.reason, pacing.speed), (0, Reason::Reserve, Speed::Stopped));
}

/// a rejected 5-hour window with overage in use and US$5 a day of credit,
/// of which US$10 of today's start is spent: the credit rule allows the
/// most slots; learned, so no learning cap
fn on_credit(policy: Policy) -> (Pacer, [UsageLimits; 1], UsageSpend) {
    let mut pacer = Pacer::new(Config { policy, credit_per_day: 5.0, ..config() }, Kept::default(), 0);
    pacer.learned = true;
    (pacer, [rejected_with(json!({"in_use": true}))], spend(1000))
}

#[test]
fn maximum_gives_way_to_the_credit_rule_and_names_neither_its_speed_nor_policy() {
    let (mut pacer, figures, used) = on_credit(Policy::Maximum);
    let at = |wanting| Input { spend: Some(&used), wanting, ..input(&figures, 1) };
    let pacing = pacer.compute(at(0), 100);
    assert_eq!((pacing.slots, pacing.reason, pacing.speed), (8, Reason::Credit, Speed::OnCourse));
    assert_eq!(pacing.policy, Policy::Maximum);
    // others held: slowing, as `finish` would say
    let pacing = pacer.compute(at(8), 110);
    assert_eq!((pacing.slots, pacing.reason, pacing.speed), (8, Reason::Credit, Speed::Slowing));
}

#[test]
fn maximum_gives_way_to_a_reserve_reached_and_says_stopped() {
    let mut pacer = Pacer::new(Config { policy: Policy::Maximum, ..config() }, Kept::default(), 0);
    let now = figures(100, &[("five_hour", 0.1, 5000, "allowed"), ("seven_day", 0.95, 600_000, "allowed")]);
    let pacing = pacer.compute(input(&[now], 1), 100);
    assert_eq!((pacing.slots, pacing.reason, pacing.speed), (0, Reason::Reserve, Speed::Stopped));
    assert_eq!(pacing.limiting_window.as_deref(), Some("seven_day"));
    assert_eq!(pacing.policy, Policy::Maximum);
}

#[test]
fn an_override_gives_way_to_a_window_out_and_keeps_the_windows_reason() {
    let (mut pacer, figures, used) = on_credit(Policy::Finish);
    pacer
        .change(Change::Override { policy: Policy::Maximum, length: Length::Hour1 }, microprotocol::agents::STARTER_FELIX, 100)
        .unwrap();
    let pacing = pacer.compute(Input { spend: Some(&used), ..input(&figures, 1) }, 100);
    assert_eq!((pacing.slots, pacing.reason, pacing.speed), (8, Reason::Credit, Speed::OnCourse));
    assert_eq!(pacing.effective_policy(), Policy::Maximum);
    assert!(pacing.r#override.is_some());
    // with no window out, the override still names itself
    let free = [figures_free()];
    let pacing = pacer.compute(input(&free, 1), 110);
    assert_eq!((pacing.reason, pacing.speed), (Reason::Override, Speed::Maximum));
}

#[test]
fn the_off_and_finish_overrides_give_way_to_a_window_out() {
    for (policy, over) in [(Policy::Economy, Policy::Off), (Policy::Maximum, Policy::Finish)] {
        let (mut pacer, figures, used) = on_credit(policy);
        pacer.change(Change::Override { policy: over, length: Length::Hour1 }, microprotocol::agents::STARTER_FELIX, 100).unwrap();
        let pacing = pacer.compute(Input { spend: Some(&used), ..input(&figures, 1) }, 100);
        assert_eq!((pacing.slots, pacing.reason, pacing.speed), (8, Reason::Credit, Speed::OnCourse), "{over:?}");
        assert_eq!(pacing.limiting_window.as_deref(), Some("five_hour"));
        assert_eq!((pacing.effective_policy(), pacing.policy), (over, policy));
        assert!(pacing.r#override.is_some());
    }
}

#[test]
fn maximum_gives_way_to_a_whole_figure_rejected_with_no_window_named() {
    let mut limits = figures(100, &[("five_hour", 0.1, 5000, "allowed")]);
    limits.status = Some("rejected".into());
    limits.resets_at = Some(5000);
    limits.limiting_window = None;
    limits.overage = serde_json::from_value(json!({"in_use": true})).unwrap();
    let config = Config { policy: Policy::Maximum, credit_per_day: 5.0, ..config() };
    let mut pacer = Pacer::new(config, Kept::default(), 0);
    let (figures, used) = ([limits], spend(1000));
    let pacing = pacer.compute(Input { spend: Some(&used), ..input(&figures, 1) }, 100);
    assert_eq!((pacing.slots, pacing.reason, pacing.speed), (8, Reason::Credit, Speed::OnCourse));
    assert_eq!(pacing.limiting_window.as_deref(), Some(SOURCE));
    // the figure gets a row of its own, under the limiting window's name
    let names: Vec<_> = pacing.windows.iter().map(|w| w.name.as_str()).collect();
    assert_eq!(names, ["five_hour", SOURCE]);
    let row = &pacing.windows[1];
    assert_eq!((row.slots, row.reason, row.resets_at, row.projected.as_ref()), (Some(8), Some(Reason::Credit), Some(5000), None));
    assert_eq!(row.target_fraction(), Some(0.9));
}

#[test]
fn the_state_carries_the_config_the_wanting_the_credit_and_each_windows_reason() {
    let (mut pacer, limits, start) = on_credit(Policy::Finish);
    pacer.compute(Input { spend: Some(&start), ..input(&limits, 1) }, 100);
    let later = spend(1125);
    let pacing = pacer.compute(Input { spend: Some(&later), wanting: 3, ..input(&limits, 1) }, 110);
    let shipped = Config::default();
    assert_eq!((pacing.max_slots, pacing.api_slots, pacing.wanting), (Some(shipped.max_slots), Some(shipped.api_slots), Some(3)));
    assert_eq!((pacing.reserve_fraction(), pacing.credit_per_day_major(), pacing.spent_today_major()), (Some(shipped.reserve), Some(5.0), Some(1.25)));
    assert_eq!(pacing.windows[0].reason, Some(Reason::Credit));
    // no spend known: no spent_today; each window names its own reason
    let mut pacer = Pacer::new(config(), Kept::default(), 0);
    let now = figures(100, &[("five_hour", 0.1, 5000, "allowed"), ("seven_day", 0.95, 600_000, "allowed")]);
    let pacing = pacer.compute(input(&[now], 1), 100);
    assert_eq!(pacing.spent_today, None);
    let reasons: Vec<_> = pacing.windows.iter().map(|w| w.reason).collect();
    assert_eq!(reasons, [Some(Reason::Learning), Some(Reason::Reserve)]);
}

#[test]
fn on_equal_slots_the_window_out_names_the_reason() {
    // the 7-day window's cold rule gives 8, as the rejected 5-hour's credit does
    let mut limits = figures(
        100,
        &[("seven_day", 0.5, 600_000, "allowed"), ("five_hour", 0.5, 5000, "rejected")],
    );
    limits.overage = serde_json::from_value(json!({"in_use": true})).unwrap();
    let mut pacer = Pacer::new(Config { credit_per_day: 5.0, ..config() }, Kept::default(), 0);
    pacer.learned = true;
    let (figures, used) = ([limits], spend(1000));
    let pacing = pacer.compute(Input { spend: Some(&used), ..input(&figures, 1) }, 100);
    assert_eq!((pacing.slots, pacing.reason), (8, Reason::Credit));
    assert_eq!(pacing.limiting_window.as_deref(), Some("five_hour"));
}

#[test]
fn with_a_window_out_the_slots_go_to_its_target_at_once() {
    // a steep rate: 1 slot
    let mut pacer = learned(0.44, 0.50, 1200 + 7200);
    let now = figures(1200, &[("five_hour", 0.50, 1200 + 7200, "allowed")]);
    assert_eq!(pacer.compute(input(&[now], 1), 1200).slots, 1);
    // rejected, with extra usage in use: the most slots at once, not one
    // every 2 minutes
    let mut limits = figures(1210, &[("five_hour", 0.5, 1200 + 7200, "rejected")]);
    limits.overage = serde_json::from_value(json!({"in_use": true})).unwrap();
    let pacing = pacer.compute(input(&[limits], 1), 1210);
    assert_eq!((pacing.slots, pacing.reason), (8, Reason::Credit));
}

#[test]
fn a_switch_of_account_takes_the_new_target_at_once() {
    let mut pacer = learned(0.44, 0.50, 2400);
    let at = |t: i64, u: f64| figures(t, &[("five_hour", u, 2400, "allowed")]);
    assert_eq!(pacer.compute(on(&[at(1200, 0.50)], Some("one")), 1200).slots, 6);
    // a worse account: down to its target at once, not one a minute
    let steep = [at(1230, 0.80)];
    let worse = pacer.compute(on(&steep, Some("two")), 1230).slots;
    assert!(worse < 5, "{worse}");
    // a better one: up at once, not one every 2 minutes
    let mut pacer = Pacer::new(config(), Kept::default(), 0);
    let free = |t| figures(t, &[("five_hour", 0.1, 90_000, "allowed")]);
    pacer.observe(&[free(0)], 0);
    let full = [figures(400, &[("five_hour", 0.85, 90_000, "allowed")])];
    assert_eq!(pacer.compute(on(&full, Some("one")), 400).slots, 1);
    let better = pacer.compute(on(&[free(410)], Some("two")), 410).slots;
    assert!(better > 1, "{better}");
}

/// the figures with one agent in a turn on `account`
fn on<'a>(figures: &'a [UsageLimits], account: Option<&'a str>) -> Input<'a> {
    Input { account, ..input(figures, 1) }
}

fn figures_free() -> UsageLimits {
    figures(110, &[("five_hour", 0.1, 90_000, "allowed")])
}

#[test]
fn economy_keeps_its_one_slot_but_gives_way_to_the_window_out() {
    // the credit rule allows the most, economy caps it at 1: the window
    // still names it
    let (mut pacer, figures, used) = on_credit(Policy::Economy);
    let pacing = pacer.compute(Input { spend: Some(&used), wanting: 2, ..input(&figures, 1) }, 100);
    assert_eq!((pacing.slots, pacing.reason, pacing.speed), (1, Reason::Credit, Speed::Slowing));
    // past the reserve: 0, stopped
    let mut pacer = Pacer::new(Config { policy: Policy::Economy, ..config() }, Kept::default(), 0);
    let full = figures_at_reserve();
    let pacing = pacer.compute(input(&[full], 1), 100);
    assert_eq!((pacing.slots, pacing.reason, pacing.speed), (0, Reason::Reserve, Speed::Stopped));
}

fn figures_at_reserve() -> UsageLimits {
    figures(100, &[("five_hour", 0.95, 5000, "allowed")])
}

#[test]
fn a_reset_past_counts_as_nothing_used_and_rejects_no_more() {
    let mut pacer = Pacer::new(config(), Kept::default(), 0);
    let pacing = pacer.compute(input(&[figures(100, &[("five_hour", 0.95, 50, "rejected")])], 0), 100);
    // untrusted rate under 80%, capped while learning
    assert_eq!((pacing.slots, pacing.reason), (LEARN_SLOTS, Reason::Learning));
}

#[test]
fn an_untrusted_rate_takes_the_cold_rule() {
    // learned (fresh figures span 5 minutes), but flat: no rate
    let mut pacer = Pacer::new(config(), Kept::default(), 0);
    pacer.record_load(0, 1);
    pacer.observe(&[figures(0, &[("five_hour", 0.5, 9000, "allowed")])], 0);
    let now = figures(400, &[("five_hour", 0.5, 9000, "allowed")]);
    assert_eq!(pacer.compute(input(&[now], 1), 400).slots, 8);
    let mut pacer = Pacer::new(config(), Kept::default(), 0);
    pacer.observe(&[figures(0, &[("five_hour", 0.8, 9000, "allowed")])], 0);
    let now = figures(400, &[("five_hour", 0.8, 9000, "allowed")]);
    assert_eq!(pacer.compute(input(&[now], 1), 400).slots, 1);
    // a rise with no agent in a turn is no rate either
    let mut pacer = Pacer::new(config(), Kept::default(), 0);
    pacer.record_load(0, 0);
    pacer.observe(&[figures(0, &[("five_hour", 0.3, 9000, "allowed")])], 0);
    let now = figures(400, &[("five_hour", 0.4, 9000, "allowed")]);
    let pacing = pacer.compute(input(&[now], 0), 400);
    assert_eq!(pacing.slots, 8);
    assert_eq!(pacing.windows[0].projected, None);
}

#[test]
fn after_a_start_two_slots_until_fresh_figures_span_five_minutes() {
    // figures kept from before the start are not fresh
    let mut kept = Kept::default();
    kept.samples.insert(
        format!("{SOURCE}/five_hour"),
        Series { resets_at: Some(90_000), account: None, points: vec![(-3000, 0.1)] },
    );
    let mut pacer = Pacer::new(config(), kept, 0);
    let at = |t| figures(t, &[("five_hour", 0.1, 90_000, "allowed")]);
    let pacing = pacer.compute(input(&[at(10)], 0), 10);
    assert_eq!((pacing.slots, pacing.reason), (2, Reason::Learning));
    assert_eq!(pacer.compute(input(&[at(200)], 0), 200).slots, 2);
    // 5 minutes of fresh figures: the cold rule's 8, one more every 2 minutes
    assert_eq!(pacer.compute(input(&[at(310)], 0), 310).slots, 3);
    // maximum isn't capped
    let mut pacer = Pacer::new(Config { policy: Policy::Maximum, ..config() }, Kept::default(), 0);
    let pacing = pacer.compute(input(&[at(10)], 0), 10);
    assert_eq!((pacing.slots, pacing.reason, pacing.speed), (8, Reason::Policy, Speed::Maximum));
}

#[test]
fn no_figures_at_all_give_the_api_slots_uncapped() {
    let mut pacer = Pacer::new(config(), Kept::default(), 0);
    let pacing = pacer.compute(input(&[], 1), 10);
    assert_eq!((pacing.slots, pacing.reason, pacing.limiting_window), (4, Reason::Api, None));
    assert!(pacing.windows.is_empty());
}

#[test]
fn the_slots_fall_one_a_minute_and_rise_one_every_two_but_jump_after_a_window_out() {
    let mut pacer = learned(0.44, 0.50, 2400);
    let at = |t: i64, u: f64| figures(t, &[("five_hour", u, 2400, "allowed")]);
    assert_eq!(pacer.compute(input(&[at(1200, 0.50)], 1), 1200).slots, 6);
    // a steep rise: the target falls to 1, one slot a minute
    let steep = at(1230, 0.80);
    assert_eq!(pacer.compute(input(std::slice::from_ref(&steep), 1), 1230).slots, 6);
    assert_eq!(pacer.compute(input(std::slice::from_ref(&steep), 1), 1260).slots, 5);
    assert_eq!(pacer.compute(input(std::slice::from_ref(&steep), 1), 1290).slots, 5);
    assert_eq!(pacer.compute(input(std::slice::from_ref(&steep), 1), 1320).slots, 4);
    // a new window, its rate not yet known: the cold rule's 8, one more
    // every 2 minutes
    let fresh = |t| figures(t, &[("five_hour", 0.1, 90_000, "allowed")]);
    assert_eq!(pacer.compute(input(&[fresh(1330)], 1), 1330).slots, 4);
    assert_eq!(pacer.compute(input(&[fresh(1440)], 1), 1440).slots, 5);
    assert_eq!(pacer.compute(input(&[fresh(1500)], 1), 1500).slots, 5);
    assert_eq!(pacer.compute(input(&[fresh(1560)], 1), 1560).slots, 6);
    // to 0 at once, and after the window out the target at once (151620)
    let mut pacer = Pacer::new(config(), Kept::default(), 0);
    let free = |t| figures(t, &[("five_hour", 0.1, 90_000, "allowed")]);
    pacer.observe(&[free(0)], 0);
    assert_eq!(pacer.compute(input(&[free(400)], 0), 400).slots, 8);
    let full = figures(410, &[("five_hour", 0.95, 90_000, "allowed")]);
    assert_eq!(pacer.compute(input(&[full], 0), 410).slots, 0);
    let after = |t| figures(t, &[("five_hour", 0.1, 200_000, "allowed")]);
    assert_eq!(pacer.compute(input(&[after(420)], 0), 420).slots, 8);
    assert_eq!(pacer.compute(input(&[after(480)], 0), 480).slots, 8);
    // a change of policy goes straight to its value
    pacer.change(Change::Policy(Policy::Economy), microprotocol::agents::STARTER_FELIX, 550).unwrap();
    assert_eq!(pacer.compute(input(&[after(550)], 0), 550).slots, 1);
}

#[test]
fn after_a_rejected_window_lifts_the_next_compute_shows_the_full_target() {
    // 151620: not 1, then one more every 2 minutes
    let mut pacer = Pacer::new(config(), Kept::default(), 0);
    let free = |t| figures(t, &[("five_hour", 0.1, 90_000, "allowed")]);
    pacer.observe(&[free(0)], 0);
    assert_eq!(pacer.compute(input(&[free(400)], 0), 400).slots, 8);
    let out = figures(410, &[("five_hour", 1.0, 90_000, "rejected")]);
    let pacing = pacer.compute(input(&[out], 0), 410);
    assert_eq!((pacing.slots, pacing.reason), (0, Reason::Window));
    let lifted = |t| figures(t, &[("five_hour", 0.1, 200_000, "allowed")]);
    assert_eq!(pacer.compute(input(&[lifted(420)], 0), 420).slots, 8);
    assert_eq!(pacer.compute(input(&[lifted(430)], 0), 430).slots, 8);
}

#[test]
fn economy_gives_one_slot_and_off_computes_without_holding() {
    let free = |t| figures(t, &[("five_hour", 0.1, 90_000, "allowed")]);
    let mut pacer = Pacer::new(Config { policy: Policy::Economy, ..config() }, Kept::default(), 0);
    let pacing = pacer.compute(input(&[free(10)], 3), 10);
    assert_eq!((pacing.slots, pacing.speed, pacing.reason), (1, Speed::Economy, Reason::Policy));
    let mut pacer = Pacer::new(Config::default(), Kept::default(), 0);
    let pacing = pacer.compute(input(&[free(10)], 3), 10);
    assert_eq!(pacing.policy, Policy::Off);
    assert!(!pacing.holds());
    assert_eq!((pacing.slots, pacing.speed), (2, Speed::Slowing));
}

#[test]
fn slowing_when_more_want_a_slot_than_there_are() {
    let free = |t| figures(t, &[("five_hour", 0.1, 90_000, "allowed")]);
    let mut pacer = Pacer::new(config(), Kept::default(), 0);
    let figures = [free(10)];
    let pacing = pacer.compute(Input { wanting: 1, ..input(&figures, 1) }, 10);
    assert_eq!(pacing.speed, Speed::OnCourse);
    let pacing = pacer.compute(Input { wanting: 2, ..input(&figures, 1) }, 11);
    assert_eq!(pacing.speed, Speed::Slowing);
}

#[test]
fn overrides_last_their_length_and_a_policy_or_back_ends_them() {
    let mut pacer = Pacer::new(config(), Kept::default(), 1000);
    let five = figures(1000, &[("five_hour", 0.1, 9000, "allowed")]);
    pacer.observe(&[five], 1000);
    let set = |pacer: &mut Pacer, length| {
        pacer
            .change(Change::Override { policy: Policy::Maximum, length }, "arch/comms", 1000)
            .unwrap();
        pacer.override_until()
    };
    assert_eq!(set(&mut pacer, Length::Minutes30), Some(2800));
    assert_eq!(set(&mut pacer, Length::Hour1), Some(4600));
    assert_eq!(set(&mut pacer, Length::UntilReset), Some(9000));
    let pacing = pacer.compute(input(&[], 0), 1000);
    assert_eq!(pacing.reason, Reason::Override);
    assert_eq!(pacing.r#override.as_ref().unwrap().by, "arch/comms");
    assert_eq!(pacing.effective_policy(), Policy::Maximum);
    assert_eq!(pacing.policy, Policy::Finish);
    assert_eq!(pacer.expire(8999), None);
    assert_eq!(pacer.expire(9000).map(|o| o.policy), Some(Policy::Maximum));
    assert_eq!(pacer.override_until(), None);
    // no 5-hour reset known: five hours
    let mut pacer = Pacer::new(config(), Kept::default(), 0);
    assert_eq!(set(&mut pacer, Length::UntilReset), Some(1000 + 5 * 3600));
    pacer.change(Change::Back, microprotocol::agents::STARTER_FELIX, 1001).unwrap();
    assert_eq!(pacer.override_until(), None);
    set(&mut pacer, Length::Hour1);
    pacer.change(Change::Policy(Policy::Economy), microprotocol::agents::STARTER_FELIX, 1002).unwrap();
    assert_eq!((pacer.override_until(), pacer.chosen()), (None, Policy::Economy));
    assert!(pacer.change(Change::Other, microprotocol::agents::STARTER_FELIX, 1003).is_err());
}

#[test]
fn a_series_clears_on_a_new_reset_a_fall_or_another_account() {
    let mut pacer = Pacer::new(config(), Kept::default(), 0);
    let key = format!("{SOURCE}/five_hour");
    let points = |pacer: &Pacer| pacer.kept().samples[&key].points.len();
    pacer.observe(&[figures(0, &[("five_hour", 0.2, 9000, "allowed")])], 0);
    pacer.observe(&[figures(0, &[("five_hour", 0.2, 9000, "allowed")])], 0);
    assert_eq!(points(&pacer), 1, "deduplicated on observed_at");
    pacer.observe(&[figures(60, &[("five_hour", 0.3, 9000, "allowed")])], 60);
    assert_eq!(points(&pacer), 2);
    pacer.observe(&[figures(120, &[("five_hour", 0.25, 9000, "allowed")])], 120);
    assert_eq!(points(&pacer), 1, "a fall");
    pacer.observe(&[figures(180, &[("five_hour", 0.3, 9001, "allowed")])], 180);
    assert_eq!(points(&pacer), 1, "a new reset");
    let mut other = figures(240, &[("five_hour", 0.4, 9001, "allowed")]);
    other.account = Some("work".into());
    pacer.observe(&[other], 240);
    assert_eq!(points(&pacer), 1, "another account");
    // older than twice the slope goes (the same account)
    let work = |at: i64, u: f64| {
        let mut limits = figures(at, &[("five_hour", u, 9001, "allowed")]);
        limits.account = Some("work".into());
        limits
    };
    pacer.observe(&[work(2500, 0.5)], 2500);
    assert_eq!(points(&pacer), 2);
    pacer.observe(&[work(4800, 0.6)], 4800);
    assert_eq!(points(&pacer), 2);
    assert_eq!(pacer.kept().samples[&key].points[0].0, 2500);
}

#[test]
fn what_is_kept_round_trips() {
    let mut pacer = Pacer::new(config(), Kept::default(), 0);
    pacer.observe(&[figures(0, &[("five_hour", 0.2, 9000, "allowed")])], 0);
    pacer.change(Change::Override { policy: Policy::Economy, length: Length::Hour1 }, microprotocol::agents::STARTER_FELIX, 0).unwrap();
    let text = serde_json::to_string(pacer.kept()).unwrap();
    assert_eq!(&serde_json::from_str::<Kept>(&text).unwrap(), pacer.kept());
    assert_eq!(serde_json::from_str::<Kept>("{}").unwrap(), Kept::default());
}

#[test]
fn the_grant_ranks_class_then_warm_then_the_longest_waiting() {
    let mut waiting = [
        Waiting { class: Class::Helper, warm: true, since: 1 },
        Waiting { class: Class::Engineer, warm: false, since: 1 },
        Waiting { class: Class::Reviewer, warm: true, since: 9 },
        Waiting { class: Class::Engineer, warm: true, since: 5 },
        Waiting { class: Class::Engineer, warm: false, since: 0 },
    ];
    waiting.sort_by_key(Waiting::rank);
    let order: Vec<_> = waiting.iter().map(|w| (w.class, w.warm, w.since)).collect();
    assert_eq!(
        order,
        [
            (Class::Engineer, true, 5),
            (Class::Engineer, false, 0),
            (Class::Engineer, false, 1),
            (Class::Reviewer, true, 9),
            (Class::Helper, true, 1),
        ]
    );
}
