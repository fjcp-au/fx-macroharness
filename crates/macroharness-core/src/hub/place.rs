//! Where the human is, from his iPhone (the suite's design repo's
//! `2026-11-27-agent-location-design.md`): the place the source device
//! reports, held in memory only and given to each agent's MICA, attached to
//! a file or not (one kind of agent, 084222).
//!
//! - **The source:** the device FXMacroscope names (`share`'s
//!   `place_source`, or `place-source`, from the local client only); a
//!   report from any other device is refused `not-the-source`, one while
//!   no source is set `no-source` (after `place-offered` tells the local
//!   clients which device offered: once per device until the source is
//!   next set or cleared, as a refusal is audited), and the local client's
//!   own `local-client`; a `no-source` refusal is never audited
//! - **The place:** `source` filled in here, never the client's word; given
//!   as a `place` line only to an agent session whose MICA's `hello` names
//!   `place` (an older MICA can't read the line, and would print it to
//!   stderr, which every watcher sees): to each as its `hello` arrives, when
//!   one is held, and to all of them at once on each report; `place-changed`
//!   tells the local client and the source's clients
//! - **A stale report:** a fix already over an hour old is refused, never
//!   held, given or audited
//! - **Its hour:** a place whose fix is more than an hour old, with no newer
//!   report, is withdrawn as `stale`; a `null` report, or the source
//!   cleared or changed, withdraws it as `off`
//! - **The audit log:** a `place` entry when the source starts sharing
//!   (`shared`), when the place's locality or time zone changes
//!   (`changed`), when it is withdrawn (`withdrawn`, with `why`), and the
//!   first refusal of a device (`refused`); each names the device, never
//!   the place; nothing about the place goes to stderr

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant, SystemTime};

use macroharness_wire::kind::ClientId;
use macroharness_wire::wire::{Outbound, PlaceRefusal};
use macroharness_wire::workers as clock;
use microprotocol::place::{self, Place, PlaceGone};
use microprotocol_util::audit::KIND_PLACE;

use super::{Handled, Hub, agent};

/// how long a fix is given to the agents without a newer report
pub(super) const PLACE_HOUR: Duration = Duration::from_secs(60 * 60);

/// the place shared, and its source
#[derive(Default)]
pub(super) struct PlaceState {
    /// the device whose reports are taken (its `identifierForVendor`)
    source: Option<String>,
    /// the source's own name, as it last gave it
    source_name: Option<String>,
    /// the place the agents are given now
    held: Option<Place>,
    /// why there is none now, when one was withdrawn
    gone: Option<PlaceGone>,
    /// when the held place goes stale
    stale_at: Option<Instant>,
    /// each remote client's device, from its reports
    devices: BTreeMap<ClientId, String>,
    /// the devices whose refusal is in the audit log, since the source was
    /// last set (a phone refused stops sending, but a reconnect may not)
    refused: BTreeSet<String>,
    /// the devices the local clients were told offered a place, since the
    /// source was last set (`place-offered` once per device, not per report)
    offers_told: BTreeSet<String>,
    /// the agent sessions whose MICA's last `hello` names `place`
    offered: BTreeSet<String>,
}

impl PlaceState {
    /// when the held place goes stale
    pub(super) fn deadline(&self) -> Option<Instant> {
        self.stale_at
    }
}

/// when a fix at `at` (its own stamp) goes stale, seen from `now`: an hour
/// after the fix, or an hour from now when the stamp doesn't read
fn stale_at(at: &str, now: Instant, wall: SystemTime) -> Instant {
    let age = clock::age_of(at, wall).unwrap_or_default();
    now + PLACE_HOUR.saturating_sub(age)
}

/// whether `new` is a change the audit log records: another locality or
/// time zone
fn audited_change(old: &Place, new: &Place) -> bool {
    old.locality != new.locality || old.time_zone != new.time_zone
}

