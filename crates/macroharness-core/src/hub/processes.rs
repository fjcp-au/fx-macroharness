//! The declared processes (docs/protocol.md, "Declared processes"): read
//! from every microspace of the macrospace as the harness starts, the
//! refused ones logged and audited, the rest run by a
//! `macroharness_sessions::declared::Supervisor` until the harness ends; its
//! rows go to every client as `processes`, and to each client that connects
//! (`hello` lists the `processes` feature).
//!
//! - **Not in an anonymous harness:** it has no macrospace
//! - **Its audit records** are written from the supervisor's thread, straight
//!   to the audit log, so the stops at the end are written before the flush

use std::path::Path;

use serde_json::json;

use macroharness_sessions::audit::AuditLog;
use macroharness_process::Launch;
use macroharness_sessions::declared::{self, Config, Record, Report, Sandbox, Spec, Supervisor};
use macroharness_spaces::microspaces;
use macroharness_spaces::processes;
use macroharness_wire::kind::ClientId;
use macroharness_wire::processes::ProcessRow;
use macroharness_wire::wire::Outbound;
use microprotocol_util::audit::{Who, KIND_HARNESS};

use super::{auditing, Handled, Hub, HubMsg};

/// the supervisor, and its rows as last told
#[derive(Default)]
pub(super) struct Processes {
    supervisor: Option<Supervisor>,
    rows: Vec<ProcessRow>,
}

impl Hub {
    /// read every microspace's declaration, log and audit what is refused,
    /// and run the rest
    pub(super) fn processes_start(&mut self) {
        if self.settings.anonymous || !self.settings.processes {
            return;
        }
        let mut specs = Vec::new();
        for info in microspaces::find(&self.settings.root, &self.settings.user_config) {
            let dir = self.settings.root.join(&info.location);
            let packages = processes::package_folders(&self.settings.user_config, Some(&self.settings.root), &dir)
                .unwrap_or_else(|error| {
                    tracing::warn!("{}: level packages not read: {error}", dir.display());
                    Vec::new()
                });
            let read = processes::read_with_packages(&dir, &packages);
            for (file, error) in &read.unreadable {
                tracing::warn!(
                    "{}: not read: {error}",
                    file.display()
                );
            }
            for note in &read.old_names {
                tracing::warn!("{}: {note}", dir.display());
            }
            for refused in &read.refused {
                self.process_refused(&dir, refused);
            }
            for declared in read.declared {
                let sandbox = declared
                    .sandboxed
                    .then(|| self.sandbox_of(&info.location, &dir, &declared.name));
                specs.push(Spec {
                    microspace: info.location.clone(),
                    dir: dir.clone(),
                    name: declared.name,
                    title: declared.title,
                    script: declared.script,
                    args: declared.args,
                    sandbox,
                });
            }
        }
        if specs.is_empty() {
            return;
        }
        let config = Config {
            launcher: self.settings.launcher.clone(),
            toolbox: self.settings.toolbox.clone().into(),
            logs: declared::logs_dir(
                &self.settings.state_dir,
                &microspaces::root_key(&self.settings.root),
            ),
            timing: self.settings.process_timing,
        };
        let tx = self.tx.clone();
        let audit = self.audit.clone();
        let root = self.settings.root.clone();
        let report = move |report| match report {
            Report::Rows(rows) => {
                let _ = tx.send(HubMsg::Processes(rows));
            }
            Report::Audit(record) => audit_record(&audit, &root, &record),
        };
        match Supervisor::start(config, specs, report) {
            Ok(supervisor) => self.processes.supervisor = Some(supervisor),
            Err(error) => tracing::error!("the declared processes can't run: {error}"),
        }
    }

    /// a declared process refused: in the harness log and the audit trail,
    /// the entry's `microspace` the folder that declared it
    fn process_refused(&self, dir: &Path, refused: &processes::Refused) {
        tracing::warn!(
            "{}: process {:?} refused: {}",
            dir.display(),
            refused.name,
            refused.reason
        );
        if !self.audit.is_on() {
            return;
        }
        self.audit.append(
            Who::new(None, None, &dir.display().to_string()),
            KIND_HARNESS,
            auditing::fields(vec![
                ("event", json!("process-refused")),
                ("name", json!(refused.name)),
                ("script", json!(refused.script)),
                ("reason", json!(refused.reason)),
            ]),
        );
    }

    /// how a sandboxed process starts: the launch step passes the links fenced here, as for a viewer, to the toolbox
    fn sandbox_of(&mut self, location: &str, dir: &Path, name: &str) -> Sandbox {
        let launch = Launch {
            program: self.settings.toolbox.clone(),
            args: Vec::new(),
            dir: dir.to_path_buf(),
            env: Vec::new(),
            pty: None,
        };
        Sandbox {
            links: self.fencing.fence(launch, &fence_key(location, name)).args,
        }
    }

    /// the supervisor's rows changed: kept, and sent to every client
    pub(super) fn processes_changed(&mut self, rows: Vec<ProcessRow>) {
        if rows == self.processes.rows {
            return;
        }
        self.processes.rows = rows;
        self.clients.send_all(&Outbound::Processes {
            items: self.processes.rows.clone(),
        });
    }

    /// what a client gets as it connects: the rows, once the supervisor has
    /// told any (none declared: nothing)
    pub(super) fn processes_replay(&self) -> Option<Outbound> {
        if self.processes.rows.is_empty() {
            return None;
        }
        Some(Outbound::Processes {
            items: self.processes.rows.clone(),
        })
    }

