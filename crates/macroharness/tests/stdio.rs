//! The binary end to end, over its stdin and stdout, with a fake MICA: a
//! shell script that speaks just enough of the JSONL protocol and logs what
//! it receives.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

const WAIT: Duration = Duration::from_secs(10);

/// where the harness under test finds the user's config: a fixture, so it
/// never reads the user's own, and never archives or sweeps (which would
/// run the installed MICA)
const USER_CONFIG: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/user-config");

/// where it finds the user's state, the scratch macrospace among it:
/// nowhere, so it never lists the user's own scratch microspaces
const NO_USER_STATE: &str = "/nonexistent/xdg-state";

/// the harness under test, with the fixture's user-level config and no
/// user-level state
fn harness() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_fx-macroharness"));
    command.env("XDG_CONFIG_HOME", USER_CONFIG);
    command.env("XDG_STATE_HOME", NO_USER_STATE);
    command
}

const FAKE_MICA: &str = r#"#!/bin/sh
log="$PWD/received.log"
echo "args $*" >> "$log"
printf '%s\n' '{"type":"hello","protocol":2,"version":"0.0.0-fake"}'
echo "warming up" >&2
printf '%s\n' '{"type":"prompt","percent":0,"time":"t","provider":"fake","conversation":"t","cache_expires_at":null}'
while IFS= read -r line; do
  echo "in $line" >> "$log"
  case "$line" in
    *'"type":"harness"'*) continue ;;
    *'"quit"'*) printf '%s\n' '{"type":"notice","text":"Bye","voice":"harness","blank_after":false}'; exit 3 ;;
  esac
  printf '%s\n' '{"type":"answer","text":"ok"}'
  printf '%s\n' '{"type":"prompt","percent":0,"time":"t","provider":"fake","conversation":"t","cache_expires_at":null}'
done
echo "eof" >> "$log"
"#;

/// a MICA that ignores its input closing: only a kill ends it
const STUBBORN_MICA: &str = r#"#!/bin/sh
echo $$ > "$PWD/pid"
printf '%s\n' '{"type":"hello","protocol":2,"version":"0.0.0-stubborn"}'
exec sleep 30 < /dev/null
"#;

/// a mover: logs its arguments and requests, answers `collect-deliver` with a
/// report, and says bye when its input closes
const FAKE_MOVER: &str = r#"#!/bin/sh
log="$PWD/mover.log"
echo "args $*" > "$log"
printf '%s\n' '{"type":"hello","version":"0.0.0-fake","protocol":1,"interval_seconds":1.0}'
while IFS= read -r line; do
  echo "in $line" >> "$log"
  printf '%s\n' '{"type":"microboxes","microboxes":[]}'
done
printf '%s\n' '{"type":"bye"}'
"#;

/// a mover with one message waiting in `ms`'s inbox: it reports it at once
const MAIL_MOVER: &str = r#"#!/bin/sh
printf '%s\n' '{"type":"hello","version":"0.0.0-fake","protocol":1,"interval_seconds":1.0}'
printf '{"type":"microboxes","microboxes":[{"path":"%s/ms","address":"ms","state":"ok","waiting":0,"held":0,"inbox":1,"inbox_messages":[{"id":"m1.md"}]}]}\n' "$3"
while IFS= read -r line; do :; done
printf '%s\n' '{"type":"bye"}'
"#;

/// an open-file-viewer or open-file-editor process (its kind from its
/// flag): logs its arguments, plays the frames in the file beside it (its
/// kind's fixture's), answers each frame up with a state echoing its tag,
/// and ends when its input closes
const FAKE_TOOLBOX: &str = r#"#!/bin/sh
kind=${1#--open-file-}
log="$PWD/$kind.log"
echo "args $*" >> "$log"
cat "$0.$kind.frames"
while IFS= read -r line; do
  echo "in $line" >> "$log"
  tag=$(printf '%s' "$line" | sed -n 's/.*"tag":"\([^"]*\)".*/\1/p')
  printf '{"type":"%s-state","state":"ok","tag":"%s"}\n' "$kind" "$tag"
done
echo "eof" >> "$log"
"#;

/// a kind's fixture's frames for every watcher: those down from the
/// process with no tag, that answer no resource request (`editor-role` is
/// the harness's own). The fixtures are copies of the ones at the pinned
/// fx-microprotocol tag (`docs/fixtures/`, v5.3.0), kept in `tests/fixtures/`
/// so the checkout's working tree, ahead of the pin, cannot break them; they
/// move with the pin
fn fixture_frames(kind: &str) -> Vec<Value> {
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/fixtures/{kind}.jsonl"));
    std::fs::read_to_string(&fixture)
        .unwrap_or_else(|err| panic!("{}: {err}", fixture.display()))
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|line| line["dir"] == "down")
        .map(|line| line["wire"].clone())
        .filter(|frame| {
            let kind = frame["type"].as_str().unwrap();
            frame.get("tag").is_none()
                && !kind.starts_with("viewer-resource")
                && kind != "editor-role"
        })
        .collect()
}

