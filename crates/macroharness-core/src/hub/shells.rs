//! A folder session's shells through the hub (`macroharness_terminal::shells`):
//! the agent's toolbox holds them (122005; MICA 3.74.0 and later), and they
//! come up its shell link (`link_heard`); the watchers' frames and the
//! human's lines go down it (`Told::to_link`). MICA's `shell` gate is taken
//! out of the stream and answered, and a `shell-run`, `shell-wait` or
//! `shell-interrupt` that still reaches maha is refused. A relaunch brings
//! back no shell here: the toolbox reruns its own `resume` shells.

use serde_json::Value;

use super::{Handled, Hub};
use macroharness_terminal::shells::{Shells, Told};
use macroharness_wire::kind::ClientId;
use macroharness_wire::wire::Outbound;
use microprotocol::shell as wire;

/// the watchers' note when their frames are meant for the toolbox's shell
/// link and the session has none (the link didn't start)
const NO_LINK_NOTE: &str = "the agent's shells can't be reached: its shell link didn't start";

/// the note for lines meant for a shell link the session hasn't got:
/// once a session, and only when there are such lines
fn no_link_note(to_link: &[String], noted: &mut bool) -> Option<String> {
    if to_link.is_empty() || *noted {
        return None;
    }
    *noted = true;
    Some(NO_LINK_NOTE.into())
}

/// what a watcher's frame would do on the host, unsandboxed, if it does:
/// a local client's alone (`Hub::local_only`; item 204959, a share token
/// is not a host shell): opening `!`, typing into it, and a `$` line run
/// in it (typed or queued). A terminal start is checked in `start_session`
pub(super) fn host_shell(kind: Option<&str>, payload: &Value) -> Option<&'static str> {
    let text = |field: &str| payload.get(field).and_then(Value::as_str);
    let in_bang = text("shell") == Some(wire::UNSANDBOXED);
    match kind? {
        "shell-open" if payload.get("sandboxed").and_then(Value::as_bool) == Some(false) => {
            Some("open the unsandboxed shell")
        }
        "shell-input" if in_bang => Some("type into the unsandboxed shell"),
        "line" if in_bang && text("text").is_some_and(|line| line.trim_start().starts_with('$')) => {
            Some("run a line in the unsandboxed shell")
        }
        _ => None,
    }
}

impl Hub {
    /// `step` on the session's shells; `None` when the session has none
    fn with_shells<T>(&mut self, session: &str, step: impl FnOnce(&mut Shells) -> T) -> Option<T> {
        let shells = self.sessions.get_mut(session)?.shells.as_mut()?;
        Some(step(shells))
    }

    /// what the shells said: lines to MICA and down the link, frames and
    /// notes to the watchers, the output ticks, and the summary
    pub(super) fn tell_shells(&mut self, session: &str, mut told: Told) {
        let wrote = std::mem::take(&mut told.wrote);
        let Some(live) = self.sessions.get_mut(session) else {
            return;
        };
        // a file's view runs no MICA
        if live.viewing.is_none() {
            told.to_mica
                .into_iter()
                .for_each(|line| live.instance.send(line));
        }
        match live.shell_link.as_ref() {
            Some(link) => told.to_link.into_iter().for_each(|line| link.send(line)),
            None => told.notes.extend(no_link_note(&told.to_link, &mut live.no_link_noted)),
        }
        for delivery in told.to_watchers {
            let out = Outbound::Event {
                session: session.into(),
                payload: delivery.payload,
            };
            self.clients.send_route(&live.watchers, &delivery.to, &out);
        }
        for text in told.notes {
            let out = Outbound::Diagnostic {
                session: session.into(),
                text,
            };
            self.clients.send_each(&live.watchers, &out);
        }
        self.workers_wrote(wrote);
        self.refresh(session);
    }

    /// one of MICA's lines, as the shells see it: its `shell` gate is
    /// theirs to answer, and a `shell-run`, `shell-wait` or
    /// `shell-interrupt` (its toolbox's) theirs to refuse. True when the
    /// line is taken out of the stream
    pub(super) fn shells_take(&mut self, session: &str, payload: &Value) -> bool {
        let kind = payload.get("type").and_then(Value::as_str).unwrap_or("");
        let step = self.with_shells(session, |shells| match kind {
            "shell-run" | "shell-wait" | "shell-interrupt" => Some(shells.refuse_call(payload)),
            "shell" => Some(shells.gate(payload)),
            _ => None,
        });
        let Some(Some(told)) = step else {
            return false;
        };
        self.tell_shells(session, told);
        true
    }

    /// a watcher's input to an agent session with shells: its `shell-*`
    /// frames are theirs; a `line`'s `shell` is the one its `$` runs in; a
    /// ^C while the human's command runs for MICA's gate goes to its shell.
    /// `None`: not theirs, for MICA as ever
    pub(super) fn shells_input(
        &mut self,
        client: ClientId,
        req: Option<String>,
        session: &str,
        payload: &Value,
    ) -> Option<Handled> {
        let kind = payload.get("type").and_then(Value::as_str);
        if let Some(what) = host_shell(kind, payload) {
            if let Err(refused) = self.local_only(client, &req, what) {
                return Some(Err(refused));
            }
        }
        let interrupt = macroharness_sessions::agent::is_interrupt(payload);
        let remote = self.clients.0.get(&client).is_some_and(|entry| entry.remote);
        let step = self.with_shells(session, |shells| {
            if kind == Some("line") {
                shells.choose(payload, remote);
                return None;
            }
            if interrupt {
                return shells.interrupt_gate().map(Ok);
            }
            if !kind.is_some_and(|kind| kind.starts_with("shell-")) {
                return None;
            }
            Some(shells.input(client, payload))
        })??;
        Some(match step {
            Ok(told) => {
                self.tell_shells(session, told);
                Ok(())
            }
            Err(message) => Err(Outbound::error(req, Some(session), message)),
        })
    }

    /// a queued line on its way to MICA: its `$` runs in the shell it
    /// names, as a typed one's does; one whose queuer is gone (or mail's)
    /// counts as a remote client's, so never in `!`
    pub(super) fn choose_queued(&mut self, session: &str, queuer: Option<ClientId>, line: &Value) {
        let remote = queuer
            .and_then(|client| self.clients.0.get(&client))
            .is_none_or(|entry| entry.remote);
        if let Some(shells) = self
            .sessions
            .get_mut(session)
            .and_then(|live| live.shells.as_mut())
        {
            shells.choose(line, remote);
        }
    }

    /// a line up the session's shell link, or (`None`) its end
    pub(super) fn link_heard(&mut self, session: &str, line: Option<String>) {
        let step = self.with_shells(session, |shells| match line {
            Some(line) => shells.link_up(&line),
            None => shells.link_closed(),
        });
        if let Some(told) = step {
            self.tell_shells(session, told);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{no_link_note, NO_LINK_NOTE};

    #[test]
    fn lines_for_a_missing_shell_link_are_noted_once_a_session() {
        let mut noted = false;
        assert_eq!(no_link_note(&[], &mut noted), None);
        assert!(!noted);
        let lines = vec!["{\"type\":\"shell-open\"}".to_owned()];
        assert_eq!(no_link_note(&lines, &mut noted).as_deref(), Some(NO_LINK_NOTE));
        assert!(noted);
        assert_eq!(no_link_note(&lines, &mut noted), None);
    }
}