    /// `process-stop` or `process-start`, from a local client: the row says
    /// the result (its `processes` broadcast); an unknown process is an error
    pub(super) fn process_control(
        &mut self,
        client: ClientId,
        req: Option<String>,
        microspace: &str,
        name: &str,
        stop: bool,
    ) -> Handled {
        self.local_only(client, &req, if stop { "stop a process" } else { "start a process" })?;
        let known = self
            .processes
            .rows
            .iter()
            .any(|row| row.microspace == microspace && row.name == name);
        let (Some(supervisor), true) = (self.processes.supervisor.as_ref(), known) else {
            return Err(Outbound::error(
                req,
                None,
                format!("no declared process {name:?} in {microspace:?}"),
            ));
        };
        if stop {
            supervisor.stop_process(microspace, name);
        } else {
            supervisor.start_process(microspace, name);
        }
        Ok(())
    }

    /// the harness ends: SIGTERM to every process now, while the sessions
    /// end beside them
    pub(super) fn processes_stopping(&self) {
        if let Some(supervisor) = self.processes.supervisor.as_ref() {
            supervisor.begin_stop();
        }
    }

    /// and wait for them to be gone (SIGKILL after the grace)
    pub(super) fn processes_stop(&mut self) {
        if let Some(mut supervisor) = self.processes.supervisor.take() {
            supervisor.stop();
        }
    }
}

/// one of the supervisor's records: `harness` `process-<event>`, the
/// entry's `microspace` the process's folder (a reserved field: the writer's)
fn audit_record(audit: &AuditLog, root: &Path, record: &Record) {
    if let Some(line) = problem_line(record, || last_line(&record.log)) {
        tracing::warn!("{line}");
    }
    if !audit.is_on() {
        return;
    }
    let dir = root.join(&record.microspace);
    audit.append(
        Who::new(None, None, &dir.display().to_string()),
        KIND_HARNESS,
        auditing::fields(vec![
            ("event", json!(format!("process-{}", record.event))),
            ("name", json!(record.name)),
            ("pid", json!(record.pid)),
            ("code", json!(record.code)),
            ("detail", json!(record.detail)),
        ]),
    );
}

/// the fence record of a sandboxed process: one per declared process
pub(super) fn fence_key(location: &str, name: &str) -> String {
    format!("process:{location}:{name}")
}

/// the harness-log line for a process that exited non-zero, gave up its
/// retries or didn't start; `None` for every other event
fn problem_line(record: &Record, last: impl FnOnce() -> String) -> Option<String> {
    let what = match (record.event, record.code) {
        ("exited", _) if record.halted => return None,
        ("exited", Some(0)) => return None,
        ("exited", Some(code)) => format!("exited with code {code}"),
        ("exited", None) => "was ended by a signal".to_string(),
        ("failed", _) => "gave up its retries (it exited too often; it is tried again later)".to_string(),
        ("start-failed", _) => {
            format!("didn't start: {}", record.detail.as_deref().unwrap_or("no reason given"))
        }
        _ => return None,
    };
    let last = last();
    let last = if last.is_empty() { "(log empty)" } else { last.as_str() };
    Some(format!(
        "declared process {} of {} {what}; log {}; last line: {last}",
        record.name,
        record.microspace,
        record.log.display()
    ))
}

/// the last non-blank line of a log's final 4 KiB, or empty
fn last_line(log: &Path) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut file) = std::fs::File::open(log) else {
        return String::new();
    };
    let len = file.metadata().map(|meta| meta.len()).unwrap_or(0);
    let _ = file.seek(SeekFrom::Start(len.saturating_sub(4096)));
    let mut tail = Vec::new();
    let _ = file.read_to_end(&mut tail);
    String::from_utf8_lossy(&tail)
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("")
        .trim()
        .to_string()
}

#[cfg(test)]
mod problem_tests {
    use super::*;

    fn record(event: &'static str, code: Option<i32>) -> Record {
        Record {
            microspace: "ms".into(),
            name: "svc".into(),
            event,
            pid: Some(1),
            code,
            detail: Some("no such file".into()),
            log: "/tmp/ms-svc.log".into(),
            halted: false,
        }
    }

    #[test]
    fn a_failure_is_a_line_and_a_clean_exit_is_not() {
        assert_eq!(problem_line(&record("exited", Some(0)), String::new), None);
        assert_eq!(problem_line(&record("started", None), || panic!("read the log")), None);
        let mut halted = record("exited", None);
        halted.halted = true;
        assert_eq!(problem_line(&halted, || panic!("read the log")), None);
        let exit = problem_line(&record("exited", Some(2)), || "boom".into()).unwrap();
        for part in ["svc", "code 2", "/tmp/ms-svc.log", "boom"] {
            assert!(exit.contains(part), "{exit}");
        }
        assert!(problem_line(&record("failed", None), || "x".into()).unwrap().contains("gave up"));
        assert!(problem_line(&record("start-failed", None), || "x".into()).unwrap().contains("no such file"));
    }

    #[test]
    fn the_last_line_skips_trailing_blanks() {
        let dir = std::env::temp_dir().join(format!("maha-122608-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let log = dir.join("a.log");
        std::fs::write(&log, "first\nthe error\n\n").unwrap();
        assert_eq!(last_line(&log), "the error");
        assert_eq!(last_line(&dir.join("none.log")), "");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