struct Harness {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<Value>,
    root: tempfile::TempDir,
}

impl Harness {
    fn new(mica: &str) -> Self {
        Self::with(mica, FAKE_MOVER)
    }

    /// with a mover of its own
    fn with(mica: &str, mover_script: &str) -> Self {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("ms/.microspace")).unwrap();
        // mail nudges at once, not after the 90 seconds a macrospace waits
        std::fs::create_dir_all(root.path().join(".macrospace")).unwrap();
        std::fs::write(
            root.path().join(".macrospace/config.toml"),
            "format = \"fx-macrospace-config\"\nversion = 2\n[macroharness]\nmail-wait = 0\n",
        )
        .unwrap();
        let fake = root.path().join("fake-mica");
        std::fs::write(&fake, mica).unwrap();
        std::fs::set_permissions(&fake, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        let mover = root.path().join("fake-mover");
        std::fs::write(&mover, mover_script).unwrap();
        std::fs::set_permissions(&mover, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();

        let toolbox = root.path().join("fake-toolbox");
        std::fs::write(&toolbox, FAKE_TOOLBOX).unwrap();
        std::fs::set_permissions(
            &toolbox,
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )
        .unwrap();
        for kind in ["viewer", "editor"] {
            let frames: String = fixture_frames(kind)
                .iter()
                .map(|frame| format!("{frame}\n"))
                .collect();
            let file = root.path().join(format!("fake-toolbox.{kind}.frames"));
            std::fs::write(file, frames).unwrap();
        }

        let mut child = harness()
            .args([
                "--root",
                &root.path().display().to_string(),
                // never the user's own APNs key
                "--apns-config",
                &root.path().join("no-apns.toml").display().to_string(),
                "--toolbox",
                &toolbox.display().to_string(),
                "--mica",
                &fake.display().to_string(),
                "--macromail",
                &mover.display().to_string(),
                "--shell",
                "/bin/sh",
                "--stop-timeout",
                "0.2",
                // the shells: the hub's tests
                "--no-shells",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().unwrap();
        let (tx, lines) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let line = line.unwrap();
                let value = serde_json::from_str(&line)
                    .unwrap_or_else(|err| panic!("stdout is protocol only: {line:?}: {err}"));
                if tx.send(value).is_err() {
                    break;
                }
            }
        });
        let harness = Self {
            child,
            stdin,
            lines,
            root,
        };
        let hello = harness.next();
        assert_eq!(hello["type"], "hello");
        assert_eq!(hello["protocol"], 1);
        assert_eq!(
            hello["kinds"],
            json!(["agent", "audit", "mover", "resume", "terminal", "viewer", "editor"])
        );
        harness
    }

    fn send(&mut self, request: Value) {
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(stdin, "{request}").unwrap();
        stdin.flush().unwrap();
    }

    /// the next line but the `session-updated`s, `pacing`,
    /// `claude-accounts`, `nav-root`, `nav-microspace` and the listings
    /// pushed before them, which come as the sessions, the pacing, the
    /// accounts' figures and the sidebar's tree change (`line` reads them)
    fn next(&self) -> Value {
        loop {
            let line = self.line();
            if !matches!(
                line["type"].as_str(),
                Some(
                    "session-updated"
                        | "pacing"
                        | "red-alert"
                        | "claude-accounts"
                        | "nav-root"
                        | "nav-microspace"
                )
            ) && !pushed_listing(&line)
            {
                return line;
            }
        }
    }

    /// the next line, whatever it is
    fn line(&self) -> Value {
        self.lines
            .recv_timeout(WAIT)
            .expect("a line within the wait")
    }

    /// the next line of a `type`, skipping others
    fn next_of(&self, kind: &str) -> Value {
        loop {
            let line = self.line();
            if line["type"] == kind {
                return line;
            }
        }
    }

    /// starts a session at `ms`: its id and its MICA's pid
    fn start(&mut self) -> (String, u64) {
        self.send(json!({"type":"start","req":"r1","kind":"agent","location":"ms"}));
        let started = self.next();
        assert_eq!(started["type"], "started", "{started}");
        assert_eq!(started["req"], "r1");
        assert_eq!(self.next()["type"], "session-started");
        (
            started["session"].as_str().unwrap().to_owned(),
            started["pid"].as_u64().expect("a pid on started"),
        )
    }

