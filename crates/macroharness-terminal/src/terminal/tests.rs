//! The terminal runtime alone: its launch, the redraw a late watcher gets,
//! and who controls the size.

use super::*;

const A: ClientId = 1;
const B: ClientId = 2;
const C: ClientId = 3;

fn size(rows: u16, cols: u16) -> TermSize {
    TermSize { rows, cols }
}

/// what the shell writes, as the PTY reports it
fn output(bytes: &[u8]) -> Value {
    json!({"type":"output","data":STANDARD.encode(bytes)})
}

fn input(text: &str) -> Value {
    json!({"type":"input","data":STANDARD.encode(text)})
}

/// a terminal that has shown `bytes`
fn showing(size: TermSize, bytes: &[u8]) -> Terminal {
    let mut terminal = Terminal::new(size);
    terminal.output(output(bytes));
    terminal
}

/// a fresh emulator, as a late watcher's panel, fed only the redraw
fn panel_after_redraw(terminal: &mut Terminal) -> vt100::Parser {
    let (rows, cols) = nonzero(terminal.size);
    let mut panel = vt100::Parser::new(rows, cols, SCROLLBACK);
    panel.process(&terminal.redraw());
    panel
}

/// every row of an emulator, scrollback first, as plain text
fn all_rows<C: vt100::Callbacks>(emulator: &mut vt100::Parser<C>) -> Vec<String> {
    let screen = emulator.screen_mut();
    let rows = usize::from(screen.size().0.get());
    let cols = screen.size().1.get();
    let mut lines = Vec::new();
    let mut offset = screen.scrollback_len();
    while offset > 0 {
        screen.set_scrollback(offset);
        let take = offset.min(rows);
        lines.extend(screen.rows(0, cols).take(take));
        offset -= take;
    }
    screen.set_scrollback(0);
    lines.extend(screen.rows(0, cols));
    lines
}

fn numbered(count: usize) -> Vec<u8> {
    (1..=count)
        .map(|n| format!("line {n}\r\n"))
        .collect::<String>()
        .into_bytes()
}

// --- launch

#[test]
fn launch_runs_a_login_shell_on_a_pty() {
    let dir = tempfile::tempdir().unwrap();
    let (launch, terminal) = launch(dir.path(), &Value::Null, "/bin/zsh").unwrap();
    assert_eq!(
        launch,
        Launch {
            program: "/bin/zsh".into(),
            args: vec!["-l".into()],
            dir: dir.path().to_path_buf(),
            env: vec![
                ("TERM".into(), "xterm-256color".into()),
                ("COLORTERM".into(), "truecolor".into()),
            ],
            pty: Some(DEFAULT_SIZE),
        }
    );
    assert_eq!(terminal.size, DEFAULT_SIZE);
    assert_eq!(terminal.controller(), None);
}

#[test]
fn launch_takes_a_size_and_a_cwd_inside_the_location() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("docs")).unwrap();
    let payload = json!({"rows":40,"cols":120,"cwd":"docs/"});
    let (launch, terminal) = super::launch(dir.path(), &payload, "sh").unwrap();
    assert_eq!(launch.dir, dir.path().join("docs"));
    assert_eq!(launch.pty, Some(size(40, 120)));
    assert_eq!(terminal.size, size(40, 120));
    assert_eq!(terminal.emulator.screen().size().0.get(), 40);

    let refused = |payload: Value| super::launch(dir.path(), &payload, "sh").err().unwrap();
    assert_eq!(
        refused(json!({"cwd":".."})),
        "cwd \"..\" is outside the location"
    );
    assert_eq!(
        refused(json!({"rows":0})),
        "a terminal has 1 to 1000 rows and columns, not 0x80"
    );
    assert_eq!(
        refused(json!({"cols":70000})),
        "a terminal has 1 to 1000 rows and columns, not 24x70000"
    );
    assert!(refused(json!({"conversation":"x"})).starts_with("bad terminal start payload"));
    assert!(refused(json!({"rows":-3})).starts_with("bad terminal start payload"));
}

