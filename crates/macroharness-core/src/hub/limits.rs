//! Usage limits, as the hub follows them (mitp 6.6.0, fx-microprotocol's
//! `docs/limits.md`; design: the suite's design repo's
//! `docs/2026-11-26-limits-and-cold-resume-design.md`).
//!
//! - **The notice:** each agent's last `limit` event is kept here by
//!   session (the bare form drops it); the event is also a last value of
//!   the session, relayed to watchers and folded into its summary
//!   (`agent.rs`: state `limited`, and `limit`)
//! - **Mail is held** while an agent is limited (`idle.rs`, `mail.rs`): no
//!   task, carry-on or urgent line goes to it; its mail nudge goes only as
//!   a probe (`resuming.rs`, `limit_probe`); when its limit clears, one
//!   nudge covers what came, unless a probe already took it
//! - **The resume queue** lists each limited folder agent (`resuming.rs`,
//!   `resume_limits`)
//! - **The phones** get one notification per limit (by its source or
//!   provider, kind, window and reset), naming the agents it stopped,
//!   updated in place as more join and cleared quietly when it lifts;
//!   category `limited` (Try now) when the human can lift it (`topup`, or
//!   credit), else `limited-emergency` when it is not the emergency
//!   provider's own and some agent it stopped is in a microspace that names
//!   one (fx-microprotocol's `docs/emergency-provider.md`), else none

use std::collections::BTreeMap;
use std::time::{Duration, UNIX_EPOCH};

use microprotocol::emergency_provider::PUSH_LIMITED_EMERGENCY;
use microprotocol::limits::{Limit, LimitKind, LimitNotice, LimitSummary};
use microprotocol_util::clock::LocalTime;
use serde_json::{json, Value};

use super::push::{COLD_CATEGORY, COLD_COLLAPSE};
use super::Hub;
use macroharness_push::Message;
use macroharness_sessions::agent;
use macroharness_spaces::agents;
use macroharness_wire::wire::SessionId;

/// the category of a limit's alert the human can lift (a top-up, or credit
/// bought): the phone's Try now, a `resume-go` naming each of its `agents`
const LIMITED_CATEGORY: &str = "limited";

/// a limit's alert as the phones last had it
#[derive(Debug, Clone)]
pub(super) struct LimitAlert {
    text: String,
    /// the phones it went to
    alerted: Vec<String>,
    custom: Value,
}

/// one limit's key: what makes two agents' limits the same one
fn key_of(limit: &Limit) -> String {
    format!(
        "{}|{}|{}|{}",
        limit
            .source
            .as_deref()
            .or(limit.provider.as_deref())
            .unwrap_or(""),
        serde_json::to_value(limit.kind)
            .ok()
            .and_then(|kind| kind.as_str().map(str::to_owned))
            .unwrap_or_default(),
        limit.window.as_deref().unwrap_or(""),
        limit.resets_at.map(|at| at.to_string()).unwrap_or_default(),
    )
}

/// a limit's collapse id: short, as APNs takes no more than 64 bytes; a
/// fixed hash (FNV-1a), so a relaunched harness built by another toolchain
/// still replaces the alert in place
fn collapse_of(key: &str) -> String {
    let hash = key.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("limit-{hash:016x}")
}

/// a reset time as the alert says it: `18:20`, or with its day when it is
/// more than a day off
pub(super) fn until_text(resets_at: i64, now: i64) -> String {
    let at = LocalTime::at(UNIX_EPOCH + Duration::from_secs(u64::try_from(resets_at).unwrap_or(0)));
    if resets_at - now > 86_400 {
        at.ymd_hm()
    } else {
        at.hms().get(..5).unwrap_or_default().to_owned()
    }
}