    /// close stdin; the harness must be gone soon after
    fn hang_up(&mut self, within: Duration) -> std::process::ExitStatus {
        drop(self.stdin.take());
        let until = Instant::now() + within;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            assert!(Instant::now() < until, "the harness outlived its stdin");
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.root.path().join("ms").join(name)
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        // hang up rather than kill: a sandbox may deny the signal, and a
        // failed test must not then wait on the harness for ever
        drop(self.stdin.take());
        let until = Instant::now() + WAIT;
        while Instant::now() < until {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let _ = self.child.kill();
    }
}

/// a `conversations` listing no one asked for: the hub pushes one before
/// the tree that follows from a change (none of these tests asks for one)
fn pushed_listing(line: &Value) -> bool {
    line["type"] == "conversations" && line.get("req").is_none()
}

fn wait_for_file(path: &Path, contains: &str) -> String {
    let until = Instant::now() + WAIT;
    loop {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        if text.contains(contains) {
            return text;
        }
        assert!(
            Instant::now() < until,
            "{} never had {contains:?}: {text:?}",
            path.display()
        );
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn an_agent_session_relays_both_ways_and_ends_when_stdin_closes() {
    let mut harness = Harness::new(FAKE_MICA);
    let (session, _) = harness.start();

    // MICA's stdout lines keep their order; its stderr may come anywhere among them
    let (events, diagnostics): (Vec<Value>, Vec<Value>) = (0..3)
        .map(|_| harness.next())
        .partition(|line| line["type"] == "event");
    assert_eq!(
        events[0],
        json!({"type":"event","session":session,"payload":{"type":"hello","protocol":2,"version":"0.0.0-fake"}})
    );
    assert_eq!(events[1]["payload"]["type"], "prompt");
    assert_eq!(
        diagnostics,
        [json!({"type":"diagnostic","session":session,"text":"warming up"})]
    );

    harness.send(
        json!({"type":"input","session":session,"payload":{"type":"line","text":"hello there"}}),
    );
    assert_eq!(
        harness.next(),
        json!({"type":"gate-resolved","session":session,"gate":"prompt"})
    );
    assert_eq!(
        harness.next()["payload"],
        json!({"type":"answer","text":"ok"})
    );

    let log = wait_for_file(&harness.file("received.log"), "hello there");
    let line = format!(
        "{{\"type\":\"harness\",\"features\":[\"viewer\",\"editor\",\"conversation-deleted\",\"viewer-window\",\"restart-requested\",\"switch-requested\",\"place\",\"start-agent\",\"emergency\",\"agent-command\",\"agent-stop\",\"red-alert\",\"line-microspaces\",\"line-make-microspace\",\"line-pause\",\"line-unpause\",\"line-nominate\",\"line-relink\",\"line-repair\",\"line-mover-deliver\",\"line-mover-restart\",\"line-resume-go\",\"line-restart-agent\",\"line-archive-conversation\",\"reminders\",\"reminder-calls\",\"pacing\"],\"version\":\"{}\"}}",
        env!("CARGO_PKG_VERSION")
    );
    // the same line is handed over first, as a restart hands it on: the text
    // of `{"harness": LINE}`, as the handoff's `harness`
    let carried = format!("{{\"harness\":{line}}}").replace('"', "\\\"");
    assert!(
        log.starts_with(&format!(
            "args --restart-from={{\"harness\":\"{carried}\"}} -\nin {line}\n"
        )),
        "MICA's first line says a harness is there: {log}"
    );
    assert!(
        log.contains(r#"in {"type":"line","text":"hello there"}"#),
        "{log}"
    );

    let status = harness.hang_up(WAIT);
    assert!(status.success(), "{status}");
    wait_for_file(&harness.file("received.log"), "eof");
}

#[test]
fn mica_quitting_ends_the_session_with_its_code() {
    let mut harness = Harness::new(FAKE_MICA);
    let (session, _) = harness.start();
    harness.next_of("event"); // hello
    harness.next_of("event"); // prompt
    harness.send(json!({"type":"input","session":session,"payload":{"type":"quit"}}));
    let ended = harness.next_of("session-ended");
    assert_eq!(
        ended,
        json!({"type":"session-ended","session":session,"reason":"exited","code":3})
    );

    harness.send(json!({"type":"list","req":"l"}));
    assert_eq!(
        harness.next(),
        json!({"type":"sessions","req":"l","sessions":[]})
    );
    assert!(harness.hang_up(WAIT).success());
}

#[test]
fn a_stopped_session_is_ended_only_once_mica_has_exited() {
    let mut harness = Harness::new(FAKE_MICA);
    let (session, _) = harness.start();
    harness.next_of("event"); // hello
    harness.send(json!({"type":"stop","req":"s","session":session}));
    harness.next_of("stopped");
    assert_eq!(
        harness.next_of("session-ending"),
        json!({"type":"session-ending","session":session,"reason":"stopped"})
    );
    assert_eq!(
        harness.next_of("session-ended"),
        json!({"type":"session-ended","session":session,"reason":"stopped","code":0})
    );
    // it read its input's end and finished before the harness said so
    let log = std::fs::read_to_string(harness.file("received.log")).unwrap();
    assert!(log.ends_with("eof\n"), "{log}");
    assert!(harness.hang_up(WAIT).success());
}

#[test]
fn the_mover_runs_over_the_root_and_is_ended_once_it_has_exited() {
    let mut harness = Harness::new(FAKE_MICA);
    harness.send(json!({"type":"start","req":"m","kind":"mover","location":"."}));
    let started = harness.next_of("started");
    assert_eq!(started["kind"], "mover");
    assert!(started["pid"].is_u64());
    let session = started["session"].as_str().unwrap().to_owned();
    assert_eq!(harness.next_of("event")["payload"]["type"], "hello");

    harness.send(json!({"type":"input","session":session,"payload":{"type":"collect-deliver"}}));
    assert_eq!(
        harness.next_of("event")["payload"],
        json!({"type":"microboxes","microboxes":[]})
    );

    harness.send(json!({"type":"stop","session":session}));
    harness.next_of("session-ending");
    assert_eq!(
        harness.next_of("session-ended"),
        json!({"type":"session-ended","session":session,"reason":"stopped","code":0})
    );
    let root = harness.root.path().canonicalize().unwrap();
    let root = root.display();
    let log = std::fs::read_to_string(harness.root.path().join("mover.log")).unwrap();
    assert_eq!(
        log,
        format!("args run -r {root} --log-level info\nin {{\"type\":\"collect-deliver\"}}\n")
    );
    assert!(harness.hang_up(WAIT).success());
}

#[test]
fn outside_a_terminal_runs_a_shell_on_a_pty_until_it_exits() {
    use base64::Engine;
    let b64 = base64::engine::general_purpose::STANDARD;
    let mut harness = Harness::new(FAKE_MICA);
    harness.send(json!({"type":"start","req":"t","kind":"terminal","location":"ms","payload":{"rows":10,"cols":40}}));
    let started = harness.next();
    assert_eq!(started["type"], "started", "{started}");
    let session = started["session"].as_str().unwrap().to_owned();
    assert_eq!(harness.next()["type"], "session-started");
    assert_eq!(
        harness.next(),
        json!({"type":"event","session":session,"payload":{"type":"size","rows":10,"cols":40,"control":true}})
    );

    let keys = b64.encode("stty size; exit 7\n");
    harness.send(json!({"type":"input","session":session,"payload":{"type":"input","data":keys}}));
    let mut seen = Vec::new();
    let ended = loop {
        let line = harness.next();
        match line["type"].as_str() {
            Some("event") => {
                assert_eq!(line["payload"]["type"], "output");
                seen.extend(
                    b64.decode(line["payload"]["data"].as_str().unwrap())
                        .unwrap(),
                );
            }
            Some("session-ended") => break line,
            _ => panic!("unexpected {line}"),
        }
    };
    let text = String::from_utf8_lossy(&seen);
    assert!(text.contains("10 40\r\n"), "{text:?}");
    assert_eq!(
        ended,
        json!({"type":"session-ended","session":session,"reason":"exited","code":7})
    );
    assert!(harness.hang_up(WAIT).success());
}

#[test]
fn a_viewer_plays_the_open_file_viewer_process_to_its_watcher_until_it_is_stopped() {
    let mut harness = Harness::new(FAKE_MICA);
    std::fs::create_dir_all(harness.file("docs")).unwrap();
    std::fs::write(harness.file("docs/technical-design.md"), "# Design\n").unwrap();
    harness.send(json!({"type":"start","req":"v","kind":"viewer","location":"ms","payload":{"path":"docs/technical-design.md"}}));
    let started = harness.next();
    assert_eq!(started["type"], "started", "{started}");
    assert_eq!(started["location"], "ms/docs");
    let session = started["session"].as_str().unwrap().to_owned();
    // a view runs no agent, so its summary has no agent fields (084222)
    assert_eq!(
        harness.next(),
        json!({"type":"session-started","session":session,"kind":"viewer","location":"ms/docs",
            "summary":{"path":"docs/technical-design.md","microspace":"ms"}})
    );

    // the process's frames, as they are
    let frames = fixture_frames("viewer");
    assert!(frames.len() > 2, "the fixture has frames to play");
    for frame in frames {
        assert_eq!(
            harness.next(),
            json!({"type":"event","session":session,"payload":frame})
        );
    }
    // a frame up, and its answer back under the watcher's own tag
    harness.send(
        json!({"type":"input","session":session,"payload":{"type":"viewer-refresh","tag":"c2"}}),
    );
    assert_eq!(
        harness.next(),
        json!({"type":"event","session":session,"payload":{"type":"viewer-state","state":"ok","tag":"c2"}})
    );
    let log = wait_for_file(&harness.file("viewer.log"), "viewer-refresh");
    let root = harness.root.path().canonicalize().unwrap();
    assert!(
        log.starts_with(&format!(
            "args --open-file-viewer docs/technical-design.md --microspace {}/ms\n",
            root.display()
        )),
        "{log}"
    );

    // a stop closes its input, and it ends
    harness.send(json!({"type":"stop","session":session}));
    assert_eq!(
        harness.next_of("session-ended"),
        json!({"type":"session-ended","session":session,"reason":"stopped","code":0})
    );
    wait_for_file(&harness.file("viewer.log"), "eof");
    assert!(harness.hang_up(WAIT).success());
}

#[test]
fn an_editor_plays_the_open_file_editor_process_and_saves_before_it_stops() {
    let mut harness = Harness::new(FAKE_MICA);
    std::fs::create_dir_all(harness.file("docs")).unwrap();
    std::fs::write(harness.file("docs/notes.md"), "# Notes\n").unwrap();
    harness.send(json!({"type":"start","req":"e","kind":"editor","location":"ms","payload":{"path":"docs/notes.md"}}));
    let started = harness.next();
    assert_eq!(started["type"], "started", "{started}");
    assert_eq!(started["location"], "ms/docs");
    let session = started["session"].as_str().unwrap().to_owned();
    // a view runs no agent, so its summary has no agent fields (084222)
    assert_eq!(
        harness.next(),
        json!({"type":"session-started","session":session,"kind":"editor","location":"ms/docs",
            "summary":{"path":"docs/notes.md","microspace":"ms"}})
    );
    // the starter writes
    assert_eq!(
        harness.next(),
        json!({"type":"event","session":session,"payload":{"type":"editor-role","role":"writer"}})
    );

    // the process's frames, as they are
    let frames = fixture_frames("editor");
    assert!(frames.len() > 2, "the fixture has frames to play");
    for frame in frames {
        assert_eq!(
            harness.next(),
            json!({"type":"event","session":session,"payload":frame})
        );
    }
    // the writer's save, and its answer back under its own tag
    harness.send(
        json!({"type":"input","session":session,"payload":{"type":"editor-save","tag":"s1"}}),
    );
    assert_eq!(
        harness.next(),
        json!({"type":"event","session":session,"payload":{"type":"editor-state","state":"ok","tag":"s1"}})
    );
    let log = wait_for_file(&harness.file("editor.log"), "editor-save");
    let root = harness.root.path().canonicalize().unwrap();
    assert!(
        log.starts_with(&format!(
            "args --open-file-editor docs/notes.md --microspace {}/ms\nin {{\"type\":\"editor-save\",\"tag\":\"save-1\"}}\n",
            root.display()
        )),
        "{log}"
    );

    // a stop saves, then closes its input, and it ends
    harness.send(json!({"type":"stop","session":session}));
    assert_eq!(
        harness.next_of("session-ended"),
        json!({"type":"session-ended","session":session,"reason":"stopped","code":0})
    );
    let log = wait_for_file(&harness.file("editor.log"), "eof");
    assert!(
        log.ends_with("in {\"type\":\"editor-save\",\"if_present\":true}\neof\n"),
        "{log}"
    );
    assert!(harness.hang_up(WAIT).success());
}

#[test]
fn stdin_closing_ends_even_a_mica_that_ignores_it() {
    let mut harness = Harness::new(STUBBORN_MICA);
    let (_, started_pid) = harness.start();
    harness.next_of("event");
    let pid_text = wait_for_file(&harness.file("pid"), "\n");
    let pid: libc::pid_t = pid_text.trim().parse().unwrap();
    assert_eq!(started_pid, pid as u64, "started names MICA's own pid");

    let status = harness.hang_up(Duration::from_secs(3));
    assert!(status.success(), "{status}");
    // SAFETY: signal 0 only checks that the process exists
    assert_ne!(
        unsafe { libc::kill(pid, 0) },
        0,
        "the stubborn MICA was killed"
    );
}

#[test]
fn usage_errors_exit_2_with_nothing_on_stdout() {
    for args in [
        &["--frobnicate"][..],
        &["--root"],
        &["--watcher-grace", "soon"],
        &["--root", "/no/such/dir"],
        &["--anonymous", "--root", "/"],
        &["--folder", "/"],
        &["--anonymous", "--folder", "/no/such/dir"],
        // it holds the home directory
        &["--anonymous", "--folder", "/"],
        // gone: pushes go only to APNs's own hosts (a stand-in endpoint is
        // the push crate's own tests' alone)
        &["--apns-endpoint", "http://example.com"],
        &["--apns-endpoint", "unix:/tmp/x"],
        &["--log-level"],
        &["--log-level", "loud"],
    ] {
        let out = harness().args(args).stdin(Stdio::null()).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(out.stdout.is_empty(), "{args:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("usage: fx-macroharness"),
            "{args:?}"
        );
    }
}

#[test]
fn version_and_help_print_and_exit_0() {
    let out = harness().arg("--version").output().unwrap();
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        format!("fx-macroharness {}\n", env!("CARGO_PKG_VERSION"))
    );
    let out = harness().arg("--help").output().unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("usage: fx-macroharness"));
}

#[test]
fn the_root_defaults_to_the_current_directory() {
    let root = tempfile::tempdir().unwrap();
    let mut child = harness()
        .current_dir(root.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdin.take());
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let hello: Value =
        serde_json::from_slice(out.stdout.split(|&b| b == b'\n').next().unwrap()).unwrap();
    assert_eq!(
        hello["root"],
        root.path().canonicalize().unwrap().display().to_string()
    );
}

#[test]
fn an_anonymous_harness_serves_its_folders_and_has_no_root() {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(real.join("ms/.microspace")).unwrap();
    std::fs::create_dir_all(real.join("plain")).unwrap();
    let mut child = harness()
        .current_dir(&real)
        // relative, from the current directory; the same folder twice
        .args(["--anonymous", "--folder", "ms", "--folder", "./ms"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let plain = real.join("plain").display().to_string();
    let mut stdin = child.stdin.take().unwrap();
    for request in [
        json!({"type":"add-folder","req":"a","path":plain}),
        json!({"type":"microspaces","req":"m"}),
    ] {
        writeln!(stdin, "{request}").unwrap();
    }
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    // past the `pacing`, `claude-accounts` and nav lines (the listings
    // pushed before them too), which come as the pacing, the accounts'
    // figures and the sidebar's tree change
    let mut next = || -> Value {
        loop {
            let line: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
            if !matches!(
                line["type"].as_str(),
                Some("pacing" | "red-alert" | "claude-accounts" | "nav-root" | "nav-microspace")
            ) && !pushed_listing(&line)
            {
                return line;
            }
        }
    };
    let hello = next();
    assert_eq!(hello["anonymous"], true);
    assert!(hello.get("root").is_none());
    assert_eq!(
        next(),
        json!({"type":"folder-added","req":"a","location":plain})
    );
    let ms = real.join("ms").display().to_string();
    let items = json!([
        {"location":ms,"name":"ms"},
        {"location":plain,"name":"plain","plain":true},
    ]);
    assert_eq!(next(), json!({"type":"microspaces-changed","items":items}));
    assert_eq!(
        next(),
        json!({"type":"microspaces","req":"m","items":items})
    );
    drop(stdin);
    assert!(child.wait().unwrap().success());
}

/// one HTTP request on a connection of its own: the status and the body
fn http(port: u16, method: &str, target: &str, token: &str, body: &str) -> (u16, String) {
    use std::io::Read;
    let mut conn = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    conn.set_read_timeout(Some(WAIT)).unwrap();
    write!(
        conn,
        "{method} {target} HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\
         Authorization: Bearer {token}\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut response = String::new();
    conn.read_to_string(&mut response).unwrap();
    let status = response[9..12].parse().unwrap();
    let (_, body) = response.split_once("\r\n\r\n").unwrap();
    (status, body.to_owned())
}

#[test]
fn outside_share_serves_the_protocol_over_http_until_stdin_closes() {
    let mut harness = Harness::new(FAKE_MICA);
    harness.send(json!({"type":"share","req":"s","token":"t0k"}));
    let shared = harness.next();
    assert_eq!(shared["type"], "shared", "{shared}");
    assert_eq!(shared["req"], "s");
    let port = u16::try_from(shared["port"].as_u64().unwrap()).unwrap();

    assert_eq!(http(port, "GET", "/v1/stream", "wrong", "").0, 401);
    // a stream, read only as far as its first line, gives the client's id
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(
        stream,
        "GET /v1/stream HTTP/1.1\r\nHost: test\r\nAuthorization: Bearer t0k\r\n\r\n"
    )
    .unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut line = String::new();
    while line != "\r\n" {
        line.clear();
        reader.read_line(&mut line).unwrap();
    }
    line.clear();
    reader.read_line(&mut line).unwrap(); // the chunk's size
    line.clear();
    reader.read_line(&mut line).unwrap();
    let first: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(first["type"], "client");
    let client = first["client"].as_u64().unwrap();
    let target = format!("/v1/request?client={client}");
    let (status, body) = http(port, "POST", &target, "t0k", r#"{"type":"ping","req":"p"}"#);
    assert_eq!(
        (status, body.as_str()),
        (200, r#"{"type":"pong","req":"p"}"#)
    );

    // stdin closing ends the listener with the harness
    harness.hang_up(WAIT);
    assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_err());
}

#[test]
fn summaries_and_microspaces_come_over_stdio() {
    let mut harness = Harness::new(FAKE_MICA);
    let (session, _) = harness.start();
    // MICA's prompt opens a gate: the summary says so
    // (the first update may be MICA's hello alone: just its `output_at`)
    let mut updated = harness.next_of("session-updated");
    while updated["summary"].get("state").is_none() {
        updated = harness.next_of("session-updated");
    }
    assert_eq!(updated["session"], json!(session));
    // MICA's last output, to the minute (`2026-11-20T13:05:00+11:00`)
    let at = updated["summary"]["output_at"].as_str().expect("output_at");
    assert!(at.len() == 25 && &at[16..19] == ":00", "{at}");
    updated["summary"]
        .as_object_mut()
        .unwrap()
        .remove("output_at");
    let idle = json!({"state":"idle","gate":"prompt","status":"idle"});
    assert_eq!(updated["summary"], idle);
    harness.send(json!({"type":"list","req":"l"}));
    let mut listed = harness.next_of("sessions")["sessions"][0]["summary"].clone();
    listed.as_object_mut().unwrap().remove("output_at");
    assert_eq!(listed, idle);

    harness.send(json!({"type":"microspaces","req":"m"}));
    assert_eq!(
        harness.next_of("microspaces"),
        json!({"type":"microspaces","req":"m","items":[{"location":"ms","name":"ms"}]})
    );
}

#[test]
fn mail_waiting_starts_an_agent_and_prompts_it() {
    let mut harness = Harness::with(FAKE_MICA, MAIL_MOVER);
    // the reported message is on disk, or the hub finds it archived (053319)
    let inbox = harness.root.path().join("ms/.microspace/mail/inbox");
    std::fs::create_dir_all(&inbox).unwrap();
    std::fs::write(inbox.join("m1.md"), "---\nsubject: x\n---\n").unwrap();
    harness.send(json!({"type":"start","req":"m","kind":"mover","location":"."}));
    assert_eq!(harness.next_of("session-started")["kind"], "mover");
    // its report starts an agent for `ms`, which has no conversation yet
    let started = harness.next_of("session-started");
    assert_eq!(started["kind"], "agent");
    assert_eq!(started["location"], "ms");
    let log = wait_for_file(&harness.file("received.log"), "check your macromail");
    // a new conversation: no conversation named after the handoff
    let first = log.lines().next().unwrap_or_default();
    assert!(
        first.starts_with("args --restart-from=") && first.ends_with("} -"),
        "a new conversation: {log:?}"
    );
    // the nudge names what waits: `check your macromail: 1 waiting (...) [...]`
    assert!(
        log.contains(r#"in {"type":"line","text":"check your macromail: "#)
            && log.contains(r#""origin":"mail"}"#),
        "{log:?}"
    );
}

#[test]
fn a_config_file_not_at_version_2_stops_it_naming_the_file_until_fixed() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join(".macrospace");
    std::fs::create_dir_all(&dir).unwrap();
    let config = dir.join("config.toml");
    let v1 = "# the macrospace\nformat  = \"fx-macrospace\"\nversion = 1\nexclude = [\".*\"]\n";
    std::fs::write(&config, v1).unwrap();
    let out = harness()
        .args(["--root", &root.path().display().to_string()])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty(), "no hello: it never started");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("config.toml") && err.contains("isn't a macrospace config"),
        "{err}"
    );
    assert!(!err.contains("usage:"), "{err}");

    // with the right header it starts
    std::fs::write(
        &config,
        "format  = \"fx-macrospace-config\"\nversion = 2\nexclude = [\".*\"]\n",
    )
    .unwrap();
    let mut child = harness()
        .args(["--root", &root.path().display().to_string()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdin.take());
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("\"hello\""));

    // and a wrong key in the user's config stops it too
    let user = tempfile::tempdir().unwrap();
    let fx = user.path().join("fx-agents");
    std::fs::create_dir_all(&fx).unwrap();
    std::fs::write(
        fx.join("macrospace.toml"),
        "format = \"fx-macrospace-config\"\nversion = 2\n[macroharness]\ngrace = 1\n",
    )
    .unwrap();
    let out = harness()
        .env("XDG_CONFIG_HOME", user.path())
        .args(["--root", &root.path().display().to_string()])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("macrospace.toml") && err.contains("no key `grace`"),
        "{err}"
    );
}

#[test]
fn the_resume_environment_variable_is_refused_when_bad_and_starts_when_good() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join(".macrospace")).unwrap();
    let out = harness()
        .env("FX_MACROHARNESS_RESUME", "sometimes")
        .args(["--root", &root.path().display().to_string()])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty(), "no hello: it never started");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("FX_MACROHARNESS_RESUME") && err.contains("auto, ask, off"),
        "{err}"
    );
    for mode in ["ask", "auto", "off"] {
        let mut child = harness()
            .env("FX_MACROHARNESS_RESUME", mode)
            .args(["--root", &root.path().display().to_string()])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        drop(child.stdin.take());
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{mode}");
        assert!(String::from_utf8_lossy(&out.stdout).contains("\"hello\""));
    }
    // never written anywhere
    assert!(!root.path().join(".macrospace/config.local.toml").exists());
}

