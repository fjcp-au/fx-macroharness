//! MCP sign-ins through the hub (`hub::mcp_tokens`): MICA's wants to the
//! stdio client alone, never to a watcher; `mcp-token` from the stdio
//! client alone, kept, and passed to the agents that asked; a late asker
//! answered from what is kept; `needs_fxmacroscope` with no stdio client.

use macroharness_wire::wire::McpTokenWanted;
use microprotocol::ui_events::{McpOauthWire, McpTokenReason};

use super::viewer::sent_up;
use super::*;

const KEY: &str = "https://docs.example/mcp";

/// MICA wants the token of `server` at `url`, for `reason`
fn wants(mica: &Fake, server: &str, url: &str, reason: &str) {
    mica.says(json!({"type":"mcp-token-wanted","server":server,"url":url,"reason":reason}));
}

/// the `mcp-token`s the harness sent this MICA
fn tokens(mica: &Fake) -> Vec<Value> {
    sent_up(mica)
        .into_iter()
        .filter(|line| line["type"] == "mcp-token")
        .collect()
}

/// a token line as MICA reads it
fn token(server: &str, authorization: Option<&str>, state: &str) -> Value {
    json!({"type":"mcp-token","server":server,"authorization":authorization,"state":state})
}

/// what `client` got of the MCP lines and the agents' events, up to the
/// `marker` event MICA says last
fn before_marker(client: &Watcher) -> Vec<Outbound> {
    let mut seen = vec![];
    loop {
        match client.next() {
            Outbound::Event { payload, .. } if payload["type"] == "marker" => return seen,
            line @ (Outbound::Event { .. }
            | Outbound::McpTokenWanted(_)
            | Outbound::McpLoginAsked { .. }
            | Outbound::McpLogoutAsked { .. }) => seen.push(line),
            _ => {}
        }
    }
}

fn marker(mica: &Fake) {
    mica.says(json!({"type":"marker"}));
}

#[test]
fn the_wants_reach_the_stdio_client_alone_with_the_key_and_no_watcher_sees_them() {
    let rig = Rig::new();
    let mac = rig.stdio();
    let (session, mica) = rig.start(&mac);
    let local = rig.client();
    local.attach(&session);
    let remote = rig.remote();
    remote.attach(&session);
    mica.says(json!({"type":"mcp-token-wanted","server":"docs","url":"HTTPS://Docs.Example/mcp/",
        "oauth":{"client_id":"c"},"reason":"startup"}));
    mica.says(json!({"type":"mcp-login","server":"docs"}));
    mica.says(json!({"type":"mcp-logout","server":"docs"}));
    marker(&mica);
    assert_eq!(
        before_marker(&mac),
        [
            Outbound::McpTokenWanted(Box::new(McpTokenWanted {
                key: KEY.into(),
                server: "docs".into(),
                url: "HTTPS://Docs.Example/mcp/".into(),
                oauth: McpOauthWire {
                    client_id: Some("c".into()),
                    ..McpOauthWire::default()
                },
                reason: McpTokenReason::Startup,
                scope: None,
            })),
            Outbound::McpLoginAsked {
                key: KEY.into(),
                server: "docs".into()
            },
            Outbound::McpLogoutAsked {
                key: KEY.into(),
                server: "docs".into()
            },
        ]
    );
    assert!(before_marker(&local).is_empty());
    assert!(before_marker(&remote).is_empty());
}

#[test]
fn an_mcp_token_is_refused_from_any_client_but_the_stdio_one_and_not_kept() {
    let rig = Rig::new();
    let mac = rig.stdio();
    let line = json!({"type":"mcp-token","key":KEY,"authorization":"Bearer stolen","state":"ok"});
    for client in [rig.client(), rig.remote()] {
        client.send(line.clone());
        assert!(client.error().contains("only the stdio client"));
    }
    let (_session, mica) = rig.start(&mac);
    wants(&mica, "docs", KEY, "startup");
    marker(&mica);
    assert!(matches!(&before_marker(&mac)[..], [Outbound::McpTokenWanted(_)]));
    assert!(tokens(&mica).is_empty(), "nothing kept from the refused ones");
}

#[test]
fn a_watcher_cant_hand_an_agent_a_token_as_its_input() {
    let rig = Rig::new();
    let mac = rig.stdio();
    let (session, mica) = rig.start(&mac);
    mac.input(&session, token("docs", Some("Bearer forged"), "ok"));
    assert!(mac.error().contains("harness's own"));
    assert!(tokens(&mica).is_empty());
}

#[test]
fn a_token_goes_to_each_asker_by_its_name_and_a_late_asker_gets_the_kept_one_at_once() {
    let rig = Rig::new();
    let mac = rig.stdio();
    let (_early, early) = rig.start(&mac);
    wants(&early, "docs", KEY, "startup");
    marker(&early);
    assert!(matches!(&before_marker(&mac)[..], [Outbound::McpTokenWanted(_)]));
    mac.send(json!({"type":"mcp-token","key":KEY,"authorization":"Bearer one","state":"ok"}));
    wait_for("the early agent's token", || tokens(&early).len() == 1);
    assert_eq!(tokens(&early), [token("docs", Some("Bearer one"), "ok")]);

    // the same server, named and spelt otherwise: no trip to the Mac
    let (_late, late) = rig.start(&mac);
    wants(&late, "team-docs", "https://DOCS.example/mcp/", "startup");
    marker(&late);
    assert!(before_marker(&mac).is_empty());
    wait_for("the late agent's token", || !tokens(&late).is_empty());
    assert_eq!(tokens(&late), [token("team-docs", Some("Bearer one"), "ok")]);

    // a refresh reaches both, each by its own name
    mac.send(json!({"type":"mcp-token","key":KEY,"authorization":"Bearer two","state":"ok"}));
    wait_for("both refreshed", || {
        tokens(&early).len() == 2 && tokens(&late).len() == 2
    });
    assert_eq!(tokens(&early)[1], token("docs", Some("Bearer two"), "ok"));
    assert_eq!(tokens(&late)[1], token("team-docs", Some("Bearer two"), "ok"));

    // a 401 goes to the Mac, whatever is kept
    wants(&late, "team-docs", KEY, "unauthorized");
    marker(&late);
    let seen = before_marker(&mac);
    let [Outbound::McpTokenWanted(wanted)] = &seen[..] else {
        panic!("not one want: {seen:?}")
    };
    assert_eq!(wanted.reason, McpTokenReason::Unauthorized);
    assert_eq!(tokens(&late).len(), 2);
}

#[test]
fn with_no_stdio_client_a_want_is_answered_needs_fxmacroscope() {
    let rig = Rig::new();
    let human = rig.client();
    let (_session, mica) = rig.start(&human);
    wants(&mica, "docs", KEY, "startup");
    marker(&mica);
    assert!(before_marker(&human).is_empty());
    wait_for("the answer", || !tokens(&mica).is_empty());
    assert_eq!(tokens(&mica), [token("docs", None, "needs_fxmacroscope")]);
}
