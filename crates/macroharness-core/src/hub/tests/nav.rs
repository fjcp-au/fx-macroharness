//! The sidebar's tree through the hub (`hub::nav`): a new client's
//! `nav-root` and `nav-microspace`s, the throttle, nothing sent for a tree
//! that didn't change, a microspace gone from the walk dropped, and, on
//! each change an agent's row shows, the listing pushed before the tree,
//! once, and nothing for a turn starting; an agent's shells, opened and
//! closed by its toolbox after the tree was sent, and after a restart; a
//! terminal at its shell's `cwd`, or where it started; an agent where its
//! package is, whatever its `cwd` or home.

use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};

use macroharness_wire::nav::{NavKind, NavNode};
use microprotocol::file_session::About;

use super::files::{conversation, convos};
use super::*;

/// a folder agent's conversation in `ms`
const NOTES: &str = "2026-11-13-100000+1100-notes";

/// the conversation a started agent takes, in `ms`
const TABS: &str = "2026-11-05-100000+1100-tabs";
const TABS_STAMP: &str = "2026-11-05-100000+1100";

/// a rig whose tree follows each change, summaries told at once
fn following() -> Rig {
    Rig::over(tempfile::tempdir().unwrap(), |settings| {
        settings.nav_follow = true;
        settings.summary_interval = Duration::ZERO;
    })
}

/// an agent started on `tabs`, its conversation told, and what that
/// pushed let pass
fn tabs(rig: &Rig) -> (Watcher, String, Fake) {
    conversation(rig.root.path(), TABS, &About::Folder);
    let client = rig.client();
    let (session, mica) = rig.start(&client);
    mica.says(json!({"type":"conversation-changed","id":"tabs","stamp":TABS_STAMP}));
    settled(&client);
    (client, session, mica)
}

/// what the hub pushed once the throttle has passed: each listing with no
/// `req`, `nav-root` and `nav-microspace`, in order, up to a ping's pong
///
/// A build's gap grows with its time, up to `NAV_GAP_MAX`, so a slow build
/// (a loaded machine) pushes later than the throttle: it polls until
/// something came, for at most that gap, then takes one more round.
fn settled(watcher: &Watcher) -> Vec<Outbound> {
    let deadline = Instant::now() + crate::hub::nav::NAV_GAP_MAX + NAV_THROTTLE * 4;
    let mut found = Vec::new();
    let mut rounds_after = 0;
    loop {
        thread::sleep(NAV_THROTTLE * 2);
        watcher.send(json!({"type":"ping","req":"settled"}));
        loop {
            match raw(watcher) {
                Outbound::Pong { .. } => break,
                line @ (Outbound::Conversations { req: None, .. }
                | Outbound::NavRoot { .. }
                | Outbound::NavMicrospace { .. }) => found.push(line),
                _ => {}
            }
        }
        if !found.is_empty() {
            rounds_after += 1;
        }
        if rounds_after >= 2 || Instant::now() >= deadline {
            return found;
        }
    }
}

/// a following rig whose agents' toolboxes hold their shells (the shell
/// link), summaries told at `interval`
fn linked(interval: Duration) -> Rig {
    Rig::over(tempfile::tempdir().unwrap(), |settings| {
        settings.nav_follow = true;
        settings.summary_interval = interval;
        settings.shells = true;
    })
}

/// the agent's toolbox writes one frame up `mica`'s shell link
fn toolbox_says(mica: &Fake, frame: Value) {
    let link = mica.link.clone().expect("spawned with a shell link");
    (&*link)
        .write_all(format!("{frame}\n").as_bytes())
        .unwrap();
}

/// the toolbox opened shell `name` at `ms`
fn opened(rig: &Rig, mica: &Fake, name: &str) {
    let cwd = rig.root.path().join("ms");
    toolbox_says(
        mica,
        json!({"type":"shell-opened","shell":name,"cwd":cwd.to_str().unwrap(),"sandboxed":true}),
    );
}

/// the shells' names under the agents' rows in `nodes`, in order
fn shells_in(nodes: &[NavNode]) -> Vec<String> {
    let mut found = Vec::new();
    for node in nodes {
        if node.kind == NavKind::Shell {
            found.extend(node.shell.clone());
        }
        found.extend(shells_in(&node.children));
    }
    found
}

