//! `audit-notified` (mitp 5.19.0 `docs/audit-log.md`): a client reports a
//! notification it showed, and the hub, which knows the sessions, the asks
//! and the mail, resolves it into a `notification` `shown` entry, or refuses
//! it with an `audit-error` of kind `notified` to that client alone:
//! - **its shape:** `Notified::shape_error` first
//! - **an ask's, held mail's or a note's** (`ask`, `held`, `not-answered`):
//!   the session must be live; an `ask` must be its open ask or its last
//!   one; `held` must be the mover's
//! - **mail waiting** (`mail`): the location must be a microspace with mail
//!   waiting, by the mover's latest report
//! - **an alert's banner** (`alert`, mitp 6.9.0): its `seq` must name an
//!   alert entry of the chain (`AuditLog::is_alert_seq`); the `shown` is by
//!   the macrospace, with `about` the alert's `seq`
//! - **the cap:** at most `NOTIFIED_PER_MINUTE` a minute per client, the
//!   minute starting at its first report; beyond it each is refused, and
//!   when the minute ends one `audit` `dropped` entry counts them
//!
//! `client` is `phone` for a client that registered a phone's token (as
//! `answering` decides), else `mac`; `remote` is whether it came over the
//! network. `client_name` is left out: no client sends maha a `hello` name

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use macroharness_sessions::{audit, mover};
use macroharness_wire::kind::{ClientId, Delivery, Route};
use microprotocol::audit::{Input, Notified, NotifiedWhat, Refused, NOTIFIED_PER_MINUTE};
use microprotocol_util::audit::{cap_text, Who};

use super::auditing::fields;
use super::Hub;

/// how long a client's count runs before it starts again
const WINDOW: Duration = Duration::from_secs(60);

/// one client's minute of reports
#[derive(Debug, Clone)]
struct Window {
    start: Instant,
    count: u32,
    dropped: u32,
    client: &'static str,
    remote: bool,
}

/// the clients' minutes, for the cap
#[derive(Debug, Default)]
pub(super) struct Notifying {
    windows: BTreeMap<ClientId, Window>,
}

impl Notifying {
    /// whether a client may report one more now; counts it either way. A
    /// minute over that dropped nothing starts again here (one that dropped
    /// some waits for `notified_tick`, which writes its `dropped`)
    fn allow(&mut self, client: ClientId, kind: &'static str, remote: bool, now: Instant) -> bool {
        let fresh = Window {
            start: now,
            count: 0,
            dropped: 0,
            client: kind,
            remote,
        };
        let window = self.windows.entry(client).or_insert_with(|| fresh.clone());
        if window.dropped == 0 && now.duration_since(window.start) >= WINDOW {
            *window = fresh;
        }
        window.count += 1;
        if window.count > NOTIFIED_PER_MINUTE {
            window.dropped += 1;
            return false;
        }
        true
    }

    /// the minutes over by `now`, taken out: the ones that dropped any, as
    /// (`client`, `remote`, `count`)
    fn due(&mut self, now: Instant) -> Vec<(&'static str, bool, u32)> {
        let over: Vec<ClientId> = self
            .windows
            .iter()
            .filter(|(_, window)| now.duration_since(window.start) >= WINDOW)
            .map(|(id, _)| *id)
            .collect();
        over.into_iter()
            .filter_map(|id| self.windows.remove(&id))
            .filter(|window| window.dropped > 0)
            .map(|window| (window.client, window.remote, window.dropped))
            .collect()
    }

    /// when the first minute that dropped some ends (the others end
    /// silently when the next report comes)
    pub(super) fn deadline(&self) -> Option<Instant> {
        self.windows
            .values()
            .filter(|window| window.dropped > 0)
            .map(|window| window.start + WINDOW)
            .min()
    }
}

