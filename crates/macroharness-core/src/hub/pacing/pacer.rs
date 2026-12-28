//! The pacer's calculation, pure: every input is passed in (the figures, the
//! spend, the agents in a turn, the time as epoch seconds), so the tests run
//! it on a fake clock. The hub's side (`hub::pacing`) feeds it and acts on
//! its answer. The design: the suite's design repo's
//! `docs/2026-11-28-pace-to-quota-design.md`, "The calculation".
//!
//! - **Per window:** budget left `b = (1 - reserve) - u`, time left
//!   `T = resets_at - now` (at least a minute), so the spend allowed is
//!   `s = b / T`; the rate is the rise between the oldest and the newest
//!   figure within the window's slope (20 minutes; 2 hours for `seven_day`),
//!   and a turn's rate `r` is it over the average agents in a turn then; the
//!   window allows `floor(s / r)` slots, at least 1 and at most `max_slots`;
//!   0 when `b <= 0` (the reserve) or when it is rejected with its reset ahead
//!   (the credit rule may allow `max_slots`, with extra usage open)
//! - **The reserve:** the config's, or the input's when it gives one (0
//!   while another of `[pacing] accounts` is free to switch to, so each
//!   account is used to 100% and the reserve is kept on the last; 091334)
//! - **The least over the windows wins;** with no window at all, `api_slots`
//! - **An untrusted rate** (no rise, no time, no agent in a turn): `max_slots`
//!   under 80%, else 1
//! - **Learning:** after a start, at most 2 until fresh figures span 5 minutes
//! - **Steadiness:** a fall of at most 1 a minute (0 at once), a rise of at
//!   most 1 every 2 minutes; a window out, the first compute after one was
//!   out (151620), or a change of policy, override or account goes straight
//!   to its value
//! - **Kept** (`Kept`, `pacing.json`): the policy chosen, the override, the
//!   recent figures and the day's spend at its start

use std::collections::BTreeMap;

use microprotocol::pacing::{Change, Length, Override, Pacing, Policy, Reason, Speed, Target};
use microprotocol::ui_events::{UsageLimits, UsageSpend};
use serde::{Deserialize, Serialize};

/// the most slots while the pacer learns the rate after a start
pub const LEARN_SLOTS: u32 = 2;
/// how long fresh figures must span to end the learning, in seconds
pub const LEARN_SPAN: i64 = 300;
/// at or over this share, an untrusted rate allows 1 slot
const COLD_HIGH: f64 = 0.8;
/// a smaller rise is no rate (the figures move in steps of 1%)
const MIN_RISE: f64 = 0.01;
/// the least time left counted, in seconds
const MIN_LEFT: i64 = 60;
/// a fall of one slot at most this often, in seconds
const FALL_EVERY: i64 = 60;
/// a rise of one slot at most this often, in seconds
const RISE_EVERY: i64 = 120;
/// an override until the reset, with no 5-hour reset known
const FIVE_HOURS: i64 = 5 * 3600;
/// the longest slope: the load is kept for twice it
const LONGEST_SLOPE: i64 = 7200;

/// the windows paced: the account's own 5-hour and weekly ones; another
/// (a model's weekly window, say) is neither sampled nor a target, though a
/// figure rejected as a whole still is
const PACED: &[&str] = &["five_hour", "seven_day"];

/// the window is one the pacer paces
pub fn paced(window: &str) -> bool {
    PACED.contains(&window)
}

/// a window's slope, in seconds: how far back its rate is measured
pub fn slope_of(window: &str) -> i64 {
    match window {
        "seven_day" => LONGEST_SLOPE,
        _ => 1200,
    }
}

/// `[pacing]`, with the defaults filled in
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub policy: Policy,
    pub max_slots: u32,
    pub reserve: f64,
    pub credit_per_day: f64,
    pub api_slots: u32,
}

impl Default for Config {
    /// shipped `off`: the pacer shows its calculation and holds nothing
    fn default() -> Self {
        Self {
            policy: Policy::Off,
            max_slots: 8,
            reserve: 0.10,
            credit_per_day: 0.0,
            api_slots: 4,
        }
    }
}

/// one window's recent figures
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Series {
    /// the reset they lead to: another clears them
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<i64>,
    /// the account they are for: another clears them
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// `(observed_at, utilization)`, oldest first
    #[serde(default)]
    pub points: Vec<(i64, f64)>,
}

/// the extra-usage spend at the start of the system's local day
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Day {
    /// the local day (days since the epoch at the system's offset, as the
    /// caller counts them; UTC when the system gives none)
    pub day: i64,
    pub currency: String,
    /// `used` then, in major units
    pub start: f64,
}