/// the shells in the last `nav-microspace` for `ms` among `lines` (`None`:
/// none was sent)
fn ms_shells(lines: &[Outbound]) -> Option<Vec<String>> {
    lines.iter().rev().find_map(|line| match line {
        Outbound::NavMicrospace { location, nodes } if location == "ms" => Some(shells_in(nodes)),
        _ => None,
    })
}

/// a rig over a root with `ms` and a second microspace, `other`
fn two() -> Rig {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("other/.microspace")).unwrap();
    Rig::over(root, |_| {})
}

/// a client, read raw past its hello
fn raw_client(rig: &Rig) -> Watcher {
    let watcher = Watcher(rig.handle.connect());
    assert!(matches!(raw(&watcher), Outbound::Hello { .. }));
    watcher
}

/// the next line, whatever it is
fn raw(watcher: &Watcher) -> Outbound {
    watcher.0.recv_timeout(WAIT).expect("a line within the wait")
}

/// the next `nav-root`'s nodes, past anything else
fn next_root(watcher: &Watcher) -> Vec<NavNode> {
    loop {
        if let Outbound::NavRoot { nodes } = raw(watcher) {
            return nodes;
        }
    }
}

/// the nav lines that come before a ping's pong (the hub works in order)
fn nav_lines(watcher: &Watcher) -> Vec<Outbound> {
    watcher.send(json!({"type":"ping","req":"nav"}));
    let mut found = Vec::new();
    loop {
        match raw(watcher) {
            Outbound::Pong { .. } => return found,
            line @ (Outbound::NavRoot { .. } | Outbound::NavMicrospace { .. }) => found.push(line),
            _ => {}
        }
    }
}

/// `microspaces` asked for and answered (the first listing is only noted;
/// a later one that differs marks the tree changed)
fn listed(watcher: &Watcher) {
    watcher.send(json!({"type":"microspaces"}));
    while !matches!(raw(watcher), Outbound::Microspaces { .. }) {}
}

/// the microspaces' locations in a `nav-root`
fn locations(nodes: &[NavNode]) -> Vec<String> {
    nodes
        .iter()
        .flat_map(|node| match node.kind {
            NavKind::Microspace => node.location.clone().into_iter().collect(),
            _ => locations(&node.children),
        })
        .collect()
}

#[test]
fn a_new_client_gets_the_root_then_each_microspaces_rows_after_the_scheduled_prompts() {
    let rig = two();
    conversation(rig.root.path(), NOTES, &About::Folder);
    let client = raw_client(&rig);
    let mut lines = Vec::new();
    while lines.len() < 3 {
        match raw(&client) {
            line @ (Outbound::NavRoot { .. } | Outbound::NavMicrospace { .. }) => lines.push(line),
            Outbound::ScheduledPrompts { .. } => {
                assert!(lines.is_empty(), "the tree comes after the schedules")
            }
            _ => {}
        }
    }
    let Outbound::NavRoot { nodes } = &lines[0] else {
        panic!("the root first: {lines:?}")
    };
    assert_eq!(locations(nodes), ["ms", "other"]);
    let Outbound::NavMicrospace { location, nodes } = &lines[1] else {
        panic!("{lines:?}")
    };
    assert_eq!(location, "ms");
    assert_eq!(nodes.len(), 1, "{nodes:?}");
    assert_eq!(nodes[0].kind, NavKind::Agent);
    assert_eq!(nodes[0].id.as_deref(), Some(NOTES));
    assert_eq!(
        lines[2],
        Outbound::NavMicrospace {
            location: "other".into(),
            nodes: Vec::new()
        }
    );
    // a second client gets the same tree, and the first nothing more
    let second = raw_client(&rig);
    assert_eq!(next_root(&second), *nodes_of(&lines[0]));
    thread::sleep(NAV_THROTTLE * 2);
    assert!(nav_lines(&client).is_empty(), "an unchanged tree is not sent");
}

fn nodes_of(line: &Outbound) -> &Vec<NavNode> {
    match line {
        Outbound::NavRoot { nodes } => nodes,
        other => panic!("not a nav-root: {other:?}"),
    }
}