impl Hub {
    fn is_remote(&self, client: ClientId) -> bool {
        self.clients.0.get(&client).is_some_and(|entry| entry.remote)
    }

    /// one `place` entry in the audit log: never the place
    fn audit_place(&self, event: &str, source_name: Option<&str>, why: Option<PlaceGone>) {
        if self.audit.is_on() {
            self.audit.append(
                self.harness_who(),
                KIND_PLACE,
                place::audit_fields(event, source_name, why),
            );
        }
    }

    /// MICA's `place` line now: the held place, or none with why
    fn place_line(&self) -> String {
        let line = microprotocol::ui_events::Request::Place {
            place: self.place.held.clone(),
            why: self.place.held.is_none().then_some(self.place.gone).flatten(),
        };
        serde_json::to_string(&line).expect("a place line is JSON")
    }

    /// an agent's output line: a `hello` says whether its MICA takes a
    /// place; one that does is given the held place, if any
    pub(super) fn place_hello(&mut self, session: &str, payload: &serde_json::Value) {
        if payload.get("type").and_then(serde_json::Value::as_str) != Some("hello") {
            return;
        }
        let offers = payload
            .get("features")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|features| features.iter().any(|named| named == place::HELLO_FEATURE_PLACE));
        if !offers {
            self.place.offered.remove(session);
            return;
        }
        self.place.offered.insert(session.into());
        if self.place.held.is_some() {
            let line = self.place_line();
            if let Some(live) = self.sessions.get_mut(session) {
                live.instance.send(line);
            }
        }
    }

    /// a session is gone: it is no longer told the place
    pub(super) fn place_session_gone(&mut self, session: &str) {
        self.place.offered.remove(session);
    }

    /// what a client is told as it connects: the local client, the place
    /// the agents are given (when there is one, or was)
    pub(super) fn place_now(&self, remote: bool) -> Option<Outbound> {
        if remote || (self.place.held.is_none() && self.place.gone.is_none()) {
            return None;
        }
        Some(self.place_changed())
    }

    fn place_changed(&self) -> Outbound {
        Outbound::PlaceChanged {
            place: self.place.held.clone().map(Box::new),
            why: self.place.held.is_none().then_some(self.place.gone).flatten(),
        }
    }

    /// every agent's MICA and the local and source clients: the place now
    fn place_tell(&mut self) {
        let line = self.place_line();
        for (session, live) in &mut self.sessions {
            if live.kind == agent::KIND && self.place.offered.contains(session) {
                live.instance.send(line.clone());
            }
        }
        let source = self.place.source.clone();
        let to: Vec<ClientId> = self
            .clients
            .0
            .iter()
            .filter(|(id, entry)| {
                !entry.remote
                    || source.is_some() && self.place.devices.get(id) == source.as_ref()
            })
            .map(|(&id, _)| id)
            .collect();
        let out = self.place_changed();
        self.clients.send_each(&to, &out);
    }

    /// the held place is withdrawn (none held: nothing)
    fn place_withdraw(&mut self, why: PlaceGone) {
        if self.place.held.take().is_none() {
            return;
        }
        self.place.stale_at = None;
        self.place.gone = Some(why);
        let name = self.place.source_name.clone();
        self.audit_place(place::EVENT_WITHDRAWN, name.as_deref(), Some(why));
        self.place_tell();
    }

    /// the source is now `device` (none: no source): a place from another
    /// is withdrawn
    pub(super) fn place_source_set(&mut self, device: Option<String>) {
        if device == self.place.source {
            return;
        }
        self.place_withdraw(PlaceGone::Off);
        self.place.source = device;
        self.place.source_name = None;
        self.place.refused.clear();
        self.place.offers_told.clear();
    }

    /// a held place past its hour is withdrawn as `stale`
    pub(super) fn place_tick(&mut self, now: Instant) {
        if self.place.stale_at.is_some_and(|at| at <= now) {
            self.place_withdraw(PlaceGone::Stale);
        }
    }

    /// a client left: its device is forgotten
    pub(super) fn place_client_gone(&mut self, client: ClientId) {
        self.place.devices.remove(&client);
    }

    /// `place` from a client
    pub(super) fn place_report(
        &mut self,
        client: ClientId,
        req: Option<String>,
        device: String,
        device_name: Option<String>,
        report: Option<Place>,
    ) -> Handled {
        if !self.is_remote(client) {
            return Err(Outbound::refused(
                req,
                PlaceRefusal::LocalClient,
                "the place comes from a remote device",
            ));
        }
        let device_name = device_name.map(|name| place::clean(&name));
        self.place.devices.insert(client, device.clone());
        let Some(source) = self.place.source.clone() else {
            if self.place.offers_told.insert(device.clone()) {
                let offered = Outbound::PlaceOffered {
                    device: device.clone(),
                    device_name: device_name.clone(),
                };
                let local: Vec<ClientId> = self
                    .clients
                    .0
                    .iter()
                    .filter(|(_, entry)| !entry.remote)
                    .map(|(&id, _)| id)
                    .collect();
                self.clients.send_each(&local, &offered);
            }
            return Err(Outbound::refused(
                req,
                PlaceRefusal::NoSource,
                "no place source is set",
            ));
        };
        if device != source {
            if self.place.refused.insert(device) {
                self.audit_place(place::EVENT_REFUSED, device_name.as_deref(), None);
            }
            return Err(Outbound::refused(
                req,
                PlaceRefusal::NotTheSource,
                "this device isn't the place source",
            ));
        }
        if device_name.is_some() {
            self.place.source_name = device_name;
        }
        let Some(mut report) = report else {
            self.place_withdraw(PlaceGone::Off);
            self.clients.send(client, Outbound::PlaceSet { req });
            return Ok(());
        };
        if !report.valid() {
            return Err(Outbound::error(req, None, "not a place"));
        }
        let now = Instant::now();
        let stale = stale_at(&report.at, now, SystemTime::now());
        if stale <= now {
            return Err(Outbound::error(req, None, "the place is over an hour old"));
        }
        report.source = place::SOURCE_IPHONE.into();
        report.source_name = self.place.source_name.clone();
        let name = self.place.source_name.clone();
        match &self.place.held {
            None => self.audit_place(place::EVENT_SHARED, name.as_deref(), None),
            Some(old) if audited_change(old, &report) => {
                self.audit_place(place::EVENT_CHANGED, name.as_deref(), None);
            }
            Some(_) => {}
        }
        self.place.stale_at = Some(stale);
        self.place.held = Some(report);
        self.place.gone = None;
        self.place_tell();
        self.clients.send(client, Outbound::PlaceSet { req });
        Ok(())
    }

    /// `place-source` from the local client: set or clear the source, and
    /// echo it
    pub(super) fn place_source(
        &mut self,
        client: ClientId,
        req: Option<String>,
        device: Option<String>,
    ) -> Handled {
        self.local_only(client, &req, "set the place source")?;
        self.place_source_set(device.clone());
        self.clients
            .send(client, Outbound::PlaceSource { req, device });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fix_goes_stale_an_hour_after_it_was_taken() {
        let (now, wall) = (Instant::now(), SystemTime::now());
        let fix = clock::stamp(wall - Duration::from_secs(20 * 60));
        let at = stale_at(&fix, now, wall);
        let left = at.duration_since(now).as_secs();
        assert!((39 * 60..=40 * 60).contains(&left), "{left}");
        // an old fix is stale at once; a stamp that doesn't read, in an hour
        let old = clock::stamp(wall - Duration::from_secs(2 * 60 * 60));
        assert_eq!(stale_at(&old, now, wall), now);
        assert_eq!(stale_at("then", now, wall), now + PLACE_HOUR);
    }
}