/// what stopped them: `Claude 5-hour window, until 18:20`, `Claude: out of
/// credit`, `anthropic-opus spending cap`
pub(super) fn what_text(limit: &Limit, now: i64) -> String {
    let who = match limit.source.as_deref() {
        Some("claude-subscription") => "Claude".to_owned(),
        Some(source) => source.to_owned(),
        None => limit
            .provider
            .clone()
            .unwrap_or_else(|| "The provider".into()),
    };
    let window = limit.window.as_deref().map(|window| match window {
        "five_hour" => "5-hour window".to_owned(),
        "seven_day" => "7-day window".to_owned(),
        other => format!("{other} window"),
    });
    let what = match limit.kind {
        LimitKind::Window => format!("{who} {}", window.unwrap_or_else(|| "usage window".into())),
        LimitKind::Credit => format!("{who}: out of credit"),
        LimitKind::Cap => format!("{who} spending cap"),
        _ => who,
    };
    match limit.resets_at {
        Some(at) => format!("{what}, until {}", until_text(at, now)),
        None => what,
    }
}

/// the alert: `Usage limit · arch/comms and 3 more stopped · Claude 5-hour
/// window, until 18:20`
pub(super) fn limit_text(names: &[String], limit: &Limit, now: i64) -> String {
    let who = match names {
        [] => "no agent".to_owned(),
        [one] => one.clone(),
        [first, rest @ ..] => format!("{first} and {} more", rest.len()),
    };
    format!("Usage limit · {who} stopped · {}", what_text(limit, now))
}

impl Hub {
    /// an agent's `limit` event (already a last value of its session): kept,
    /// or dropped by the bare form; a limit that clears lets its held mail go
    pub(super) fn limit_seen(&mut self, session: &str, payload: &Value) {
        let notice = payload
            .get("limit")
            .filter(|limit| !limit.is_null())
            .and_then(|limit| serde_json::from_value::<LimitNotice>(limit.clone()).ok());
        let lifted = match notice {
            Some(notice) => {
                self.limits.insert(session.into(), notice);
                // a limit told again: the turn seen did not end answered
                self.resume_limit_told(session);
                false
            }
            None => self.limits.remove(session).is_some(),
        };
        if lifted && self.settings.mail_prompts {
            // one nudge for what came while it was limited
            self.mail_session(session);
        }
        self.resuming.dirty = true;
        self.limits_push();
    }

    /// the session is gone: its limit with it (the phones told, but not as
    /// the harness stops)
    pub(super) fn limits_gone(&mut self, session: &str, quiet: bool) {
        if self.limits.remove(session).is_some() && !quiet {
            self.limits_push();
        }
    }

    /// an agent as a limit's alert names it: its address, else its title
    pub(super) fn label_of(&self, session: &str) -> String {
        let Some(live) = self.sessions.get(session) else {
            return session.to_owned();
        };
        let address = super::resuming::stamp_of(live).and_then(|stamp| {
            let (location, dir) = self.locate(&live.location).ok()?;
            let convos = self.convos(&location, &dir);
            agents::address_in(&convos, &self.code_of(&location), &stamp)
        });
        address.unwrap_or_else(|| self.name(session, live.runtime.summary().as_ref()))
    }

    /// whether the emergency provider could carry one of `sessions`: its
    /// microspace names one
    fn rescuable(&self, sessions: &[SessionId]) -> bool {
        sessions.iter().any(|session| {
            self.sessions
                .get(session)
                .and_then(|live| self.locate(&live.location).ok())
                .is_some_and(|(_, dir)| self.provided_at(&dir))
        })
    }