#[test]
fn a_change_is_sent_once_and_no_sooner_than_the_throttle_after_the_last() {
    let rig = Rig::new();
    let started = Instant::now();
    let client = raw_client(&rig);
    assert_eq!(locations(&next_root(&client)), ["ms"]);
    listed(&client);
    std::fs::create_dir_all(rig.root.path().join("new/.microspace")).unwrap();
    listed(&client);
    assert_eq!(locations(&next_root(&client)), ["ms", "new"]);
    assert!(
        started.elapsed() >= NAV_THROTTLE,
        "sent {:?} after the connect",
        started.elapsed()
    );
    // the new microspace's rows, and nothing else
    thread::sleep(NAV_THROTTLE * 2);
    assert_eq!(
        nav_lines(&client),
        [Outbound::NavMicrospace {
            location: "new".into(),
            nodes: Vec::new()
        }]
    );
}

#[test]
fn a_microspace_gone_from_the_walk_is_dropped_from_the_root_with_no_rows_sent() {
    let rig = two();
    let client = raw_client(&rig);
    assert_eq!(locations(&next_root(&client)), ["ms", "other"]);
    listed(&client);
    std::fs::remove_dir_all(rig.root.path().join("other/.microspace")).unwrap();
    listed(&client);
    assert_eq!(locations(&next_root(&client)), ["ms"]);
    thread::sleep(NAV_THROTTLE * 2);
    assert!(nav_lines(&client).is_empty(), "no rows for the one gone");
}

#[test]
fn a_star_pushes_the_listing_once_and_a_turn_starting_sends_nothing() {
    let rig = following();
    let (client, _session, mica) = tabs(&rig);
    mica.says(json!({"type":"title","activity":"working"}));
    let lines = settled(&client);
    assert!(lines.is_empty(), "a turn starting sends nothing: {lines:?}");
    // MICA writes the star to its meta, then tells it
    let meta = json!({
        "format":"mica-conversation-meta","version":2,"about":About::Folder,"starred":true
    });
    std::fs::write(
        convos(rig.root.path()).join(TABS).join("meta.json"),
        meta.to_string(),
    )
    .unwrap();
    mica.says(json!({"type":"meta-changed","starred":true}));
    let lines = settled(&client);
    // one agent: the star moves no row, so the listing alone
    let [Outbound::Conversations { req: None, items }] = lines.as_slice() else {
        panic!("one listing, no tree: {lines:?}")
    };
    assert!(
        items
            .iter()
            .any(|info| info.stamp == TABS_STAMP && info.starred),
        "{items:?}"
    );
    let again = settled(&client);
    assert!(again.is_empty(), "sent once: {again:?}");
}

/// 013528: an active agent's `/stay-awake` reaches the listing at once
#[test]
fn stay_awake_pushes_the_listing_once() {
    let rig = following();
    let (client, _session, mica) = tabs(&rig);
    // MICA writes the mark to its meta, then tells it
    let meta = json!({
        "format":"mica-conversation-meta","version":2,"about":About::Folder,"stay-awake":true
    });
    std::fs::write(
        convos(rig.root.path()).join(TABS).join("meta.json"),
        meta.to_string(),
    )
    .unwrap();
    mica.says(json!({"type":"meta-changed","stay_awake":true}));
    let lines = settled(&client);
    // it moves no row, so the listing alone
    let [Outbound::Conversations { req: None, items }] = lines.as_slice() else {
        panic!("one listing, no tree: {lines:?}")
    };
    assert!(
        items
            .iter()
            .any(|info| info.stamp == TABS_STAMP && info.stay_awake),
        "{items:?}"
    );
    let again = settled(&client);
    assert!(again.is_empty(), "sent once: {again:?}");
}

#[test]
fn an_agent_ending_pushes_its_listing_before_the_rows_it_changes() {
    let rig = following();
    let (client, session, _mica) = tabs(&rig);
    client.send(json!({"type":"stop","session":session}));
    let lines = settled(&client);
    let listing = lines
        .iter()
        .position(|line| {
            matches!(line, Outbound::Conversations { items, .. }
                if items.iter().any(|info| info.stamp == TABS_STAMP && info.session.is_none()))
        })
        .unwrap_or_else(|| panic!("no listing without the session: {lines:?}"));
    let rows = lines
        .iter()
        .position(|line| matches!(line, Outbound::NavMicrospace { location, .. } if location == "ms"))
        .unwrap_or_else(|| panic!("no rows for ms: {lines:?}"));
    assert!(listing < rows, "the listing first: {lines:?}");
}