/// start the harness on `root` with stdin closed: its exit code, stdout
/// and stderr
fn run_once(root: &std::path::Path, args: &[&str], env: Option<&str>) -> (Option<i32>, String, String) {
    let mut command = harness();
    command.env_remove("FX_MACROHARNESS_RESUME");
    if let Some(value) = env {
        command.env("FX_MACROHARNESS_RESUME", value);
    }
    let mut child = command
        .args(["--root", &root.display().to_string()])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdin.take());
    let out = child.wait_with_output().unwrap();
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    (out.status.code(), text(&out.stdout), text(&out.stderr))
}

#[test]
fn the_resume_option_is_refused_when_bad_and_wins_over_the_variable() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join(".macrospace")).unwrap();
    let (code, out, err) = run_once(root.path(), &["--resume", "sometimes"], None);
    assert_eq!(code, Some(2));
    assert!(out.is_empty(), "no hello: it never started");
    assert!(err.contains("--resume") && err.contains("auto, ask, off"), "{err}");

    // the option wins: a bad variable beside it is never read
    for mode in ["ask", "auto", "off"] {
        let (code, out, err) = run_once(root.path(), &["--resume", mode], Some("sometimes"));
        assert_eq!(code, Some(0), "{mode}: {err}");
        assert!(out.contains("\"hello\""), "{mode}");
        assert!(!err.contains("deprecated"), "{mode}: {err}");
    }
    // the variable alone still works, with one deprecation line
    let (code, _, err) = run_once(root.path(), &[], Some("ask"));
    assert_eq!(code, Some(0), "{err}");
    assert_eq!(err.matches("FX_MACROHARNESS_RESUME is deprecated").count(), 1, "{err}");
    assert!(!root.path().join(".macrospace/config.local.toml").exists());
}