impl Hub {
    /// the kind of client a client is, for `client`: `phone` or `mac`
    pub(super) fn client_kind(&self, client: ClientId) -> &'static str {
        if self.push_clients.contains_key(&client) {
            "phone"
        } else {
            "mac"
        }
    }

    /// the minutes over: a `dropped` entry for each that refused any
    pub(super) fn notified_tick(&mut self, now: Instant) {
        for (client, remote, count) in self.notifying.due(now) {
            let who = Who::new(None, None, &self.settings.root.display().to_string());
            self.audit.append(
                who,
                "audit",
                fields(vec![
                    ("event", json!(microprotocol_util::audit::EVENT_DROPPED)),
                    ("client", json!(client)),
                    ("remote", json!(remote)),
                    ("count", json!(count)),
                ]),
            );
        }
    }

    /// an `audit-notified` line to the audit session `session`: written, or
    /// refused to `client` alone
    pub(super) fn audit_notified(&mut self, client: ClientId, session: &str, payload: &Value) {
        if let Err(detail) = self.notified(client, payload, Instant::now()) {
            let refusal = audit::refusal(Refused::Notified, detail);
            self.tell(
                session,
                vec![Delivery {
                    to: Route::Only(client),
                    payload: refusal,
                }],
            );
        }
    }

    fn notified(&mut self, client: ClientId, payload: &Value, now: Instant) -> Result<(), String> {
        let report = match serde_json::from_value::<Input>(payload.clone()) {
            Ok(Input::Notified(report)) => report,
            Ok(_) => return Err("not an audit-notified".into()),
            Err(err) => return Err(format!("can't read the report: {err}")),
        };
        if let Some(shape) = report.shape_error() {
            return Err(shape.into());
        }
        let kind = self.client_kind(client);
        let remote = self.clients.0.get(&client).is_some_and(|c| c.remote);
        if !self.notifying.allow(client, kind, remote, now) {
            return Err(format!(
                "over the cap of {NOTIFIED_PER_MINUTE} reports a minute"
            ));
        }
        let (who, what, ask, session_kind) = self.resolve_notified(&report)?;
        let mut entry = fields(vec![
            ("event", json!("shown")),
            ("what", json!(what)),
            ("ask", ask.map_or(Value::Null, |ask| json!(ask))),
            (
                "session_kind",
                session_kind.map_or(Value::Null, |kind| json!(kind)),
            ),
            ("title", json!(cap_text(&report.title))),
            ("body", json!(cap_text(&report.body))),
            ("client", json!(kind)),
            ("remote", json!(remote)),
        ]);
        if report.what == NotifiedWhat::Alert {
            entry.insert("about".into(), json!(report.seq));
        }
        if let Some(shown_at) = report.shown_at.filter(|at| !at.is_empty()) {
            entry.insert("shown_at".into(), json!(shown_at));
        }
        self.audit.append(who, "notification", entry);
        Ok(())
    }

    /// who the report is about, its `what`, its `ask` and its
    /// `session_kind`; or why it can't be
    #[allow(clippy::type_complexity)]
    fn resolve_notified(
        &self,
        report: &Notified,
    ) -> Result<(Who, &'static str, Option<String>, Option<&'static str>), String> {
        let root = || Who::new(None, None, &self.settings.root.display().to_string());
        if report.what == NotifiedWhat::Mail {
            let location = report.location.as_deref().unwrap_or_default();
            let (location, dir) = self
                .locate(location)
                .map_err(|_| format!("{location} isn't a microspace here"))?;
            let waiting = self.mail.inboxes.iter().any(|inbox| {
                !inbox.messages.is_empty()
                    && self.location_of(&inbox.path).as_deref() == Some(location.as_str())
            });
            if !waiting {
                return Err(format!("{location} has no mail waiting"));
            }
            let who = Who::new(None, None, &dir.display().to_string());
            return Ok((who, "mail", None, None));
        }
        if report.what == NotifiedWhat::Alert {
            let seq = report.seq.unwrap_or_default();
            if !self.audit.is_alert_seq(seq) {
                return Err(format!("seq {seq} is no alert in the audit log"));
            }
            return Ok((root(), "alert", None, None));
        }
        let id = report.session.as_deref().unwrap_or_default();
        let live = self
            .sessions
            .get(id)
            .ok_or_else(|| format!("{id} is no live session"))?;
        let is_mover = live.kind == mover::KIND;
        match report.what {
            NotifiedWhat::Held => {
                if !is_mover {
                    return Err(format!("{id} isn't Macromail's: it holds no mail"));
                }
                Ok((
                    root(),
                    "held",
                    Some(super::push::HELD_ASK.into()),
                    Some("mover"),
                ))
            }
            NotifiedWhat::Ask | NotifiedWhat::NotAnswered => {
                let what = if report.what == NotifiedWhat::Ask {
                    "ask"
                } else {
                    "not-answered"
                };
                if is_mover {
                    // (the mover's one ask is its held mail)
                    let held = super::push::HELD_ASK;
                    if let Some(ask) = report.ask.as_deref().filter(|ask| *ask != held) {
                        return Err(format!(
                            "{ask} isn't {id}'s ask: Macromail asks only {held}"
                        ));
                    }
                    return Ok((root(), what, Some(held.into()), Some("mover")));
                }
                if let Some(ask) = report.ask.as_deref().filter(|ask| !ask.is_empty()) {
                    let open = self.asks.get(id).and_then(|asking| asking.wire_id());
                    let last = self.last_asks.get(id).map(String::as_str);
                    if open != Some(ask) && last != Some(ask) {
                        return Err(format!("{ask} is neither {id}'s open ask nor its last"));
                    }
                } else if report.what == NotifiedWhat::Ask {
                    return Err("a notification of an ask needs its ask".into());
                }
                let who = self
                    .audit_who(id)
                    .ok_or_else(|| format!("{id}'s conversation isn't known yet"))?;
                Ok((who, what, report.ask.clone(), Some("agent")))
            }
            NotifiedWhat::Mail | NotifiedWhat::Alert | NotifiedWhat::Unknown => {
                unreachable!("handled above")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cap_counts_a_minute_per_client() {
        let mut notifying = Notifying::default();
        let now = Instant::now();
        let (one, two): (ClientId, ClientId) = (1, 2);
        for _ in 0..NOTIFIED_PER_MINUTE {
            assert!(notifying.allow(one, "phone", true, now));
        }
        assert!(!notifying.allow(one, "phone", true, now));
        assert!(!notifying.allow(one, "phone", true, now));
        assert!(notifying.allow(two, "mac", false, now));
        assert_eq!(notifying.deadline(), Some(now + WINDOW));
        assert!(notifying.due(now + Duration::from_secs(59)).is_empty());
        assert_eq!(notifying.due(now + WINDOW), vec![("phone", true, 2)]);
        assert_eq!(notifying.deadline(), None);
        assert!(notifying.allow(one, "phone", true, now + WINDOW));
    }

    #[test]
    fn a_minute_that_dropped_nothing_starts_again_at_the_next_report() {
        let mut notifying = Notifying::default();
        let now = Instant::now();
        let one: ClientId = 1;
        for _ in 0..NOTIFIED_PER_MINUTE {
            assert!(notifying.allow(one, "phone", true, now));
        }
        // an hour idle, with no tick between: the next is let through
        let later = now + Duration::from_secs(3600);
        assert!(notifying.allow(one, "phone", true, later));
        assert!(notifying.due(later).is_empty());
        assert_eq!(notifying.deadline(), None);
        for _ in 1..NOTIFIED_PER_MINUTE {
            assert!(notifying.allow(one, "phone", true, later));
        }
        assert!(!notifying.allow(one, "phone", true, later));
    }
}