#[test]
fn a_client_back_after_a_drop_gets_the_listings_then_the_tree_again() {
    let rig = following();
    let (client, _session, _mica) = tabs(&rig);
    client.0.input.lose();
    client.0.input.resume();
    let lines = settled(&client);
    let listing = lines
        .iter()
        .position(|line| {
            matches!(line, Outbound::Conversations { items, .. }
                if items.iter().any(|info| info.stamp == TABS_STAMP))
        })
        .unwrap_or_else(|| panic!("no listing with tabs: {lines:?}"));
    let root = lines
        .iter()
        .position(|line| matches!(line, Outbound::NavRoot { .. }))
        .unwrap_or_else(|| panic!("no root: {lines:?}"));
    let rows = lines
        .iter()
        .position(|line| matches!(line, Outbound::NavMicrospace { location, .. } if location == "ms"))
        .unwrap_or_else(|| panic!("no rows for ms: {lines:?}"));
    assert!(listing < root && root < rows, "listing, root, rows: {lines:?}");
    let again = settled(&client);
    assert!(again.is_empty(), "nothing more: {again:?}");
}

#[test]
fn a_shell_the_toolbox_opens_after_the_tree_was_sent_shows_under_its_agent_until_it_closes() {
    let rig = linked(Duration::ZERO);
    let (client, _session, mica) = tabs(&rig);
    opened(&rig, &mica, "1");
    let lines = settled(&client);
    assert_eq!(ms_shells(&lines), Some(vec!["1".to_owned()]), "{lines:?}");
    opened(&rig, &mica, "2");
    let lines = settled(&client);
    assert_eq!(
        ms_shells(&lines),
        Some(vec!["1".to_owned(), "2".to_owned()]),
        "{lines:?}"
    );
    toolbox_says(&mica, json!({"type":"shell-closed","shell":"1"}));
    let lines = settled(&client);
    assert_eq!(ms_shells(&lines), Some(vec!["2".to_owned()]), "{lines:?}");
}

/// 115119: a change only the tree shows (a shell) rebuilds it from the
/// listing last read, not the disk: a star written but not told is not
/// seen; once told, the listing is read again
#[test]
fn a_shell_opened_rebuilds_the_tree_without_reading_the_agents_again() {
    let rig = linked(Duration::ZERO);
    let (client, _session, mica) = tabs(&rig);
    let meta = json!({
        "format":"mica-conversation-meta","version":2,"about":About::Folder,"starred":true
    });
    std::fs::write(
        convos(rig.root.path()).join(TABS).join("meta.json"),
        meta.to_string(),
    )
    .unwrap();
    opened(&rig, &mica, "1");
    let lines = settled(&client);
    assert_eq!(ms_shells(&lines), Some(vec!["1".to_owned()]), "{lines:?}");
    assert!(
        !lines
            .iter()
            .any(|line| matches!(line, Outbound::Conversations { .. })),
        "the agents are not read again for a shell: {lines:?}"
    );
    mica.says(json!({"type":"meta-changed","starred":true}));
    let lines = settled(&client);
    let [Outbound::Conversations { req: None, items }] = lines.as_slice() else {
        panic!("one listing, no tree: {lines:?}")
    };
    assert!(
        items
            .iter()
            .any(|info| info.stamp == TABS_STAMP && info.starred),
        "{items:?}"
    );
}

#[test]
fn a_shell_opened_while_the_summary_is_held_back_still_reaches_the_tree() {
    // the summary was just told (a turn starting), so the shell's waits
    // for the interval
    let rig = linked(Duration::from_millis(400));
    let (client, _session, mica) = tabs(&rig);
    mica.says(json!({"type":"title","activity":"working"}));
    opened(&rig, &mica, "1");
    let mut lines = settled(&client);
    lines.extend(settled(&client));
    lines.extend(settled(&client));
    assert_eq!(ms_shells(&lines), Some(vec!["1".to_owned()]), "{lines:?}");
}

#[test]
fn after_a_restart_the_new_toolboxs_shells_show_under_the_agent() {
    let rig = linked(Duration::ZERO);
    let (client, _session, old) = tabs(&rig);
    opened(&rig, &old, "1");
    settled(&client);
    old.says(json!({"type":"restart-requested"}));
    old.events.exited(Some(0));
    wait_for("the restart", || rig.spawned() == 2);
    let new = rig.fake(1);
    let lines = settled(&client);
    assert_eq!(ms_shells(&lines), Some(Vec::new()), "the old shells gone: {lines:?}");
    // the new MICA's toolbox reruns its shells
    opened(&rig, &new, "1");
    let lines = settled(&client);
    assert_eq!(ms_shells(&lines), Some(vec!["1".to_owned()]), "{lines:?}");
}