/// a macrospace with one microspace, `ms`, holding one conversation
fn macrospace_with_a_conversation() -> (tempfile::TempDir, PathBuf) {
    let root = tempfile::tempdir().unwrap();
    let convo = root
        .path()
        .join("ms/.microspace/convos/2026-11-16-100000+1100-old");
    std::fs::create_dir_all(convo.join("segments")).unwrap();
    std::fs::write(
        convo.join("segments/2026-11-16T000000Z.jsonl"),
        concat!(
            r#"{"format":"mica-conversation-segment","version":1,"#,
            r#""opened":"2026-11-16T11:00:00+11:00","previous":null}"#,
            "\n"
        ),
    )
    .unwrap();
    std::fs::create_dir_all(root.path().join(".macrospace")).unwrap();
    (root, convo)
}

#[test]
fn check_data_on_current_data_prints_nothing_and_exits_0() {
    let (root, _convo) = macrospace_with_a_conversation();
    std::fs::write(
        root.path().join(".macrospace/harness.local.json"),
        r#"{"viewers":["ms/a.md"]}"#,
    )
    .unwrap();
    std::fs::write(
        root.path().join(".macrospace/config.toml"),
        "format  = \"fx-macrospace-config\"\nversion = 2\n[macroharness]\nstop-timeout = 1\n",
    )
    .unwrap();
    let out = harness()
        .args(["--check-data", "--root", &root.path().display().to_string()])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
    assert!(out.stderr.is_empty(), "{out:?}");
}