/// what `pacing.json` keeps, so a relaunch keeps it
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Kept {
    /// the policy chosen in the apps; none: the config's
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<Policy>,
    #[serde(default, rename = "override", skip_serializing_if = "Option::is_none")]
    pub r#override: Option<Override>,
    /// by `source/window`
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub samples: BTreeMap<String, Series>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub day: Option<Day>,
}

/// what one calculation reads
#[derive(Debug, Clone, Copy)]
pub struct Input<'a> {
    /// the current figures, one per source
    pub figures: &'a [UsageLimits],
    /// the current extra-usage spend, if any
    pub spend: Option<&'a UsageSpend>,
    /// the agents in a turn
    pub in_use: u32,
    /// the agents waiting for a slot: held, or granted (or let through) and
    /// not yet in a turn
    pub wanting: u32,
    /// the system's local day, for the credit rule
    pub today: i64,
    /// the active account, if known: a switch takes the new account's
    /// slots at once
    pub account: Option<&'a str>,
    /// the reserve to keep, when not the config's
    pub reserve: Option<f64>,
}

/// the slots shown, for the steadiness
#[derive(Debug, Clone, PartialEq)]
struct Shown {
    slots: u32,
    at: i64,
    mode: (Policy, Option<Override>, Option<String>),
    /// a window was out: the first compute with none out shows the target
    /// at once (151620)
    out: bool,
}

/// one window's answer
struct Allowed {
    slots: u32,
    reason: Reason,
    name: String,
    /// the budget is gone or the window rejected: `maximum` gives way
    out: bool,
}

/// the pacer
#[derive(Debug, Clone)]
pub struct Pacer {
    pub config: Config,
    kept: Kept,
    /// `(at, in a turn)`, oldest first
    load: Vec<(i64, u32)>,
    started_at: i64,
    learned: bool,
    shown: Option<Shown>,
}

impl Pacer {
    pub fn new(config: Config, kept: Kept, now: i64) -> Self {
        Self {
            config,
            kept,
            load: Vec::new(),
            started_at: now,
            learned: false,
            shown: None,
        }
    }

    pub fn kept(&self) -> &Kept {
        &self.kept
    }

    /// the policy chosen: the apps', else the config's
    pub fn chosen(&self) -> Policy {
        self.kept.policy.unwrap_or(self.config.policy)
    }

    /// the policy in force: the override's, else the one chosen
    pub fn effective(&self) -> Policy {
        self.kept.r#override.as_ref().map_or(self.chosen(), |o| o.policy)
    }

    /// when the override ends, if there is one
    #[cfg(test)]
    pub fn override_until(&self) -> Option<i64> {
        self.kept.r#override.as_ref().map(|o| o.until)
    }

