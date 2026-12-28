//! MCP sign-ins (the suite's design `2026-12-03-mcp-client-oauth-design.md`):
//! the harness passes the access tokens of OAuth MCP servers between
//! FXMacroscope, its stdio client, and its agents, and keeps the latest per
//! server.
//!
//! - **Up:** a MICA's `mcp-token-wanted`, `mcp-login` and `mcp-logout` go to
//!   the stdio client alone, as `mcp-token-wanted`, `mcp-login-asked` and
//!   `mcp-logout-asked`, each with the server's key (`mcp_key`); no watcher
//!   sees them
//! - **Down:** the stdio client's `mcp-token`, refused from any other client,
//!   is kept as the latest for its key, and sent as `mcp-token` to each agent
//!   that asked for that key, under the agent's own name for the server
//! - **A late asker:** a `startup` want for a key already kept is answered
//!   with the kept value at once, with no trip to FXMacroscope
//! - **No stdio client** (a headless harness, `--listen`): a want is answered
//!   `needs_fxmacroscope`
//! - **Never logged:** a token is in no log line, transcript or replay; a
//!   `Secret`'s `Debug` shows its size alone

use std::collections::{BTreeMap, BTreeSet};

use macroharness_wire::kind::ClientId;
use macroharness_wire::wire::{mcp_key, McpTokenWanted, Outbound};
use microprotocol::mcp::Secret;
use microprotocol::ui_events::{Event as UiEvent, McpTokenReason, McpTokenState, Request};
use serde_json::Value;

use super::{Handled, Hub};

/// a key's latest token, as the stdio client sent it
struct Kept {
    authorization: Option<Secret>,
    state: McpTokenState,
}

/// the kept tokens, and who asked for them
#[derive(Default)]
pub(super) struct McpTokens {
    kept: BTreeMap<String, Kept>,
    /// per key, the agent sessions that asked, each with its name for the
    /// server
    askers: BTreeMap<String, BTreeSet<(String, String)>>,
}

impl McpTokens {
    /// the key a session asked for under its name `server`
    fn key_of(&self, session: &str, server: &str) -> Option<String> {
        self.askers
            .iter()
            .find(|(_, askers)| {
                askers
                    .iter()
                    .any(|(asker, name)| asker == session && name == server)
            })
            .map(|(key, _)| key.clone())
    }
}

impl Hub {
    /// the stdio client, while there is one
    fn stdio_client(&self) -> Option<ClientId> {
        self.clients
            .0
            .iter()
            .find(|(_, entry)| entry.stdio)
            .map(|(&client, _)| client)
    }

    /// an agent's output line: true, taken, when it is one of MICA's MCP
    /// sign-in events
    pub(super) fn mcp_take(&mut self, session: &str, payload: &Value) -> bool {
        let kind = payload.get("type").and_then(Value::as_str);
        if !matches!(kind, Some("mcp-token-wanted" | "mcp-login" | "mcp-logout")) {
            return false;
        }
        match serde_json::from_value::<UiEvent>(payload.clone()) {
            Ok(UiEvent::McpTokenWanted {
                server,
                url,
                oauth,
                reason,
                scope,
            }) => self.mcp_wanted(
                session,
                McpTokenWanted {
                    key: mcp_key(&url),
                    server,
                    url,
                    oauth,
                    reason,
                    scope,
                },
            ),
            Ok(UiEvent::McpLogin { server }) => self.mcp_asked(session, server, true),
            Ok(UiEvent::McpLogout { server }) => self.mcp_asked(session, server, false),
            _ => tracing::warn!(
                "a malformed {} from {session} dropped",
                kind.unwrap_or_default()
            ),
        }
        true
    }

    fn mcp_wanted(&mut self, session: &str, wanted: McpTokenWanted) {
        self.mcp
            .askers
            .entry(wanted.key.clone())
            .or_default()
            .insert((session.to_owned(), wanted.server.clone()));
        // a 401 or a 403 says the kept token won't do: FXMacroscope decides
        let kept = self
            .mcp
            .kept
            .get(&wanted.key)
            .filter(|_| wanted.reason == McpTokenReason::Startup);
        if let Some(kept) = kept {
            let request = Request::McpToken {
                server: wanted.server.clone(),
                authorization: kept.authorization.clone(),
                state: kept.state,
            };
            return self.tell_agent(session, &request);
        }
        match self.stdio_client() {
            Some(client) => self
                .clients
                .send(client, Outbound::McpTokenWanted(Box::new(wanted))),
            None => self.mcp_unserved(session, wanted.server),
        }
    }

    /// a `/mcp-login` or `/mcp-logout`, for a server the session asked for
    fn mcp_asked(&mut self, session: &str, server: String, login: bool) {
        let Some(key) = self.mcp.key_of(session, &server) else {
            let what = if login { "login" } else { "logout" };
            tracing::warn!(
                "an mcp-{what} for {server} from {session} dropped: it never asked for that server's token"
            );
            return;
        };
        let Some(client) = self.stdio_client() else {
            return self.mcp_unserved(session, server);
        };
        let out = if login {
            Outbound::McpLoginAsked { key, server }
        } else {
            Outbound::McpLogoutAsked { key, server }
        };
        self.clients.send(client, out);
    }

    /// no FXMacroscope to sign in with: the agent is told so
    fn mcp_unserved(&mut self, session: &str, server: String) {
        let request = Request::McpToken {
            server,
            authorization: None,
            state: McpTokenState::NeedsFxmacroscope,
        };
        self.tell_agent(session, &request);
    }

    /// a client's `mcp-token`: from the stdio client only; kept, and passed
    /// to each agent that asked for its key
    pub(super) fn mcp_token(
        &mut self,
        client: ClientId,
        req: Option<String>,
        key: String,
        authorization: Option<Secret>,
        state: McpTokenState,
    ) -> Handled {
        if self.stdio_client() != Some(client) {
            return Err(Outbound::error(
                req,
                None,
                "only the stdio client can send an mcp-token",
            ));
        }
        let key = mcp_key(&key);
        let askers: Vec<(String, String)> = self
            .mcp
            .askers
            .get(&key)
            .map(|askers| askers.iter().cloned().collect())
            .unwrap_or_default();
        for (session, server) in askers {
            let request = Request::McpToken {
                server,
                authorization: authorization.clone(),
                state,
            };
            self.tell_agent(&session, &request);
        }
        self.mcp.kept.insert(
            key,
            Kept {
                authorization,
                state,
            },
        );
        Ok(())
    }

    /// a session gone: it asks for nothing now
    pub(super) fn mcp_session_gone(&mut self, session: &str) {
        for askers in self.mcp.askers.values_mut() {
            askers.retain(|(asker, _)| asker != session);
        }
        self.mcp.askers.retain(|_, askers| !askers.is_empty());
    }
}