#[test]
fn check_data_lists_each_old_format_file_and_exits_1() {
    let (root, convo) = macrospace_with_a_conversation();
    let dot = root.path().join(".macrospace");
    std::fs::write(convo.join("meta.json"), r#"{"old": true}"#).unwrap();
    std::fs::write(dot.join("harness.local.json"), r#"{"open":["ms/a.md"]}"#).unwrap();
    std::fs::write(
        dot.join("config.toml"),
        "format = \"fx-macrospace\"\nversion = 1\n",
    )
    .unwrap();
    let out = harness()
        .args(["--check-data", "--root", &root.path().display().to_string()])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let found: Vec<Value> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let paths: Vec<&str> = found.iter().map(|f| f["path"].as_str().unwrap()).collect();
    assert_eq!(found.len(), 3, "{found:?}");
    for name in ["config.toml", "harness.local.json", "meta.json"] {
        assert!(paths.iter().any(|p| p.ends_with(name)), "{name}: {paths:?}");
    }
    assert!(found
        .iter()
        .all(|f| !f["reason"].as_str().unwrap().is_empty()));
}

#[test]
fn the_harness_refuses_to_start_on_old_format_data_and_starts_once_it_is_gone() {
    let (root, convo) = macrospace_with_a_conversation();
    std::fs::write(convo.join("meta.json"), r#"{"old": true}"#).unwrap();
    let out = harness()
        .args(["--root", &root.path().display().to_string()])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(out.stdout.is_empty(), "no hello: it never started");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("meta.json"), "{err}");
    assert!(err.contains("fx-agents-install"), "{err}");
    assert!(err.contains("safe mode"), "{err}");
    assert!(!err.contains("usage:"), "{err}");

    // what the installer does: archive it
    std::fs::remove_file(convo.join("meta.json")).unwrap();
    let mut child = harness()
        .args(["--root", &root.path().display().to_string()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdin.take());
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("\"hello\""));
}