    /// apply a change from `by` (`human`, or an agent's address)
    pub fn change(&mut self, change: Change, by: &str, now: i64) -> Result<(), String> {
        change.check()?;
        match change {
            Change::Policy(policy) => {
                self.kept.policy = Some(policy);
                self.kept.r#override = None;
            }
            Change::Override { policy, length } => {
                let until = match length {
                    Length::Minutes30 => now + 1800,
                    Length::Hour1 => now + 3600,
                    _ => self.five_hour_reset(now).unwrap_or(now + FIVE_HOURS),
                };
                self.kept.r#override = Some(Override {
                    policy,
                    until,
                    by: by.to_owned(),
                });
            }
            Change::Back => self.kept.r#override = None,
            Change::Other => return Err("nothing to apply".into()),
        }
        Ok(())
    }

    /// end an override whose time is up: the one ended
    pub fn expire(&mut self, now: i64) -> Option<Override> {
        if self.kept.r#override.as_ref().is_some_and(|o| o.until <= now) {
            return self.kept.r#override.take();
        }
        None
    }

    /// the 5-hour window's next reset, from the figures kept
    fn five_hour_reset(&self, now: i64) -> Option<i64> {
        self.kept
            .samples
            .iter()
            .filter(|(key, _)| key.ends_with("/five_hour"))
            .filter_map(|(_, series)| series.resets_at)
            .filter(|at| *at > now)
            .min()
    }

    /// note the agents in a turn: on a change, and once a minute
    pub fn record_load(&mut self, now: i64, in_turn: u32) {
        let due = self
            .load
            .last()
            .is_none_or(|&(at, n)| n != in_turn || now - at >= 60);
        if due {
            self.load.push((now, in_turn));
        }
        // keep twice the longest slope, and the one before it (the value then)
        let cut = now - 2 * LONGEST_SLOPE;
        let before = self.load.iter().take_while(|(at, _)| *at < cut).count();
        if before > 1 {
            self.load.drain(..before - 1);
        }
    }

    /// take in the figures: a sample per window, a series cleared by a new
    /// reset, a fall, a reset past or another account
    pub fn observe(&mut self, figures: &[UsageLimits], now: i64) {
        for limits in figures {
            for window in limits.windows.iter().filter(|window| paced(&window.name)) {
                let Some(u) = window.fraction() else {
                    continue;
                };
                let resets_at = window.resets_at.or(limits.resets_at);
                let key = format!("{}/{}", limits.source, window.name);
                let series = self.kept.samples.entry(key).or_default();
                let fell = series.points.last().is_some_and(|&(_, last)| u < last);
                let past = resets_at.is_some_and(|at| at <= now);
                if fell || past || series.resets_at != resets_at || series.account != limits.account {
                    series.points.clear();
                }
                series.resets_at = resets_at;
                series.account = limits.account.clone();
                if past {
                    continue;
                }
                if !series.points.iter().any(|&(at, _)| at == limits.observed_at) {
                    series.points.push((limits.observed_at, u));
                    series.points.sort_by_key(|&(at, _)| at);
                }
                let cut = now - 2 * slope_of(&window.name);
                series.points.retain(|&(at, _)| at >= cut);
            }
        }
        self.kept.samples.retain(|_, series| !series.points.is_empty() || series.resets_at.is_some());
    }

    /// whether fresh figures (seen since the start) span the learning time
    fn learned(&mut self) -> bool {
        if !self.learned {
            let started = self.started_at;
            self.learned = self.kept.samples.values().any(|series| {
                let fresh: Vec<i64> = series
                    .points
                    .iter()
                    .map(|&(at, _)| at)
                    .filter(|at| *at >= started)
                    .collect();
                match (fresh.first(), fresh.last()) {
                    (Some(first), Some(last)) => last - first >= LEARN_SPAN,
                    _ => false,
                }
            });
        }
        self.learned
    }

    /// the agents in a turn at `at`: the last note then, else the first
    fn load_at(&self, at: i64) -> f64 {
        let value = self
            .load
            .iter()
            .rev()
            .find(|(t, _)| *t <= at)
            .or(self.load.first())
            .map_or(0, |&(_, n)| n);
        f64::from(value)
    }

    /// the average agents in a turn between two times, weighted by time
    #[allow(clippy::cast_precision_loss)]
    fn average_load(&self, from: i64, to: i64) -> f64 {
        if to <= from {
            return self.load_at(to);
        }
        let (mut total, mut t, mut value) = (0.0, from, self.load_at(from));
        for &(at, n) in self.load.iter().filter(|(at, _)| *at > from && *at < to) {
            total += value * (at - t) as f64;
            t = at;
            value = f64::from(n);
        }
        total += value * (to - t) as f64;
        total / (to - from) as f64
    }

    /// a window's rate, per second, and the agents in a turn behind it;
    /// none when it can't be trusted
    #[allow(clippy::cast_precision_loss)]
    fn rate(&self, key: &str, window: &str, now: i64) -> Option<(f64, f64)> {
        let series = self.kept.samples.get(key)?;
        let from = now - slope_of(window);
        let mut points = series.points.iter().filter(|(at, _)| *at >= from);
        let &(t_old, u_old) = points.next()?;
        let &(t_new, u_new) = points.next_back()?;
        let (dt, rise) = (t_new - t_old, u_new - u_old);
        if dt <= 0 || rise < MIN_RISE {
            return None;
        }
        let agents = self.average_load(t_old, t_new);
        (agents > 0.0).then_some((rise / dt as f64, agents))
    }

    /// the credit rule for a rejected window: with extra usage open, the
    /// most slots, until the day's spend reaches `credit_per_day` (a daily
    /// cap when over 0; an unknown spend counts as reached); with it
    /// closed, none
    fn credit(&self, limits: &UsageLimits, spent: Option<f64>) -> (u32, Reason) {
        if !overage_open(limits) {
            return (0, Reason::Window);
        }
        let cap = self.config.credit_per_day;
        if cap > 0.0 && spent.is_none_or(|spent| spent >= cap) {
            (0, Reason::Credit)
        } else {
            (self.config.max_slots.max(1), Reason::Credit)
        }
    }

    /// the day's spend so far, in major units, keeping the day's start
    fn spent_today(&mut self, spend: Option<&UsageSpend>, today: i64) -> Option<f64> {
        let used = spend?.used.as_ref()?;
        #[allow(clippy::cast_precision_loss)]
        let major = used.amount_minor as f64 / 10f64.powi(i32::try_from(used.exponent).unwrap_or(0));
        let fresh = self.kept.day.as_ref().is_none_or(|day| {
            day.day != today || day.currency != used.currency || major < day.start
        });
        if fresh {
            self.kept.day = Some(Day {
                day: today,
                currency: used.currency.clone(),
                start: major,
            });
        }
        self.kept.day.as_ref().map(|day| major - day.start)
    }

    /// work out the pacing now
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_precision_loss)]
    pub fn compute(&mut self, input: Input<'_>, now: i64) -> Pacing {
        self.observe(input.figures, now);
        self.record_load(now, input.in_use);
        let spent = self.spent_today(input.spend, input.today);
        let max_slots = self.config.max_slots.max(1);
        let reserve = input.reserve.unwrap_or(self.config.reserve);
        let target = round3(1.0 - reserve);
        let mut windows = Vec::new();
        let mut least: Option<Allowed> = None;
        let mut any_out = false;
        let mut take = |allowed: Allowed, least: &mut Option<Allowed>| {
            any_out |= allowed.out;
            // on equal slots, the window out names the reason
            let first = |l: &Allowed| allowed.slots < l.slots || (allowed.slots == l.slots && allowed.out && !l.out);
            if least.as_ref().is_none_or(first) {
                *least = Some(allowed);
            }
        };
        for limits in input.figures {
            let ahead = |at: Option<i64>| at.is_none_or(|at| at > now);
            let all_rejected = limits.status.as_deref() == Some("rejected") && ahead(limits.resets_at);
            let mut named = false;
            // a window not paced is skipped before it is named, so a figure
            // rejected as a whole on it still meets the credit rule below
            for window in limits.windows.iter().filter(|window| paced(&window.name)) {
                let resets_at = window.resets_at.or(limits.resets_at);
                let limiting = limits.limiting_window.as_deref() == Some(window.name.as_str());
                named |= limiting;
                let rejected = (window.status.as_deref() == Some("rejected") || (all_rejected && limiting))
                    && ahead(resets_at);
                let u = window.fraction();
                if rejected {
                    let (slots, reason) = self.credit(limits, spent);
                    if u.is_some() {
                        windows.push(Target {
                            name: window.name.clone(),
                            target: number(target),
                            projected: None,
                            resets_at,
                            slots: Some(slots),
                            reason: Some(reason),
                        });
                    }
                    take(Allowed { slots, reason, name: window.name.clone(), out: true }, &mut least);
                    continue;
                }
                let Some(mut u) = u else {
                    continue;
                };
                if resets_at.is_some_and(|at| at <= now) {
                    u = 0.0;
                }
                let b = (1.0 - reserve) - u;
                let left = resets_at.map(|at| (at - now).max(MIN_LEFT));
                let key = format!("{}/{}", limits.source, window.name);
                let rate = self.rate(&key, &window.name, now);
                let mut projected = None;
                let (slots, reason, out) = if b <= 0.0 {
                    (0, Reason::Reserve, true)
                } else {
                    match (rate, left) {
                        (Some((rate, agents)), Some(left)) => {
                            projected = number(round3(u + rate * left as f64));
                            let per_turn = rate / agents;
                            let allowed = (b / left as f64) / per_turn;
                            let slots = allowed.floor().clamp(1.0, f64::from(max_slots)) as u32;
                            (slots, Reason::Window, false)
                        }
                        _ if u < COLD_HIGH => (max_slots, Reason::Learning, false),
                        _ => (1, Reason::Learning, false),
                    }
                };
                windows.push(Target {
                    name: window.name.clone(),
                    target: number(target),
                    projected,
                    resets_at,
                    slots: Some(slots),
                    reason: Some(reason),
                });
                take(Allowed { slots, reason, name: window.name.clone(), out }, &mut least);
            }
            if all_rejected && !named {
                let (slots, reason) = self.credit(limits, spent);
                let name = limits.limiting_window.clone().unwrap_or_else(|| limits.source.clone());
                // a row of its own, so the figure's slots show beside the windows'
                windows.push(Target {
                    name: name.clone(),
                    target: number(target),
                    projected: None,
                    resets_at: limits.resets_at,
                    slots: Some(slots),
                    reason: Some(reason),
                });
                take(Allowed { slots, reason, name, out: true }, &mut least);
            }
        }
        let effective = self.effective();
        let (mut slots, mut reason, limiting_window) = match least {
            Some(allowed) => (allowed.slots, allowed.reason, Some(allowed.name)),
            None => (self.config.api_slots.max(1), Reason::Api, None),
        };
        match effective {
            Policy::Economy => slots = slots.min(1),
            Policy::Maximum if !any_out => slots = max_slots,
            _ => {}
        }
        let learning = reason != Reason::Api
            && matches!(effective, Policy::Finish | Policy::Off)
            && !self.learned();
        if learning && slots > LEARN_SLOTS {
            slots = LEARN_SLOTS;
            reason = Reason::Learning;
        }
        // with a window out, the window decided the slots, whatever the
        // policy in force: it keeps the reason, and the speed is worked
        // out as for `finish` (the policy gives way)
        if slots > 0 && !any_out {
            if self.kept.r#override.is_some() {
                reason = Reason::Override;
            } else if matches!(effective, Policy::Economy | Policy::Maximum) {
                reason = Reason::Policy;
            }
        }
        let slots = self.steady(slots, effective, input.account, any_out, now);
        let speed = if slots == 0 {
            Speed::Stopped
        } else if effective == Policy::Maximum && !any_out {
            Speed::Maximum
        } else if effective == Policy::Economy && !any_out {
            Speed::Economy
        } else if input.in_use + input.wanting > slots {
            Speed::Slowing
        } else {
            Speed::OnCourse
        };
        Pacing {
            policy: self.chosen(),
            r#override: self.kept.r#override.clone(),
            speed,
            slots,
            in_use: input.in_use,
            reason,
            limiting_window,
            windows,
            observed_at: now,
            max_slots: Some(max_slots),
            api_slots: Some(self.config.api_slots.max(1)),
            wanting: Some(input.wanting),
            reserve: number(reserve),
            credit_per_day: number(self.config.credit_per_day),
            spent_today: spent.and_then(|spent| number(round3(spent))),
            // the hub's: the switch of `[pacing] accounts` (`pacing::switch`)
            account_switch: None,
        }
    }

    /// the slots shown, moved toward the target at the steady pace; a
    /// window out, the first compute after one was out (a lift), or a
    /// change of policy, override or account, shows the target at once
    fn steady(&mut self, target: u32, effective: Policy, account: Option<&str>, any_out: bool, now: i64) -> u32 {
        use std::cmp::Ordering;
        let mode = (effective, self.kept.r#override.clone(), account.map(str::to_owned));
        let slots = match &self.shown {
            Some(shown) if shown.mode == mode && !any_out && !shown.out => {
                let since = now - shown.at;
                match target.cmp(&shown.slots) {
                    Ordering::Equal => shown.slots,
                    Ordering::Less if target == 0 => 0,
                    Ordering::Less if since >= FALL_EVERY => shown.slots - 1,
                    Ordering::Greater if since >= RISE_EVERY => shown.slots + 1,
                    _ => shown.slots,
                }
            }
            _ => target,
        };
        let moved = self
            .shown
            .as_ref()
            .is_none_or(|shown| shown.slots != slots || shown.mode != mode || shown.out != any_out);
        if moved {
            self.shown = Some(Shown {
                slots,
                at: now,
                mode,
                out: any_out,
            });
        }
        slots
    }
}

/// extra usage is open on the figure: in use, or allowed (`allowed`,
/// `allowed_warning`); a figure with none (the API, an old MICA) is closed
pub(in crate::hub) fn overage_open(limits: &UsageLimits) -> bool {
    limits.overage.as_ref().is_some_and(|overage| {
        overage.in_use == Some(true)
            || matches!(overage.status.as_deref(), Some("allowed" | "allowed_warning"))
    })
}

/// rounded to 3 decimals
fn round3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

fn number(x: f64) -> Option<serde_json::Number> {
    serde_json::Number::from_f64(x)
}

/// who waits for a slot, in the order of the grant: engineers, then
/// reviewers, then helpers
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Class {
    Engineer,
    Reviewer,
    Helper,
}

/// one held agent, as the grant ranks it
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Waiting {
    pub class: Class,
    /// it has finished a turn in this process: its cache may still be warm
    pub warm: bool,
    /// held since, epoch seconds
    pub since: i64,
}

impl Waiting {
    /// the grant's order: by class, warm first, then the longest waiting
    pub fn rank(&self) -> (Class, bool, i64) {
        (self.class, !self.warm, self.since)
    }
}

#[cfg(test)]
mod tests;