#[test]
fn launch_sets_the_payloads_env_over_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let payload = json!({"env":{"ZDOTDIR":"/tmp/shim","TERM":"xterm","EMPTY":""}});
    let (launch, _) = super::launch(dir.path(), &payload, "sh").unwrap();
    // set in order, so the payload's TERM wins
    assert_eq!(
        launch.env,
        vec![
            ("TERM".into(), "xterm-256color".into()),
            ("COLORTERM".into(), "truecolor".into()),
            ("EMPTY".into(), String::new()),
            ("TERM".into(), "xterm".into()),
            ("ZDOTDIR".into(), "/tmp/shim".into()),
        ]
    );

    let refused = |payload: Value| super::launch(dir.path(), &payload, "sh").err().unwrap();
    for key in ["", "A=B", "A\u{0}B"] {
        assert_eq!(
            refused(json!({"env":{key:"x"}})),
            format!("an `env` name is not empty and has no `=` or NUL, not {key:?}")
        );
    }
    assert_eq!(
        refused(json!({"env":{"A":"x\u{0}y"}})),
        "the `env` value of A has a NUL"
    );
    assert!(refused(json!({"env":{"A":1}})).starts_with("bad terminal start payload"));
    assert!(refused(json!({"env":["A"]})).starts_with("bad terminal start payload"));
}

// --- output and the redraw

#[test]
fn output_goes_to_every_watcher_whole_and_feeds_the_emulator() {
    let mut terminal = Terminal::new(size(5, 20));
    let line = output(b"hello");
    assert_eq!(
        terminal.output(line.clone()),
        Outcome {
            deliveries: vec![Delivery {
                to: Route::All,
                payload: line
            }],
            to_instance: vec![],
        }
    );
    assert_eq!(terminal.emulator.screen().contents(), "hello");

    // a line of some other type passes too, and feeds nothing
    let other = json!({"type":"newer","data":"aGk="});
    assert_eq!(terminal.output(other.clone()).deliveries[0].payload, other);
    assert_eq!(terminal.emulator.screen().contents(), "hello");
}

#[test]
fn the_redraw_shows_the_screen_and_the_cursor() {
    let mut terminal = showing(
        size(6, 30),
        b"first\r\n\x1b[1;31mred bold\x1b[m plain\r\n$ ls\x1b[3D",
    );
    let mut panel = panel_after_redraw(&mut terminal);
    assert_eq!(
        panel.screen().contents_formatted(),
        terminal.emulator.screen().contents_formatted()
    );
    assert_eq!(panel.screen().cursor_position(), (2, 1));
    assert_eq!(panel.screen().scrollback_len(), 0);
    assert_eq!(all_rows(&mut panel), all_rows(&mut terminal.emulator));
}

#[test]
fn the_redraw_puts_the_scrollback_in_the_panels_scrollback() {
    let mut terminal = showing(size(5, 20), &numbered(30));
    let mut panel = panel_after_redraw(&mut terminal);
    // 30 lines and the prompt's empty line: 26 above a 5-row screen
    assert_eq!(terminal.emulator.screen().scrollback_len(), 26);
    assert_eq!(panel.screen().scrollback_len(), 26);
    assert_eq!(all_rows(&mut panel), all_rows(&mut terminal.emulator));
    assert_eq!(
        panel.screen().contents(),
        "line 27\nline 28\nline 29\nline 30"
    );
}

#[test]
fn the_scrollback_is_capped() {
    let mut terminal = showing(size(4, 20), &numbered(800));
    assert_eq!(terminal.emulator.screen().scrollback_len(), SCROLLBACK);
    let mut panel = panel_after_redraw(&mut terminal);
    let rows = all_rows(&mut panel);
    assert_eq!(rows.len(), SCROLLBACK + 4);
    assert_eq!(rows[0], format!("line {}", 800 + 1 - (SCROLLBACK + 3)));
    assert_eq!(rows, all_rows(&mut terminal.emulator));
}

#[test]
fn the_redraw_of_a_full_screen_program_is_its_screen_alone() {
    let mut terminal = showing(size(4, 20), &numbered(10));
    terminal.output(output(b"\x1b[?1049h\x1b[H\x1b[2Jvim, say\x1b[3;5H"));
    let redraw = terminal.redraw();
    assert!(redraw.starts_with(b"\x1bc\x1b[?1049h"));
    let mut panel = panel_after_redraw(&mut terminal);
    assert!(panel.screen().alternate_screen());
    assert_eq!(panel.screen().contents(), "vim, say");
    assert_eq!(panel.screen().cursor_position(), (2, 4));
    assert_eq!(all_rows(&mut panel)[0], "vim, say");
}