/// whether the last listing among `lines` has `stamp`'s agent stopped
/// (`None`: no listing named it)
fn listed_stopped(lines: &[Outbound], stamp: &str) -> Option<bool> {
    lines.iter().rev().find_map(|line| match line {
        Outbound::Conversations { items, .. } => items
            .iter()
            .find(|info| info.stamp == stamp)
            .map(|info| info.stop.is_some()),
        _ => None,
    })
}

#[test]
fn stopping_and_carrying_on_an_agent_no_session_runs_pushes_its_listing() {
    let rig = following();
    conversation(rig.root.path(), NOTES, &About::Folder);
    let stamp = "2026-11-13-100000+1100";
    let client = rig.client();
    settled(&client);
    client.send(json!({"type":"stop-after-turn","agent":"ms/notes"}));
    let lines = settled(&client);
    assert_eq!(listed_stopped(&lines, stamp), Some(true), "{lines:?}");
    client.send(json!({"type":"carry-on","agent":"ms/notes"}));
    let lines = settled(&client);
    assert_eq!(listed_stopped(&lines, stamp), Some(false), "{lines:?}");
}

/// the keys of `nodes` and their children, as paths of keys (`a > b`)
fn key_paths(nodes: &[NavNode], above: &str) -> Vec<String> {
    let mut found = Vec::new();
    for node in nodes {
        let path = match above {
            "" => node.key.clone(),
            above => format!("{above} > {}", node.key),
        };
        found.extend(key_paths(&node.children, &path));
        found.push(path);
    }
    found
}

/// the last `nav-root` and `nav-microspace` for `ms` among `lines`, as key
/// paths (`None`: none was sent)
fn last_tree(lines: &[Outbound]) -> (Option<Vec<String>>, Option<Vec<String>>) {
    let root = lines.iter().rev().find_map(|line| match line {
        Outbound::NavRoot { nodes } => Some(key_paths(nodes, "")),
        _ => None,
    });
    let ms = lines.iter().rev().find_map(|line| match line {
        Outbound::NavMicrospace { location, nodes } if location == "ms" => Some(key_paths(nodes, "")),
        _ => None,
    });
    (root, ms)
}

#[test]
fn a_terminal_sits_at_its_shells_cwd_inside_the_macrospace_else_where_it_started() {
    let rig = following();
    let client = rig.client();
    let (session, shell) = start_terminal(&rig, &client, json!({"rows":24,"cols":80,"cwd":"docs"}));
    let key = format!("terminal:{session}");
    let cd = |dir: &Path| {
        let osc = format!("\x1b]7;file://localhost{}\x07$ ", dir.display());
        shell.says(json!({"type":"output","data":b64(osc.as_bytes())}));
    };

    // before its first OSC 7: the folder it started in
    let (_, ms) = last_tree(&settled(&client));
    let ms = ms.expect("ms's rows");
    assert!(ms.contains(&format!("ms/docs > {key}")), "{ms:?}");

    // its shell leaves the microspace for a folder of the macrospace
    cd(&rig.root.path().join("tools/bin"));
    let (root, ms) = last_tree(&settled(&client));
    let root = root.expect("the root");
    assert!(root.contains(&format!("tools > tools/bin > {key}")), "{root:?}");
    assert!(!ms.expect("ms's rows").iter().any(|path| path.ends_with(&key)));

    // back inside the microspace, at its root
    cd(&rig.root.path().join("ms"));
    let (root, ms) = last_tree(&settled(&client));
    assert!(!root.expect("the root").iter().any(|path| path.ends_with(&key)));
    assert!(ms.expect("ms's rows").contains(&key));

    // outside the macrospace: where it started
    cd(Path::new("/"));
    let (_, ms) = last_tree(&settled(&client));
    assert!(ms.expect("ms's rows").contains(&format!("ms/docs > {key}")));
}