    /// the limits' alerts, as the notices now have them: a new limit's
    /// alert, a changed one's update in place, a lifted one's quiet end
    pub(super) fn limits_push(&mut self) {
        let now = LocalTime::now().epoch;
        let mut groups: BTreeMap<String, (Limit, Vec<SessionId>)> = BTreeMap::new();
        for (session, notice) in &self.limits {
            let Some(live) = self.sessions.get(session) else {
                continue;
            };
            if live.kind != agent::KIND || live.viewing.is_some() {
                continue;
            }
            groups
                .entry(key_of(&notice.limit))
                .or_insert_with(|| (notice.limit.clone(), Vec::new()))
                .1
                .push(session.clone());
        }
        let gone: Vec<String> = self
            .limit_alerts
            .keys()
            .filter(|key| !groups.contains_key(*key))
            .cloned()
            .collect();
        for key in gone {
            let alert = self.limit_alerts.remove(&key).expect("just listed");
            let mut custom = alert.custom;
            custom["ended"] = true.into();
            let messages = self.end_messages(
                &collapse_of(&key),
                &alert.alerted,
                "Usage limit lifted",
                None,
            );
            self.push_each(messages, &custom, None);
        }
        for (key, (limit, sessions)) in groups {
            let mut names: Vec<String> = sessions.iter().map(|s| self.label_of(s)).collect();
            names.sort();
            let text = limit_text(&names, &limit, now);
            let before = self.limit_alerts.get(&key);
            if before.is_some_and(|alert| alert.text == text) {
                continue;
            }
            let try_now = limit.topup || limit.kind == LimitKind::Credit;
            let rescue = !try_now && !limit.emergency && self.rescuable(&sessions);
            let category = if try_now {
                Some(LIMITED_CATEGORY.to_owned())
            } else {
                rescue.then(|| PUSH_LIMITED_EMERGENCY.to_owned())
            };
            let mut custom = self.harness_custom();
            custom["limit"] = serde_json::to_value(LimitSummary::from(&limit)).expect("plain data");
            custom["try_now"] = try_now.into();
            if rescue {
                custom["emergency"] = true.into();
            }
            custom["agents"] = sessions
                .iter()
                .filter_map(|session| {
                    let live = self.sessions.get(session)?;
                    Some(json!({
                        "session": session,
                        "microspace": live.location,
                        "stamp": super::resuming::stamp_of(live),
                    }))
                })
                .collect();
            let collapse_id = collapse_of(&key);
            let message = if before.is_some() {
                Message::Update {
                    text: text.clone(),
                    collapse_id,
                    category,
                }
            } else {
                Message::Alert {
                    text: text.clone(),
                    collapse_id,
                    category,
                }
            };
            let alerted = self.devices.iter().map(|d| d.token.clone()).collect();
            self.push_all(&message, &custom, None);
            self.limit_alerts.insert(
                key,
                LimitAlert {
                    text,
                    alerted,
                    custom,
                },
            );
        }
    }

    /// the cold-resume gates' one alert, as the open ones now are: one
    /// agent's is its approval's, more are gathered ("4 agents waiting to
    /// resume on a cold cache"); `update`, an alert already shown changes
    /// in place; with none left, it ends quietly
    pub(super) fn cold_push(&mut self, update: bool) {
        let gates: Vec<(SessionId, String)> = self
            .asks
            .iter()
            .filter(|(_, asking)| asking.cold)
            .filter_map(|(session, asking)| Some((session.clone(), asking.wire_id()?.to_owned())))
            .collect();
        let listed: Vec<Value> = gates
            .iter()
            .map(|(session, ask)| json!({"session": session, "ask": ask}))
            .collect();
        let alerted: Vec<String> = self.devices.iter().map(|d| d.token.clone()).collect();
        let (text, mut custom) = match gates.as_slice() {
            [] => {
                let mut custom = self.harness_custom();
                custom["ended"] = true.into();
                let messages = self.end_messages(COLD_COLLAPSE, &alerted, "Ended", None);
                return self.push_each(messages, &custom, None);
            }
            [(session, ask)] => {
                if !update && self.phone_on_screen(session) {
                    return;
                }
                let live = &self.sessions[session];
                let summary = live.runtime.summary();
                let name = self.name(session, summary.as_ref());
                let mut custom = self.custom(session, summary.as_ref());
                custom["ask"] = ask.clone().into();
                super::push::add_choices(&mut custom, summary.as_ref());
                (
                    format!(
                        "{name} needs your approval: {}",
                        microprotocol::limits::COLD_RESUME_COMMAND
                    ),
                    custom,
                )
            }
            many => {
                // the gates offer the same choices: the first's go for all
                let mut custom = self.harness_custom();
                let summary = self.sessions[&many[0].0].runtime.summary();
                super::push::add_choices(&mut custom, summary.as_ref());
                (
                    format!("{} agents waiting to resume on a cold cache", many.len()),
                    custom,
                )
            }
        };
        custom["gates"] = listed.into();
        let category = Some(COLD_CATEGORY.to_owned());
        let collapse_id = COLD_COLLAPSE.to_owned();
        let message = if update {
            Message::Update {
                text,
                collapse_id,
                category,
            }
        } else {
            Message::Alert {
                text,
                collapse_id,
                category,
            }
        };
        self.push_all(&message, &custom, None);
    }
}