#[test]
fn a_late_watcher_gets_the_size_then_the_redraw() {
    let mut terminal = showing(size(5, 20), &numbered(12));
    terminal.started(A);
    let catchup = terminal.attached(B);
    assert_eq!(catchup.to_instance, Vec::<String>::new());
    assert_eq!(
        catchup.to_watcher[0],
        json!({"type":"size","rows":5,"cols":20,"control":false})
    );
    assert_eq!(catchup.to_watcher[1]["type"], "output");
    let data = catchup.to_watcher[1]["data"].as_str().unwrap();
    assert_eq!(STANDARD.decode(data).unwrap(), terminal.redraw());
}

// --- input

#[test]
fn keystrokes_from_any_watcher_go_down() {
    let mut terminal = Terminal::new(DEFAULT_SIZE);
    terminal.started(A);
    for watcher in [A, B] {
        assert_eq!(
            terminal.input(watcher, &input("ls\r")),
            Ok(Forward {
                line: Some(r#"{"type":"input","data":"bHMN"}"#.into()),
                resolved: None,
                deliveries: vec![],
            })
        );
    }
    for bad in [
        json!({"type":"input"}),
        json!({"type":"input","data":"not base64!"}),
        json!({"type":"input","data":7}),
    ] {
        assert_eq!(
            terminal.input(A, &bad).unwrap_err(),
            "a terminal's `input` carries its bytes as base64 in `data`"
        );
    }
    for bad in [json!("ls"), json!({"type":"line","text":"ls"})] {
        assert_eq!(
            terminal.input(A, &bad).unwrap_err(),
            "a terminal's input is `input`, `resize` or `take-control`"
        );
    }
}

// --- the size

fn sizes(rows: u16, cols: u16, controller: ClientId) -> Vec<Delivery> {
    vec![
        Delivery {
            to: Route::Only(controller),
            payload: json!({"type":"size","rows":rows,"cols":cols,"control":true}),
        },
        Delivery {
            to: Route::AllBut(vec![controller]),
            payload: json!({"type":"size","rows":rows,"cols":cols,"control":false}),
        },
    ]
}

#[test]
fn the_starter_controls_the_size_and_only_the_controller_resizes() {
    let mut terminal = Terminal::new(DEFAULT_SIZE);
    assert_eq!(
        terminal.started(A),
        vec![Delivery {
            to: Route::Only(A),
            payload: json!({"type":"size","rows":24,"cols":80,"control":true}),
        }]
    );
    assert_eq!(terminal.controller(), Some(A));

    let resize = json!({"type":"resize","rows":30,"cols":100});
    assert_eq!(
        terminal.input(B, &resize).unwrap_err(),
        "only the watcher in control sizes the terminal: send `take-control` first"
    );
    assert_eq!(
        terminal.input(A, &resize),
        Ok(Forward {
            line: Some(r#"{"type":"resize","rows":30,"cols":100}"#.into()),
            resolved: None,
            deliveries: sizes(30, 100, A),
        })
    );
    assert_eq!(terminal.size, size(30, 100));
    assert_eq!(terminal.emulator.screen().size().1.get(), 100);

    for (bad, message) in [
        (
            json!({"type":"resize"}),
            "a `resize` needs `rows` and `cols`",
        ),
        (
            json!({"type":"resize","rows":30}),
            "a size is `rows` and `cols`, both whole numbers",
        ),
        (
            json!({"type":"resize","rows":0,"cols":10}),
            "a terminal has 1 to 1000 rows and columns, not 0x10",
        ),
    ] {
        assert_eq!(terminal.input(A, &bad).unwrap_err(), message);
    }
    assert_eq!(
        terminal.size,
        size(30, 100),
        "a refused resize changes nothing"
    );
}

#[test]
fn any_watcher_may_take_control_with_or_without_its_size() {
    let mut terminal = Terminal::new(DEFAULT_SIZE);
    terminal.started(A);

    // B takes control, fitting it to its panel
    assert_eq!(
        terminal.input(B, &json!({"type":"take-control","rows":50,"cols":60})),
        Ok(Forward {
            line: Some(r#"{"type":"resize","rows":50,"cols":60}"#.into()),
            resolved: None,
            deliveries: sizes(50, 60, B),
        })
    );
    assert_eq!(terminal.controller(), Some(B));
    assert!(terminal
        .input(A, &json!({"type":"resize","rows":1,"cols":1}))
        .is_err());

    // A takes it back as it is: nothing goes down, everyone is told
    assert_eq!(
        terminal.input(A, &json!({"type":"take-control"})),
        Ok(Forward {
            line: None,
            resolved: None,
            deliveries: sizes(50, 60, A),
        })
    );
    // the same size again needs no resize either
    assert_eq!(
        terminal
            .input(C, &json!({"type":"take-control","rows":50,"cols":60}))
            .unwrap()
            .line,
        None
    );
    assert_eq!(terminal.controller(), Some(C));
    assert!(terminal
        .input(C, &json!({"type":"take-control","rows":50}))
        .is_err());
}

#[test]
fn the_size_stays_when_the_controller_leaves() {
    let mut terminal = Terminal::new(DEFAULT_SIZE);
    terminal.started(A);
    terminal
        .input(A, &json!({"type":"resize","rows":40,"cols":90}))
        .unwrap();

    assert!(terminal.detached(B).is_empty());
    assert_eq!(terminal.controller(), Some(A), "B wasn't in control");
    assert!(terminal.detached(A).is_empty());
    assert_eq!(terminal.controller(), None);
    assert_eq!(terminal.size, size(40, 90));
    assert!(terminal.handover().is_empty(), "no one was left");

    // the first watcher to attach to a terminal no one controls gets control
    assert_eq!(
        terminal.attached(C).to_watcher[0],
        json!({"type":"size","rows":40,"cols":90,"control":true})
    );
    assert_eq!(terminal.controller(), Some(C));
    // and anyone may still take it
    assert_eq!(
        terminal
            .input(B, &json!({"type":"take-control"}))
            .unwrap()
            .deliveries,
        sizes(40, 90, B)
    );
}

#[test]
fn a_terminal_no_one_controls_goes_to_the_first_watcher_to_resize() {
    let mut terminal = Terminal::new(DEFAULT_SIZE);
    assert_eq!(terminal.controller(), None);
    let forward = terminal
        .input(B, &json!({"type":"resize","rows":30,"cols":100}))
        .unwrap();
    assert_eq!(forward.deliveries, sizes(30, 100, B));
    assert_eq!(terminal.size, size(30, 100));
    assert_eq!(terminal.controller(), Some(B));
    assert!(terminal
        .input(A, &json!({"type":"resize","rows":10,"cols":10}))
        .is_err());
}

#[test]
fn a_leaving_controller_hands_control_to_the_most_recently_active_watcher() {
    let mut terminal = Terminal::new(DEFAULT_SIZE);
    terminal.started(A);
    terminal.attached(B);
    terminal.attached(C);
    // B types after C attached
    terminal
        .input(B, &json!({"type":"input","data":"eA=="}))
        .unwrap();
    assert_eq!(terminal.controller(), Some(A));
    terminal.detached(A);
    assert_eq!(terminal.controller(), Some(B));
    assert_eq!(terminal.handover(), sizes(24, 80, B));
    assert!(terminal.handover().is_empty(), "told once");
    // a non-controller leaving changes nothing
    terminal.detached(C);
    assert!(terminal.handover().is_empty());
    assert_eq!(terminal.controller(), Some(B));
}

#[test]
fn the_summary_gives_the_size_the_controller_and_the_cwd_the_shell_reports() {
    let mut terminal = Terminal::new(size(24, 80));
    assert_eq!(
        terminal.summary(),
        Some(json!({"rows":24,"cols":80,"controller":null,"paused":false,"running":false}))
    );
    terminal.started(A);
    // OSC 7, as zsh and bash on macOS send it (BEL- and ST-terminated)
    terminal.output(output(b"\x1b]7;file://mac.local/home/me/My%20Stuff\x07$ "));
    assert_eq!(
        terminal.summary(),
        Some(
            json!({"rows":24,"cols":80,"controller":A,"paused":false,"running":false,"cwd":"/home/me/My Stuff"})
        )
    );
    terminal.output(output(b"\x1b]7;file:///tmp/a;b\x1b\\"));
    assert_eq!(terminal.summary().unwrap()["cwd"], json!("/tmp/a;b"));
    // what is no file URL leaves it be
    terminal.output(output(b"\x1b]7;http://elsewhere/\x07"));
    assert_eq!(terminal.summary().unwrap()["cwd"], json!("/tmp/a;b"));
}

// --- the paused label

fn paused(terminal: &Terminal) -> bool {
    terminal.summary().unwrap()["paused"] == json!(true)
}

/// a terminal at its prompt, labelled paused
fn paused_at_prompt() -> Terminal {
    let mut terminal = showing(size(24, 80), b"\x1b]7;file:///tmp\x07$ ");
    assert!(terminal.label_paused(true));
    assert!(paused(&terminal));
    terminal
}

#[test]
fn the_label_sets_and_clears_the_pause() {
    let mut terminal = paused_at_prompt();
    assert!(terminal.label_paused(false));
    assert!(!paused(&terminal));
}

#[test]
fn output_at_a_prompt_leaves_the_pause_but_typing_ends_it() {
    let mut terminal = paused_at_prompt();
    // a redraw, a repaint, an echo: no work
    terminal.output(output(b"\r$ ls"));
    assert!(paused(&terminal));
    // a resize isn't typing
    terminal.started(A);
    terminal
        .input(A, &json!({"type":"resize","rows":30,"cols":90}))
        .unwrap();
    assert!(paused(&terminal));
    terminal.input(B, &input("x")).unwrap();
    assert!(!paused(&terminal));
}

#[test]
fn a_command_starting_ends_the_pause_and_so_does_its_output() {
    let mut terminal = paused_at_prompt();
    // 133;B, from the shim's preexec, starts a command
    terminal.output(output(b"\x1b]133;B\x07"));
    assert!(!paused(&terminal));
    assert_eq!(terminal.summary().unwrap()["running"], true);

    // paused again while it runs: its next output ends it
    terminal.label_paused(true);
    terminal.output(output(b"building...\r\n"));
    assert!(!paused(&terminal));

    // back at a prompt (OSC 7): output leaves a pause be again
    terminal.output(output(b"done\r\n\x1b]7;file:///tmp\x07$ "));
    assert_eq!(terminal.summary().unwrap()["running"], false);
    terminal.label_paused(true);
    terminal.output(output(b"\r$ "));
    assert!(paused(&terminal));
}

// --- kind marks in the redraw

use microprotocol::shell::{mark_bytes, parse_mark, Kind, Origin, MARK_OSC};

const AGENT: Kind = Kind::Command {
    origin: Some(Origin::Agent),
};

/// a panel's recorder of the kind marks it is fed, each with the row it
/// lands on (scrollback and screen together)
#[derive(Default)]
struct Recorder(Vec<(usize, Kind)>);

impl vt100::Callbacks for Recorder {
    fn unhandled_osc(&mut self, screen: &mut vt100::Screen, params: &[&[u8]]) {
        if let [code, rest @ ..] = params {
            if *code == MARK_OSC.as_bytes() {
                if let Some(kind) = parse_mark(rest) {
                    let row = screen.scrollback_len() + usize::from(screen.cursor_position().0);
                    self.0.push((row, kind));
                }
            }
        }
    }
}

fn marked(kind: Kind, text: &str) -> Vec<u8> {
    let mut bytes = mark_bytes(kind);
    bytes.extend(text.as_bytes());
    bytes
}

/// each non-blank row of what a late watcher's panel shows after the
/// redraw, with the kind its mark gave it
fn panel_kinds(terminal: &mut Terminal) -> Vec<(String, Option<Kind>)> {
    let (rows, cols) = nonzero(terminal.size);
    let mut panel = vt100::Parser::new_with_callbacks(rows, cols, SCROLLBACK, Recorder::default());
    panel.process(&terminal.redraw());
    let marks = std::mem::take(&mut panel.callbacks_mut().0);
    all_rows(&mut panel)
        .into_iter()
        .enumerate()
        .filter(|(_, text)| !text.trim().is_empty())
        .map(|(i, text)| {
            let kind = marks.iter().rev().find(|(row, _)| *row == i).map(|m| m.1);
            (text, kind)
        })
        .collect()
}

/// `n` lines, odd ones on stderr and even ones on stdout
fn alternating(first: usize, last: usize) -> Vec<u8> {
    (first..=last)
        .flat_map(|n| {
            let kind = if n.is_multiple_of(2) {
                Kind::Stdout
            } else {
                Kind::Stderr
            };
            marked(kind, &format!("line {n}\r\n"))
        })
        .collect()
}

fn assert_alternating(rows: &[(String, Option<Kind>)]) {
    assert!(!rows.is_empty());
    for (text, kind) in rows {
        let n: usize = text.trim_start_matches("line ").parse().unwrap();
        let want = if n.is_multiple_of(2) {
            Kind::Stdout
        } else {
            Kind::Stderr
        };
        assert_eq!(*kind, Some(want), "{text}");
    }
}

#[test]
fn the_redraw_carries_each_rows_kind() {
    let mut bytes = marked(Kind::Prompt, "$ ");
    bytes.extend(marked(AGENT, "ls\r\n"));
    bytes.extend(marked(Kind::Stdout, "out\r\n"));
    bytes.extend(marked(Kind::Stderr, "err\r\n"));
    bytes.extend(marked(Kind::Prompt, "$ "));
    let mut terminal = showing(size(10, 20), &bytes);
    assert_eq!(
        panel_kinds(&mut terminal),
        vec![
            ("$ ls".to_string(), Some(AGENT)),
            ("out".to_string(), Some(Kind::Stdout)),
            ("err".to_string(), Some(Kind::Stderr)),
            ("$ ".to_string(), Some(Kind::Prompt)),
        ]
    );
}

#[test]
fn the_strongest_kind_written_to_a_row_holds_it() {
    let mut bytes = marked(Kind::Stderr, "a");
    bytes.extend(marked(Kind::Stdout, "b\r\n"));
    let mut terminal = showing(size(5, 20), &bytes);
    assert_eq!(
        panel_kinds(&mut terminal),
        vec![("ab".to_string(), Some(Kind::Stderr))]
    );
}

#[test]
fn a_redraw_without_marks_has_none() {
    let mut terminal = showing(size(5, 20), &numbered(10));
    assert!(panel_kinds(&mut terminal)
        .iter()
        .all(|(_, kind)| kind.is_none()));
    assert!(!terminal.redraw().windows(5).any(|w| w == b"\x1b]771"));
}

#[test]
fn the_kinds_stay_right_through_scrolling_past_the_screen() {
    let mut terminal = showing(size(5, 20), &alternating(1, 40));
    let rows = panel_kinds(&mut terminal);
    assert_eq!(rows.len(), 40);
    assert_alternating(&rows);
    // and it goes on after the watcher's late arrival
    terminal.output(output(&alternating(41, 45)));
    let rows = panel_kinds(&mut terminal);
    assert_eq!(rows.len(), 45);
    assert_alternating(&rows);
}

#[test]
fn the_kinds_stay_right_when_the_scrollback_is_full() {
    let mut terminal = showing(size(4, 20), &alternating(1, 800));
    assert_eq!(terminal.emulator.screen().scrollback_len(), SCROLLBACK);
    let rows = panel_kinds(&mut terminal);
    assert_eq!(rows.len(), SCROLLBACK + 3);
    assert_eq!(rows[0].0, "line 298");
    assert_alternating(&rows);
    // one chunk at a time too
    let mut terminal = Terminal::new(size(4, 20));
    for n in 1..=800 {
        terminal.output(output(&alternating(n, n)));
    }
    let rows = panel_kinds(&mut terminal);
    assert_eq!(rows.len(), SCROLLBACK + 3);
    assert_alternating(&rows);
}

#[test]
fn clearing_the_screen_clears_the_kinds() {
    let mut bytes = alternating(1, 3);
    bytes.extend(b"\x1b[2J\x1b[H");
    bytes.extend(marked(Kind::Stdout, "after"));
    let mut terminal = showing(size(10, 20), &bytes);
    assert_eq!(
        panel_kinds(&mut terminal),
        vec![("after".to_string(), Some(Kind::Stdout))]
    );
}

#[test]
fn the_kinds_stay_right_through_a_resize() {
    let mut terminal = showing(size(6, 20), &alternating(1, 20));
    for new in [size(3, 20), size(9, 20), size(6, 20)] {
        terminal.resize(new);
        assert_alternating(&panel_kinds(&mut terminal));
    }
    terminal.output(output(&alternating(21, 30)));
    assert_alternating(&panel_kinds(&mut terminal));
}

#[test]
fn a_full_screen_program_redraws_alone_with_no_marks() {
    let mut bytes = alternating(1, 10);
    bytes.extend(b"\x1b[?1049h\x1b[Hvim");
    let mut terminal = showing(size(5, 20), &bytes);
    assert_eq!(panel_kinds(&mut terminal), vec![("vim".to_string(), None)]);
    // back on the main screen the kinds are still there
    terminal.output(output(b"\x1b[?1049l"));
    assert_alternating(&panel_kinds(&mut terminal));
}

// --- the filter's marks in the redraw

use microprotocol::shell::{command_mark_bytes, parse_filtered, parse_sent, SENT_MARK};

/// the rows a panel gets a `filter=1` command mark or a sent mark on
#[derive(Default)]
struct Filtered {
    command: Vec<usize>,
    sent: Vec<usize>,
}

impl vt100::Callbacks for Filtered {
    fn unhandled_osc(&mut self, screen: &mut vt100::Screen, params: &[&[u8]]) {
        if let [code, rest @ ..] = params {
            if *code == MARK_OSC.as_bytes() {
                let row = screen.scrollback_len() + usize::from(screen.cursor_position().0);
                if parse_sent(rest) {
                    self.sent.push(row);
                } else if parse_filtered(rest) {
                    self.command.push(row);
                }
            }
        }
    }
}

fn filtered_panel(terminal: &mut Terminal) -> Filtered {
    let (rows, cols) = nonzero(terminal.size);
    let mut panel = vt100::Parser::new_with_callbacks(rows, cols, SCROLLBACK, Filtered::default());
    panel.process(&terminal.redraw());
    std::mem::take(panel.callbacks_mut())
}

/// a filtered command's output: its row, then lines, each sent or not
fn filtered_run(lines: &[(&str, bool)]) -> Vec<u8> {
    let mut bytes = command_mark_bytes(Some(Origin::Agent), true);
    bytes.extend(b"cargo test\r\n");
    bytes.extend(mark_bytes(Kind::Stdout));
    for (text, sent) in lines {
        bytes.extend(text.as_bytes());
        if *sent {
            bytes.extend(SENT_MARK);
        }
        bytes.extend(b"\r\n");
    }
    bytes
}

#[test]
fn the_redraw_carries_the_filter_and_sent_marks_on_their_rows() {
    let mut terminal = showing(
        size(10, 20),
        &filtered_run(&[("noise", false), ("test result: ok", true), ("more", false)]),
    );
    let panel = filtered_panel(&mut terminal);
    assert_eq!(panel.command, [0], "the command row");
    assert_eq!(panel.sent, [2], "only the matching line");
    // a plain command's redraw has neither
    let mut plain = marked(AGENT, "ls\r\n");
    plain.extend(marked(Kind::Stdout, "out\r\n"));
    let mut terminal = showing(size(10, 20), &plain);
    let panel = filtered_panel(&mut terminal);
    assert!((panel.command.is_empty()) && panel.sent.is_empty());
}

#[test]
fn the_filter_and_sent_marks_stay_right_through_scrolling_into_the_scrollback() {
    let lines: Vec<(String, bool)> = (0..30).map(|n| (format!("l{n}"), n % 7 == 0)).collect();
    let lines: Vec<(&str, bool)> = lines.iter().map(|(t, s)| (t.as_str(), *s)).collect();
    let mut terminal = showing(size(5, 20), &filtered_run(&lines));
    let panel = filtered_panel(&mut terminal);
    // the command row is row 0; line n is on row n + 1
    assert_eq!(panel.command, [0]);
    assert_eq!(panel.sent, [1, 8, 15, 22, 29]);
}