/// 153920: a `cd` in a running agent sends no tree, and neither it nor a
/// new home moves its row (with no package: the root)
#[test]
fn a_cd_in_a_running_agent_leaves_its_row_where_it_was() {
    let rig = following();
    std::fs::create_dir_all(rig.root.path().join("ms/docs")).unwrap();
    let (client, _session, mica) = tabs(&rig);
    // the agents' rows below another row
    let nested = |lines: &[Outbound]| -> Vec<String> {
        let ms = last_tree(lines).1.unwrap_or_default();
        ms.into_iter().filter(|path| path.contains(" > agent:")).collect()
    };
    mica.says(json!({"type":"cwd-changed","cwd":"docs"}));
    let lines = settled(&client);
    assert!(
        !lines.iter().any(|line| matches!(line, Outbound::NavMicrospace { .. })),
        "a cd sends no tree: {lines:?}"
    );
    mica.says(json!({"type":"cwd-changed","cwd":"docs","home":"docs"}));
    let lines = settled(&client);
    assert_eq!(nested(&lines), Vec::<String>::new(), "{lines:?}");
}

/// 153920: an agent node whose folder changed is logged, with its old and
/// new folders; one new, gone or left in place is not
#[test]
fn an_agent_node_whose_folder_changed_is_logged() {
    use super::super::nav::moved_lines;
    let agent = |id: &str| NavNode::agent("ms", id, id, None);
    let before = vec![agent("a"), agent("b"), agent("gone")];
    let after = vec![
        NavNode::directory("ms/docs", "docs").with(vec![agent("a")]),
        agent("b"),
        agent("new"),
    ];
    assert_eq!(moved_lines("ms", &before, &before), Vec::<String>::new());
    assert_eq!(
        moved_lines("ms", &before, &after),
        ["nav: agent agent:ms|a moved from ms to ms/docs"]
    );
}

/// 023238: an editor on a file inside an agent's package makes no directory
/// row in `nav-microspace`, where one on an ordinary file does
#[test]
fn an_editor_on_a_file_inside_an_agent_package_makes_no_rows() {
    let rig = following();
    let package = format!("tabs{}", microprotocol_util::locations::package_suffix());
    let inside = rig.root.path().join("ms").join(&package).join("conversation");
    std::fs::create_dir_all(&inside).unwrap();
    std::fs::write(inside.join("segments"), "x\n").unwrap();
    std::fs::create_dir_all(rig.root.path().join("ms/docs")).unwrap();
    std::fs::write(rig.root.path().join("ms/docs/a.md"), "# A\n").unwrap();
    let client = rig.client();

    let (_, _plain) = rig.edit(&client, "docs/a.md");
    let (_, ms) = last_tree(&settled(&client));
    let ms = ms.expect("ms's rows");
    assert!(ms.iter().any(|path| path.starts_with("ms/docs")), "{ms:?}");

    let (_, _packaged) = rig.edit(&client, &format!("{package}/conversation/segments"));
    let (_, ms) = last_tree(&settled(&client));
    let ms = ms.unwrap_or_default();
    assert!(
        !ms.iter()
            .any(|path| path.contains(&package) || path.contains("conversation") || path.contains("segments")),
        "{ms:?}"
    );
}

/// 065150: a slow build earns a gap, capped; a quick one leaves the throttle
#[test]
fn a_slow_builds_gap_grows_with_its_time_and_is_capped_065150() {
    use super::super::nav::{due_after, earned_gap, Nav, NAV_GAP_MAX, NAV_SHARE};
    let throttle = Duration::from_secs(1);
    let now = Instant::now();
    // 1 s build: four times its time
    assert_eq!(earned_gap(Duration::from_secs(1)), Duration::from_secs(1) * NAV_SHARE);
    // a very slow build: the cap
    assert_eq!(earned_gap(Duration::from_secs(60)), NAV_GAP_MAX);
    // the next look waits for the gap after the last build, not the throttle alone
    let at = Some(now);
    assert_eq!(due_after(at, Duration::from_secs(4), throttle, now), now + Duration::from_secs(4));
    // a quick build earned less than the throttle: the throttle holds
    assert_eq!(due_after(at, Duration::from_millis(10), throttle, now), now + throttle);
    // never in the past, and at once with no build yet
    assert_eq!(due_after(at, Duration::from_secs(4), throttle, now + Duration::from_secs(9)), now + Duration::from_secs(9));
    assert_eq!(due_after(None, Duration::from_secs(4), throttle, now), now);
    // a client's departure starts a fresh `Nav`: no gap
    assert_eq!(Nav::default().gap, Duration::ZERO);
}
