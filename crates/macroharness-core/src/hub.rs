//! The hub: one thread that owns the sessions and their watchers. Clients
//! (macroscope on stdio; remote clients over the network; in-process clients
//! in the tests) and instances talk to it only through its channel, so every
//! decision is made in one place, in arrival order.
//!
//! - **Registry:** sessions by id, each with a kind, a location and its watchers
//! - **Fan-out:** an instance's line goes to every watcher (or one, as its
//!   kind routes it); a watcher's input goes to the instance through its kind
//! - **Detach** is one watcher leaving; the last one leaving ends the session.
//!   **Stop** ends it for everyone
//! - **Grace:** a client whose transport drops silently keeps its sessions
//!   for the grace period, then counts as gone; one that comes back within it
//!   gets each session's catch-up again (or, over the network, only what it
//!   missed). At most `max_lost` are held: past it, the one lost longest goes
//! - **Summaries:** each session's kind sums up what it is doing; `list`
//!   gives the summaries, and a change is broadcast (`session-updated`), at
//!   most once per `summary_interval` per session, the latest always following
//! - **Idling out** (`lifetime`): with `Settings::idle_exit`, a hub with no
//!   client and nothing running for that long shuts itself down
//! - **Mail prompting** (`mail`): the mover's reports route each waiting
//!   message to a conversation, whose agent session is sent `check your
//!   macromail` (started for it if need be)
//! - **Sharing:** `share` and `unshare` (from a local client only) turn the
//!   network listener (`Network`) on and off; `unshare` drops every remote
//!   client
//! - **Anonymous:** with no macrospace, the microspaces are the folders
//!   macroscope lists (`add-folder`, `remove-folder`), each location a
//!   folder's absolute path; no mover, no mail
//! - **Viewers and editors** (`viewer`, `editor`): a front end's `start` and
//!   an agent's `open-file-viewer` or `open-file-editor` event open one
//!   through one route; one of each kind per file; only a `stop` closes one
//!   (it stays with no watcher, and when the agent that opened it ends); the
//!   open ones are remembered for the next harness of the macrospace
//! - **Telling agents** (`editors`): each MICA is told which files of its
//!   microspace are open in editors, and told again when that changes
//! - **Making a microspace** (`make`): a folder made a microspace, with its
//!   microbox, by the two inits, off the hub's thread
//! - **Pausing** (`pause`): a terminal's paused label (`label`), and an
//!   agent session paused by the harness's own blank Enters (`pause`), from
//!   any client, attached or not
//! - **File sessions** (`files`): a viewer or editor is its file's session,
//!   with the file's conversation beside its view: MICA in file mode starts
//!   on the first `line` and stops with the view; the harness routes its
//!   frames to the view and back, keeps the microspace's index of file
//!   conversations, follows a file that moves, and orphans one that's gone
//! - **Shells** (`shells`): an agent session is a folder session, with its
//!   terminal's shells beside its MICA: shell `1` from MICA's `hello`, more
//!   as needed; MICA's commands and its `shell` gate answered in them, the
//!   watchers' terminal frames taken in, every shell stopped with its session
//! - **Scratch microspaces** (`scratch`): the scratch macrospace served
//!   beside the root's, its microspaces located by absolute path; made with
//!   their agent, moved into the macrospace or put in the Trash once the
//!   sessions there have stopped and their instances exited
//! - **Ending** an instance closes its input, then kills its process group
//!   if it hasn't exited within the stop timeout. Each instance has its own
//!   key, which its lines and its exit come back with: the session's id for
//!   its first, `<id>+view<n>` for a view restarted on a moved file

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use microprotocol::agents::SummaryFields;
use microprotocol::ui_events::{UsageLimits, UsageSpend};
use microprotocol_util::audit::Who;
use microprotocol_util::workdir;
use serde_json::Value;

use macroharness_process::{Event, Events, Instance, Launch, LinkEvent, LinkWriter, Spawner};
use macroharness_prompts::idle::{Queue, Source};
use macroharness_prompts::mail::{CommandRecipients, Mail, Recipients};
use macroharness_push::{Device, Outcome, Pusher};
use macroharness_sessions::agent::{self, Agent};
use macroharness_sessions::audit::{self, AuditLog, AuditRuntime, AuditSession};
use macroharness_sessions::editor::{self, Editor};
use macroharness_sessions::mover::{self, Mover};
use macroharness_sessions::old_reports;
use macroharness_sessions::resume::{self, Resume, ResumeRuntime};
use macroharness_sessions::secrets::Credentials;
use macroharness_sessions::viewer::{self, Remembered, Viewer};
use macroharness_spaces::conversations;
use macroharness_spaces::make::{CommandMaker, Maker};
use macroharness_spaces::microspaces;
use macroharness_terminal::terminal;
use macroharness_wire::kind::{ClientId, Delivery, Forward, Route, Runtime, CONVERSATION};
use macroharness_wire::walked;
use macroharness_wire::wire::{
    parse_request, ConversationInfo, EndReason, Host, MicrospaceInfo, Outbound, Request, SessionId,
    SessionInfo, PROTOCOL,
};

/// the harness's settings
#[derive(Debug, Clone)]
pub struct Settings {
    /// the macrospace root, absolute: every location is a folder within it
    /// (unused when anonymous)
    pub root: PathBuf,
    /// no macrospace: the microspaces are `folders`, and later additions
    pub anonymous: bool,
    /// `$(user-config)`, whose `macrospace.toml` (and `.local`) lie beneath
    /// the macrospace's own config (`config`); read for the walk's `exclude`
    pub user_config: PathBuf,
    /// an anonymous harness's folders at the start, as
    /// `microspaces::canonical_folder` gives them
    pub folders: Vec<String>,
    /// MICA's program, found on `PATH` unless a path
    pub mica: String,
    /// the macromail mover's program (`fx-macromail`), found the same way
    pub macromail: String,
    /// the shell terminal sessions run, as a login shell
    pub shell: String,
    /// the toolbox's program (`fx-microtoolbox`), whose `--open-file-viewer`
    /// and `--open-file-editor` are viewer and editor sessions' processes;
    /// found as MICA's is
    pub toolbox: String,
    /// how long a silently dropped client keeps its sessions
    pub grace: Duration,
    /// the most lost clients held at once, within their grace: past it, the
    /// one lost longest goes at once
    pub max_lost: usize,
    /// how long an ended instance has to exit before its group is killed
    pub stop_timeout: Duration,
    /// the same for an agent with a turn running when the harness shuts down:
    /// its MICA winds the turn down and closes its record, which takes longer
    /// (the longer of this and `stop_timeout` applies)
    pub shutdown_timeout: Duration,
    /// how long the stop of an agent whose last watcher left waits before it
    /// is written in the book: a quit detaches every pane and then closes
    /// the input, and the agents it leaves must still be resumed
    pub quit_grace: Duration,
    /// a late stop written this soon before the harness shuts down is put
    /// back: the quit was slower than `quit_grace`
    pub quit_undo: Duration,
    /// the least time between two `session-updated`s for one session
    pub summary_interval: Duration,
    /// the least time between two `output-ticks` (`hub::ticks`)
    pub output_ticks: Duration,
    /// how long a remote's refused requests gather into one `access`
    /// `refused`, and a crash's push holds the next crashes (`hub::surfacing`)
    pub gather: Duration,
    /// route waiting mail and prompt agents about it
    pub mail_prompts: bool,
    /// when a mail nudge goes: the waits for normal and low mail (by
    /// address too: `[macroharness] mail-wait`, `mail-wait-low`,
    /// `mail-wait-low-max`, read again with the cap), and the waits before
    /// it is repeated for mail not handled
    pub mail_timing: macroharness_prompts::mail::Timing,
    /// how often the locks of mail held elsewhere are looked at again
    pub lock_check: Duration,
    /// how often `claude-accounts.json` is read for a switch of the active
    /// Claude account (`hub::accounts`)
    pub account_check: Duration,
    /// a started agent that never ran a turn is done starting after this
    /// (`hub::resuming`); a limited one is tried again
    pub starting_limit: Duration,
    /// how long `prepare-cold` waits for the agents still compacting (`hub::cold`)
    pub cold_wait: Duration,
    /// how many agents `prepare-cold` has compacting at once
    pub cold_at_once: usize,
    /// an agent started for mail counts against its microspace's cap of
    /// active agents (a full microspace marks the mail `no-agent`, and the
    /// watchdog tries again); off: mail starts are never refused
    pub mail_starts_capped: bool,
    /// the most agents a microspace has active when an agent starts one
    /// (`[macroharness] agents-per-microspace`; `agents::DEFAULT_CAP` by
    /// default), read again from the config every `relist`
    pub agent_cap: usize,
    /// the Mac, as `hello` names it (`host::detect`); none by default
    pub host: Option<Host>,
    /// the window's colour, `[macroscope] color` as written, as `hello`
    /// passes it on; none when unset, and in an anonymous harness
    pub color: Option<String>,
    /// each agent's pinned colour, `[macroscope.agent-colors]` as written, as
    /// `hello` passes it on; none in an anonymous harness
    pub agent_colors: std::collections::BTreeMap<String, String>,
    /// `[macroscope] agent-color-default` as written, as `hello` passes it
    /// on; none when unset, and in an anonymous harness
    pub agent_color_default: Option<String>,
    /// MICA's state dir, where a plain folder's conversations live
    /// (`conversations::anonymous_directory`); `microprotocol_util::locations::state_dir()` by default
    pub state_dir: PathBuf,
    /// how often the microspaces are listed again, to tell every client of
    /// a change (`microspaces-changed`); zero: never on a timer
    pub relist: Duration,
    /// the sidebar's tree looked at again on each change an agent's row
    /// shows, each changed listing pushed first (`hub::nav`); off: only on
    /// connect and a relist, and no listing pushed
    pub nav_follow: bool,
    /// the shortest time between two sends of the tree (`hub::nav`): a
    /// second; shorter where a test waits for it
    pub nav_throttle: Duration,
    /// an FSEvents stream follows the open levels' folders (`hub::watch`);
    /// off where a test sends the changes on disk itself
    pub nav_watch: bool,
    /// the level the harness logs at (`--log-level`, else `[macroharness]
    /// log-level`, else info), as the binary resolved it
    pub log_level: microprotocol_log::Level,
    /// APNs's settings file (`apns.toml`, beside the `.p8` key); none:
    /// no pushes, and nothing said about it
    pub apns: Option<PathBuf>,
    /// how often the files of the file conversations are looked at, to
    /// follow one that moved and orphan one that's gone; zero: only as the
    /// harness starts
    pub follow: Duration,
    /// how long a file may be missing before it is searched for (a
    /// `git stash` and back is no move)
    pub vanish_grace: Duration,
    /// an agent session's shells, its toolbox's, relayed over the shell
    /// link and offered to its MICA (the `shells` feature); off: no link
    pub shells: bool,
    /// the Mac's heat sampled (`hub::thermal`): the heat log, and the resume
    /// queue's hold at heavy; off in tests, but where tested
    pub thermal: bool,
    /// whether the Mac is kept from sleeping while agents work
    /// (`hub::keepawake`; the config key `keep-awake`, on by default)
    pub keep_awake: bool,
    /// the scratch macrospace (`microprotocol::scratch::macrospace()`), served
    /// always beside the harness's own microspaces; made on first use
    pub scratch: PathBuf,
    /// what the sweeps of the microspaces' `tmp/` folders do (`sweep`): by
    /// default a dry run, which only logs
    pub tmp_sweep: macroharness_spaces::sweep::Mode,
    /// the time between two sweeps; zero: only as the harness starts
    pub tmp_sweep_every: Duration,
    /// how long a tmp folder or entry must be untouched to be swept
    pub tmp_max_age: Duration,
    /// whether the timer archives the agents that ended (`hub::auto_archive`;
    /// `auto-archive`): off in unit tests unless they say so
    pub auto_archive: bool,
    /// how long after its end an agent is archived (`archive-after-minutes`)
    pub archive_after: Duration,
    /// how long an agent another agent started sits idle before it is
    /// ended (`hub::idle_end`; `end-idle-after-minutes`); zero: never
    pub end_idle_after: Duration,
    /// the time between two looks for agents to archive; zero: never
    pub archive_every: Duration,
    /// days an archived agent is kept before the sweep deletes it
    /// (`archive-keep-days`); 0: never swept (unit tests' default)
    pub archive_keep_days: u64,
    /// the time between two sweeps; zero: only as the harness starts
    pub archive_sweep_every: Duration,
    /// shut down after this long with nothing to serve (`hub::lifetime`);
    /// none: never, as a window's harness, which its stdin ends
    pub idle_exit: Option<Duration>,
    /// how long an agent started for another (`start-agent`) has to announce
    /// its conversation before the start is answered as failed
    pub start_timeout: Duration,
    /// whether a start resumes the work the last harness left (`hub::resuming`)
    pub resume: macroharness_spaces::config::Resume,
    /// pacing to the quota (`hub::pacing`): `[pacing]`, shipped off
    pub pacing: macroharness_spaces::config::Pacing,
    /// an approval's alert with no read pass goes in the `approval-timed`
    /// category (Approve, Approve for 5 Minutes, Deny), not `approval`:
    /// off until the phones' app registers that category
    pub timed_approval: bool,
    /// the Red Alert record (`hub::red_alert`); none: no alert is ever on
    /// (unit tests' default; the binary's integration tests, where
    /// `cfg!(test)` is false, read the real path)
    pub red_alert_file: Option<PathBuf>,
    /// how long an ask stays open before every phone is alerted once more
    /// (`hub::push`): `ASK_REMINDER`, not a config key; shorter in tests
    pub ask_reminder: Duration,
    /// the audit log's directory (`microprotocol_util::audit::audit_dir()`),
    /// which the harness keeps (trims, verifies, serves as the `audit`
    /// session) and writes its `approval`, `agent` and `mail` entries in;
    /// none: no audit log, and no `audit` kind (unit tests' default)
    pub audit_dir: Option<PathBuf>,
    /// set `chflags uappnd` on the audit log's files (off in unit tests)
    pub audit_protect: bool,
    /// `audit-nano`'s cursor file (`audit::nano::file_in` the state
    /// directory); none: in the audit log's own folder (unit tests' default)
    pub nano_file: Option<PathBuf>,
    /// the records' folder of the fenced set across the Mac (`hub::fencing`;
    /// mitp's `FENCED_RECORDS_FOLDER` under the state folder); none: no
    /// record written or read, the set this harness's own (unit tests' default)
    pub fenced_folder: Option<PathBuf>,
    /// how often the other launchers' records are read again while this
    /// harness holds a record of its own
    pub fenced_poll: Duration,
    /// run the microspaces' declared processes (`hub::processes`); never in
    /// an anonymous harness
    pub processes: bool,
    /// the program that runs a declared process's launch step (`--declared-launch`): this harness's own
    pub launcher: PathBuf,
    /// the declared processes' restarts, retries and grace
    pub process_timing: macroharness_sessions::declared::Timing,
}

impl Settings {
    pub const DEFAULT_START_TIMEOUT: Duration = Duration::from_secs(180);
    /// long enough for a phone asleep between glances: a notification's tap
    /// finds its place still held, and gets only what it missed
    pub const DEFAULT_GRACE: Duration = Duration::from_secs(2 * 60 * 60);
    /// room for each of a few devices to have left a stale client behind
    pub const DEFAULT_MAX_LOST: usize = 4;
    pub const DEFAULT_STOP_TIMEOUT: Duration = Duration::from_secs(2);
    pub const DEFAULT_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(8);
    pub const DEFAULT_QUIT_GRACE: Duration = Duration::from_secs(3);
    pub const DEFAULT_QUIT_UNDO: Duration = Duration::from_secs(30);
    /// how long a headless harness idles before it ends (`--idle-exit`)
    pub const DEFAULT_IDLE_EXIT: Duration = Duration::from_secs(30 * 60);
    pub const DEFAULT_SUMMARY_INTERVAL: Duration = Duration::from_secs(1);
    pub const DEFAULT_OUTPUT_TICKS: Duration = Duration::from_secs(1);
    pub const DEFAULT_GATHER: Duration = Duration::from_secs(60);
    pub const DEFAULT_LOCK_CHECK: Duration = Duration::from_secs(5);
    pub const DEFAULT_ACCOUNT_CHECK: Duration = Duration::from_secs(3);
    pub const DEFAULT_STARTING_LIMIT: Duration = Duration::from_secs(120);
    /// the wait for the agents still compacting, after a `prepare-cold`
    pub const DEFAULT_COLD_WAIT: Duration = Duration::from_secs(5 * 60);
    /// the agents compacting at once, after a `prepare-cold`
    pub const DEFAULT_COLD_AT_ONCE: usize = 8;
    pub const DEFAULT_RELIST: Duration = Duration::from_secs(10);
    /// a microspace walk longer than this is logged at `info` (`hub::slow`)
    pub const SLOW_WALK: Duration = Duration::from_millis(100);
    /// a run-loop turn longer than this is logged at `warn` (`hub::slow`)
    pub const SLOW_TURN: Duration = Duration::from_millis(500);
    /// a step of a turn's pass longer than this is named in the log (`hub::slow`, 214230)
    pub const SLOW_STEP: Duration = Duration::from_millis(20);
    /// the longest gap after a pass of timer steps: the gap is the pass's own
    /// time times `PASS_SHARE`, never over this (`hub::slow`, 214230, 062147)
    pub const PASS_GAP: Duration = Duration::from_millis(250);
    /// the gap after a pass, in passes' times: the pass takes at most 1 in
    /// `PASS_SHARE + 1` of the hub's thread
    pub const PASS_SHARE: u32 = 4;
    /// 30 s: a pass of the poll took 100 ms with 63 sessions, 30 times a minute (134333)
    pub const DEFAULT_FOLLOW: Duration = Duration::from_secs(30);
    pub const DEFAULT_FENCED_POLL: Duration = Duration::from_secs(2);
    pub const DEFAULT_VANISH_GRACE: Duration = Duration::from_secs(5);
    /// an ask still open this long alerts the phones once more, on screen
    /// or not (`hub::push`)
    pub const ASK_REMINDER: Duration = Duration::from_secs(2 * 60);
    pub const DEFAULT_MACROMAIL: &str = "fx-macromail";
    /// the shell when `SHELL` names none
    pub const FALLBACK_SHELL: &str = "/bin/zsh";

    /// the user's shell, as `SHELL` names it
    pub fn default_shell() -> String {
        std::env::var("SHELL")
            .ok()
            .filter(|shell| !shell.is_empty())
            .unwrap_or_else(|| Self::FALLBACK_SHELL.into())
    }

    /// an anonymous harness's settings: no root, no mail
    pub fn anonymous(folders: Vec<String>) -> Self {
        Self {
            anonymous: true,
            folders,
            mail_prompts: false,
            thermal: false,
            ..Self::new(PathBuf::new())
        }
    }

    /// the mail waits as the config sets them: `mail-wait`,
    /// `mail-wait-low-max` (the low ceiling; `mail-wait-low` is accepted and
    /// ignored, 075434) (each else its default) and `mail-wait-for`; whether
    /// that changed them
    pub fn mail_settle_from(&mut self, config: &macroharness_spaces::config::Config) -> bool {
        use macroharness_prompts::mail::Timing;
        let timing = &mut self.mail_timing;
        let was = timing.clone();
        timing.settle = config.mail_wait.unwrap_or(Timing::SETTLE);
        timing.low_max = config.mail_wait_low_max.unwrap_or(Timing::LOW_MAX);
        timing.settle_by.clone_from(&config.mail_wait_for);
        *timing != was
    }

    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            anonymous: false,
            user_config: microprotocol_util::locations::config_dir(),
            folders: Vec::new(),
            // last known good's own `bin/` when this program runs from there, else the bare name on PATH
            mica: macroharness_spaces::installed::default_program(microprotocol::AGENT_BIN),
            macromail: macroharness_spaces::installed::default_program(Self::DEFAULT_MACROMAIL),
            shell: Self::default_shell(),
            toolbox: macroharness_spaces::installed::default_program(microprotocol::TOOLBOX_BIN),
            grace: Self::DEFAULT_GRACE,
            max_lost: Self::DEFAULT_MAX_LOST,
            stop_timeout: Self::DEFAULT_STOP_TIMEOUT,
            shutdown_timeout: Self::DEFAULT_SHUTDOWN_TIMEOUT,
            quit_grace: Self::DEFAULT_QUIT_GRACE,
            quit_undo: Self::DEFAULT_QUIT_UNDO,
            summary_interval: Self::DEFAULT_SUMMARY_INTERVAL,
            output_ticks: Self::DEFAULT_OUTPUT_TICKS,
            gather: Self::DEFAULT_GATHER,
            mail_prompts: true,
            mail_timing: macroharness_prompts::mail::Timing::default(),
            lock_check: Self::DEFAULT_LOCK_CHECK,
            account_check: Self::DEFAULT_ACCOUNT_CHECK,
            starting_limit: Self::DEFAULT_STARTING_LIMIT,
            cold_wait: Self::DEFAULT_COLD_WAIT,
            cold_at_once: Self::DEFAULT_COLD_AT_ONCE,
            mail_starts_capped: true,
            agent_cap: macroharness_spaces::agents::DEFAULT_CAP,
            host: None,
            state_dir: microprotocol_util::locations::state_dir(),
            relist: Self::DEFAULT_RELIST,
            nav_follow: true,
            nav_throttle: nav::THROTTLE,
            nav_watch: true,
            log_level: microprotocol_log::Level::DEFAULT,
            apns: None,
            follow: Self::DEFAULT_FOLLOW,
            vanish_grace: Self::DEFAULT_VANISH_GRACE,
            shells: true,
            thermal: true,
            keep_awake: true,
            // never the user's own in unit tests: a test that wants scratch
            // microspaces names a folder of its own
            scratch: if cfg!(test) {
                PathBuf::from("/nonexistent/fx-agents/scratch")
            } else {
                microprotocol::scratch::macrospace()
            },
            // unit tests sweep only when they say so
            tmp_sweep: if cfg!(test) {
                macroharness_spaces::sweep::Mode::Off
            } else {
                macroharness_spaces::sweep::Mode::DryRun
            },
            tmp_sweep_every: macroharness_spaces::sweep::INTERVAL,
            tmp_max_age: macroharness_spaces::sweep::MAX_AGE,
            auto_archive: !cfg!(test),
            archive_after: macroharness_spaces::auto_archive::AFTER,
            end_idle_after: macroharness_spaces::auto_archive::END_IDLE_AFTER,
            archive_every: macroharness_spaces::auto_archive::EVERY,
            archive_keep_days: if cfg!(test) {
                0
            } else {
                macroharness_spaces::auto_archive::KEEP_DAYS
            },
            archive_sweep_every: macroharness_spaces::auto_archive::SWEEP_EVERY,
            idle_exit: None,
            start_timeout: Self::DEFAULT_START_TIMEOUT,
            resume: macroharness_spaces::config::Resume::default(),
            pacing: macroharness_spaces::config::Pacing::default(),
            timed_approval: false,
            red_alert_file: if cfg!(test) {
                None
            } else {
                red_alert::record_path()
            },
            ask_reminder: Self::ASK_REMINDER,
            color: None,
            agent_colors: std::collections::BTreeMap::new(),
            agent_color_default: None,
            // never the user's own in unit tests: a test that wants one
            // names a folder of its own
            audit_dir: if cfg!(test) {
                None
            } else {
                Some(microprotocol_util::audit::audit_dir())
            },
            audit_protect: !cfg!(test),
            nano_file: if cfg!(test) {
                None
            } else {
                Some(audit::nano::file_in(
                    &microprotocol_util::locations::state_dir(),
                ))
            },
            // never the user's own in unit tests: a test that wants records
            // names a folder of its own
            fenced_folder: if cfg!(test) {
                None
            } else {
                Some(fencing::records_folder(
                    &microprotocol_util::locations::state_dir(),
                ))
            },
            fenced_poll: Self::DEFAULT_FENCED_POLL,
            processes: true,
            launcher: std::env::current_exe().unwrap_or_else(|_| "fx-macroharness".into()),
            process_timing: macroharness_sessions::declared::Timing::default(),
        }
    }
}

/// the session kinds this build starts
pub fn kinds() -> Vec<String> {
    vec![
        agent::KIND.into(),
        audit::KIND.into(),
        mover::KIND.into(),
        resume::KIND.into(),
        terminal::KIND.into(),
        viewer::KIND.into(),
        editor::KIND.into(),
    ]
}

/// the first line on every MICA's input: a harness is reading its events,
/// starts a viewer for each `open-file-viewer` and an editor for each
/// `open-file-editor`, and says which files are open in editors; with
/// `shells` and `shell-labels` (a folder session's), its commands and `$`
/// lines run in them, and the agent may label them;
/// with `folder` (a folder session's), a `restart-requested` relaunches it,
/// a `switch-requested` starts the agent it names in its place
/// (`hub::switching`),
/// its `worker` events are held for the summary (`hub::workers`), and it is
/// told the place (`hub::place`);
/// with `start` (a folder session's, under a harness with a macrospace), a
/// `start-agent` starts an agent (`hub::starting`), and it may schedule
/// prompts for itself (`hub::schedules`); with `shells`, the agent's
/// toolbox holds its shells over the link (`agent-shells`, 122005: maha
/// spawns none, and the toolbox keeps its `resume` shells itself);
/// `fenced_links` is the fenced set
/// (`hub::fencing`)
///
/// `viewer-window` (112416): an `open-file-viewer` with `window` is shown
/// alone in a new window (`show-window`)
fn harness_line(shells: bool, folder: bool, start: bool, fenced_links: Vec<String>) -> String {
    // TODO(112416): microprotocol's own constant once the pin passes the
    // release that adds it (mitp-1, fx-microprotocol `feat/viewer-window`)
    const HARNESS_FEATURE_VIEWER_WINDOW: &str = "viewer-window";
    let mut features = vec![
        microprotocol::ui_events::HARNESS_FEATURE_VIEWER.to_owned(),
        microprotocol::ui_events::HARNESS_FEATURE_EDITOR.into(),
        microprotocol::ui_events::HARNESS_FEATURE_CONVERSATION_DELETED.into(),
        HARNESS_FEATURE_VIEWER_WINDOW.into(),
    ];
    if shells {
        features.push(microprotocol::ui_events::HARNESS_FEATURE_SHELLS.into());
        // it keeps the shells' labels: offered only beside `shells`
        features.push(microprotocol::ui_events::HARNESS_FEATURE_SHELL_LABELS.into());
        // it relays the toolbox's shells over the link (`hub::shells`)
        features.push(microprotocol::ui_events::HARNESS_FEATURE_AGENT_SHELLS.into());
    }
    if folder {
        features.push(microprotocol::ui_events::HARNESS_FEATURE_RESTART_REQUESTED.into());
        features.push(microprotocol::ui_events::HARNESS_FEATURE_SWITCH_REQUESTED.into());
        features.push(microprotocol::place::HARNESS_FEATURE_PLACE.into());
    }
    if start {
        features.push(microprotocol::ui_events::HARNESS_FEATURE_START_AGENT.into());
        // it switches other agents to the emergency provider (`hub::emergency`)
        features.push(microprotocol::emergency_provider::HARNESS_FEATURE_EMERGENCY.into());
        // it sends other agents a command (`hub::command`)
        features.push(microprotocol::agents::HARNESS_FEATURE_AGENT_COMMAND.into());
        // it stops agents after their turn, and carries them on
        // (`hub::stopping`)
        features.push(microprotocol::agents::HARNESS_FEATURE_AGENT_STOP.into());
        // it takes a MICA's `red-alert` (declare), and stops every agent (`hub::red_alert`)
        features.push(microprotocol::agents::HARNESS_FEATURE_RED_ALERT.into());
        // the agent lines, one feature each (`hub::agent_lines`)
        features.extend(agent_lines::FEATURES.iter().map(|&feature| feature.to_owned()));
        // it reads, fires and lists the agent's reminders, and takes `reminders-changed`
        // (`hub::schedules`)
        features.push(microprotocol::scheduled_prompt::HARNESS_FEATURE_REMINDERS.into());
        // it fires a reminder that holds a call with no model (`hub::reminder_runs`)
        features.push(microprotocol::scheduled_prompt::HARNESS_FEATURE_REMINDER_CALLS.into());
    }
    // its `set-pacing` tool sends `pacing-set` (`hub::pacing`)
    if folder && start {
        features.push(microprotocol::pacing::HARNESS_FEATURE_PACING.into());
    }
    let line = microprotocol::ui_events::Request::Harness {
        features,
        version: env!("CARGO_PKG_VERSION").into(),
        fenced_links,
    };
    serde_json::to_string(&line).expect("a harness line is JSON")
}

/// MICA's option that carries a handoff into a new process
/// (fx-microharness's `restart::FLAG`; mitp names no constant for it): one
/// JSON object, whose `harness` is the text of `{"harness": LINE}`
const HANDOFF_FLAG: &str = "--restart-from";

/// an agent's `launch`, handed its `harness` line as a restart hands it on
/// (maha-4): MICA knows from its start that FXMacroscope is its front end,
/// and which links are fenced, before the line comes on stdin; first, so that
/// no `--` makes it a positional
fn with_handoff(mut launch: Launch, harness: &str) -> Launch {
    let line: Value = serde_json::from_str(harness).expect("a harness line is JSON");
    let carried = serde_json::json!({ "harness": line }).to_string();
    let from = serde_json::json!({ "harness": carried });
    launch.args.insert(0, format!("{HANDOFF_FLAG}={from}"));
    launch
}

/// the network listener, as the hub drives it: `share` and `unshare` come
/// to the hub (in order with everything else), which calls these
pub trait Network: Send {
    /// listen on `port` (with none, any free one), or keep listening if
    /// already on it, with `token` from now on; returns the port
    fn share(&mut self, port: Option<u16>, token: &str) -> Result<u16, String>;
    /// stop listening, and end every remote client's transport
    fn unshare(&mut self);
}

/// everything the hub hears, in one channel
#[derive(Debug)]
pub enum HubMsg {
    /// a client connected; its lines out go to `tx`
    Connected {
        client: ClientId,
        tx: Sender<Outbound>,
        /// over the network: it may not share
        remote: bool,
        /// a remote client whose connection came from this Mac's own
        /// loopback: the one `queue-start` takes
        loopback: bool,
        /// the stdio client (FXMacroscope): the one MCP tokens pass through
        /// (`hub::mcp_tokens`)
        stdio: bool,
    },
    /// a client's transport is back after a drop (or replaced): each session
    /// it watches gives it its catch-up again, unless the transport has
    /// resent what the client missed (`catch_up` false)
    Resumed { client: ClientId, catch_up: bool },
    /// one line from a client
    /// `at` is when the client's reader sent it, so the hub can say how long
    /// the line waited in its queue (220502)
    Line {
        client: ClientId,
        line: String,
        at: Instant,
    },
    /// a client's transport dropped without a goodbye: the grace period starts
    Lost { client: ClientId },
    /// a client left cleanly: it detaches from everything now
    Closed { client: ClientId },
    /// one line of an instance's stdout
    Output { session: SessionId, line: String },
    /// one line of an instance's stderr
    Stderr { session: SessionId, text: String },
    /// an instance exited (`None`: by a signal)
    Exited {
        session: SessionId,
        code: Option<i32>,
    },
    /// one line up an agent's shell link, or (`None`) the link's end
    ShellLink {
        session: SessionId,
        line: Option<String>,
    },
    /// a `make-microspace`'s inits are over
    MicrospaceMade {
        result: Result<(), macroharness_spaces::make::Failure>,
        reply: make::MakeReply,
    },
    /// a conversation's removal is over
    Deleted {
        result: Result<macroharness_spaces::convo_delete::Deleted, String>,
        reply: delete::DeleteReply,
    },
    /// MICA's `--archive-agent` is over
    Archived {
        result: Result<
            macroharness_spaces::convo_archive::Archived,
            macroharness_spaces::convo_archive::Refused,
        >,
        reply: archive::ArchiveReply,
    },
    /// the timer's move of an agent's kept mail to its microbox's
    /// `archive/` is over: MICA's archive comes next
    KeptMailArchived {
        dir: PathBuf,
        reply: archive::ArchiveReply,
        moved: macroharness_prompts::mail::MailArchived,
    },
    /// MICA's `--sweep-archive` is over, in every microspace
    ArchiveSwept {
        swept: Vec<(
            PathBuf,
            Result<
                macroharness_spaces::convo_archive::Swept,
                macroharness_spaces::convo_archive::Refused,
            >,
        )>,
    },
    /// MICA's `--rename-agent` is over
    Renamed {
        result: macroharness_spaces::convo_rename::Renamed,
        reply: rename::RenameReply,
    },
    /// MICA's `--new-agent-from-copy` is over (`hub::moving`)
    Copied {
        made: macroharness_spaces::convo_copy::Made,
        reply: moving::CopyReply,
    },
    /// a moved agent's yielding `--rename-agent` is over: it starts in
    /// `location`, at `cwd` (`hub::moving`)
    MoveRenamed {
        session: SessionId,
        code: Option<i32>,
        result: macroharness_spaces::convo_rename::Renamed,
        location: String,
        cwd: String,
    },
    /// MICA's `--emergency-on` or `--emergency-off` is over
    Switched {
        result: microprotocol::emergency_provider::AgentResult,
        reply: emergency::SwitchReply,
    },
    /// the pacer's run of `--claude-account` is over (`pacing::switch`)
    AccountSet { result: Result<(), String> },
    /// an `fx-macromail recipient` change finished
    RecipientSet {
        result: Result<(), String>,
        reply: Option<mail::NominateReply>,
    },
    /// a new entry the audit keeper surfaced (`audit::surfaced`): an alert
    /// or a crash, to push
    Surfaced(Value),
    /// the network listener refused a request (a 401): the peer's address
    /// and the request's path (stripped of its query before it is kept)
    Refused { remote: String, path: String },
    /// a push went (or didn't) to the phone with `token`
    Pushed {
        token: String,
        outcome: Outcome,
        about: Option<push::About>,
    },
    /// a chore run on another thread ended (a tmp sweep): its `harness`
    /// `chore` audit entry is written here (`hub::auditing::audit_chore`)
    Chore {
        what: &'static str,
        ok: bool,
        detail: String,
    },
    /// the declared processes' rows changed (`hub::processes`)
    Processes(Vec<macroharness_wire::processes::ProcessRow>),
    /// git answered a read of a repository's ignored paths, asked under the
    /// cache's `generation` (`hub::levels`)
    Ignored {
        repo: PathBuf,
        generation: u64,
        found: BTreeSet<String>,
    },
    /// the watcher saw changes an open level may show, at `paths` (as the
    /// hub names them); `rescan`: it lost track, so anything may have
    /// changed (`hub::watch`)
    Disk { paths: Vec<PathBuf>, rescan: bool },
    /// a call reminder's short-lived run ended (`hub::reminder_runs`): its microspace, its
    /// agent's stamp, its id and the `next_due` it fired at
    ReminderRan {
        fired: (String, String, String, String),
        ended: reminder_runs::RunEnded,
    },
    /// the lifecycle link closed: end everything and return
    Shutdown,
}

impl HubMsg {
    /// the `Events` that carry an instance's lines and exit to the hub, as
    /// `Output`, `Stderr` and `Exited` for `session`
    pub(crate) fn events(session: impl Into<String>, tx: Sender<HubMsg>) -> Events {
        let session = session.into();
        let tagged = session.clone();
        Events::new(session, move |event| {
            let _ = tx.send(match event {
                Event::Output(line) => HubMsg::Output {
                    session: tagged.clone(),
                    line,
                },
                Event::Stderr(text) => HubMsg::Stderr {
                    session: tagged.clone(),
                    text,
                },
                Event::Exited(code) => HubMsg::Exited {
                    session: tagged.clone(),
                    code,
                },
            });
        })
    }
}

/// the file in the macrospace's `.macrospace/` that holds the share port
/// while the harness shares
const PORT_FILE: &str = "share-port.local";

/// the way into a running hub, from any thread
#[derive(Debug, Clone)]
pub struct HubHandle {
    tx: Sender<HubMsg>,
    next_client: Arc<AtomicU64>,
}

impl HubHandle {
    /// a new local client: it gets `hello` first
    pub fn connect(&self) -> ClientHandle {
        self.connect_as(false, false, false)
    }

    /// the stdio client (FXMacroscope), a local client that MCP tokens
    /// pass through: it gets `hello` first
    pub fn connect_stdio(&self) -> ClientHandle {
        self.connect_as(false, false, true)
    }

    /// a new remote client (over the network): it gets `hello` first
    pub fn connect_remote(&self) -> ClientHandle {
        self.connect_as(true, false, false)
    }

    /// a new remote client, as `connect_remote`, whose connection came from
    /// this Mac's own loopback address (`loopback`)
    pub fn connect_remote_from(&self, loopback: bool) -> ClientHandle {
        self.connect_as(true, loopback, false)
    }

    fn connect_as(&self, remote: bool, loopback: bool, stdio: bool) -> ClientHandle {
        let client = self.next_client.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = mpsc::channel();
        let _ = self.tx.send(HubMsg::Connected {
            client,
            tx,
            remote,
            loopback,
            stdio,
        });
        ClientHandle {
            input: ClientInput {
                client,
                tx: self.tx.clone(),
            },
            output: rx,
        }
    }

    /// stop the hub: every session ends, and `Hub::run` returns
    pub fn shutdown(&self) {
        let _ = self.tx.send(HubMsg::Shutdown);
    }

    /// the network listener refused a request from `remote` for `path` (a
    /// 401): gathered into an `access` `refused`; the bearer token is never
    /// passed
    pub fn refused(&self, remote: impl Into<String>, path: impl Into<String>) {
        let _ = self.tx.send(HubMsg::Refused {
            remote: remote.into(),
            path: path.into(),
        });
    }
}

/// a client's way in: cloneable, for the thread that reads its transport
#[derive(Debug, Clone)]
pub struct ClientInput {
    client: ClientId,
    tx: Sender<HubMsg>,
}

impl ClientInput {
    pub fn id(&self) -> ClientId {
        self.client
    }

    pub fn send_line(&self, line: impl Into<String>) {
        let _ = self.tx.send(HubMsg::Line {
            client: self.client,
            line: line.into(),
            at: Instant::now(),
        });
    }

    pub fn send(&self, request: &Value) {
        self.send_line(request.to_string());
    }

    /// the transport is back, after a drop: each watched session's catch-up
    pub fn resume(&self) {
        let _ = self.tx.send(HubMsg::Resumed {
            client: self.client,
            catch_up: true,
        });
    }

    /// the transport is back, and has resent what the client missed: no
    /// catch-up
    pub fn resume_without_catch_up(&self) {
        let _ = self.tx.send(HubMsg::Resumed {
            client: self.client,
            catch_up: false,
        });
    }

    /// the transport dropped silently
    pub fn lose(&self) {
        let _ = self.tx.send(HubMsg::Lost {
            client: self.client,
        });
    }

    /// the client says goodbye
    pub fn close(&self) {
        let _ = self.tx.send(HubMsg::Closed {
            client: self.client,
        });
    }
}

/// one client: its way in, and its lines out
#[derive(Debug)]
pub struct ClientHandle {
    pub input: ClientInput,
    pub output: Receiver<Outbound>,
}

impl ClientHandle {
    pub fn id(&self) -> ClientId {
        self.input.id()
    }

    pub fn send(&self, request: &Value) {
        self.input.send(request);
    }

    pub fn send_line(&self, line: impl Into<String>) {
        self.input.send_line(line);
    }

    pub fn recv_timeout(&self, timeout: Duration) -> Option<Outbound> {
        self.output.recv_timeout(timeout).ok()
    }
}

struct Client {
    tx: Sender<Outbound>,
    lost_since: Option<Instant>,
    remote: bool,
    /// remote, from this Mac's loopback (`queue-start`)
    loopback: bool,
    /// the stdio client: MCP tokens pass through it alone (`hub::mcp_tokens`)
    stdio: bool,
    /// the session it has on screen (`focus`)
    focus: Option<SessionId>,
    /// it asked for `output-ticks` (`hub::ticks`)
    ticks: bool,
}

struct Session {
    kind: String,
    location: String,
    /// the key its instance's lines and exit come back with
    key: String,
    watchers: BTreeSet<ClientId>,
    runtime: Box<dyn Runtime>,
    instance: Box<dyn Instance>,
    summary: Told,
    /// started for mail (by no client): it doesn't move the recipient by
    /// itself, only by a watcher's line
    by_mail: bool,
    /// the last line MICA was given came from a watcher (typed, or queued
    /// by one), not from the harness for mail
    watcher_line: bool,
    /// when a watcher last typed or queued a line for it (epoch seconds, the
    /// pacer's clock): such an agent waits only at 0 slots (`hub::pacing`)
    typed_at: Option<i64>,
    /// the source of the last line the hub sent the session, and when (epoch
    /// seconds, the pacer's clock): the log of a stop that went back to
    /// pending says it (111728)
    last_line: Option<(String, i64)>,
    /// an agent's conversation, as MICA announced it (or as mail started it)
    conversation: Option<String>,
    /// an agent's start directory (its `payload`'s `cwd`), kept for a restart
    cwd: Option<String>,
    /// a new agent's home (its `payload`'s `home`): with `cwd`, its summary's
    /// until MICA tells its own, so its row starts in its folder
    home: Option<String>,
    /// a new agent's name (its `payload`'s `name`): its summary names the
    /// package it makes until its own is read from disk (113131)
    name: Option<String>,
    /// whether MICA has sent a `cwd-changed`: from then on the start's `cwd`
    /// and `home` never stand in for its own (even one too long to show)
    folder_told: bool,
    /// an agent's lines for its next `prompt` gates
    queue: Queue,
    /// an agent's pause going, with the blank Enters it may still send
    pausing: Option<u8>,
    /// a viewer's or an editor's file
    viewing: Option<Viewing>,
    /// an agent's files open in editors, as MICA was last told them
    editors: Vec<String>,
    /// a folder session's shells (an agent's, when the settings have them)
    shells: Option<macroharness_terminal::shells::Shells>,
    /// the harness's end of an agent's shell link (122005), made at its
    /// MICA's spawn when the settings have shells: a new one for each MICA,
    /// and gone with the session. Its lines up come as `HubMsg::ShellLink`;
    /// this writes the lines down
    shell_link: Option<LinkWriter>,
    /// the watchers were told the toolbox's shells can't be reached, as
    /// its link didn't start (`hub::shells::no_link_note`): told once
    no_link_noted: bool,
    /// an agent being restarted by a front end: its MICA is coming down
    down: Option<Down>,
    /// the first message another agent gave this one (`start-agent`'s
    /// `task`), sent at its first `prompt`; kept through a restart until then
    held_task: Option<String>,
    /// the line a resumed, cut-off agent (`hub::resuming`) is given at its
    /// first `prompt` (the neutral "carry on"); kept through a restart until then
    held_note: Option<String>,
    /// an agent's starter, role and star, read from its `meta.json` for the
    /// conversation (by stamp) its summary names; MICA's `meta-changed`
    /// overrides the star (one before the conversation is known is kept
    /// under an empty stamp, for its first read)
    agent_fields: Option<(String, SummaryFields)>,
    /// the conversation (by stamp) whose first output has run its steps
    /// (`hub::starting::agent_output`): its own, as `agent_fields` may be
    /// read before any output
    first_output: Option<String>,
    /// the reason the log last gave for this session's due mail nudge not
    /// being sent (or that none is planned), so only a change of reason is
    /// logged; cleared when the nudge goes or the mail does
    /// (`hub::idle::unsent`, 145316)
    mail_unsent: Option<String>,
    /// since when the session has had a mail nudge queued, and whether the
    /// log has said it is stalled (`hub::mail::mail_stalled`, 145316)
    mail_queued_at: Option<Instant>,
    mail_stalled_logged: bool,
    /// a restart's new session (a front end's, or MICA's `/restart`): its
    /// `status` is `restarting` until MICA's first `state` (`hub::status`)
    restarted: bool,
    /// an agent named in its microspace's `[agents] standing`, as found when
    /// its conversation was read (`hub::starting::learn_fields`): its
    /// summary's `standing`
    standing: bool,
    /// the re-reads of this start's package while its fields have none
    /// (`hub::starting::agent_output`, 150942)
    package_tries: PackageTries,
}

/// a new agent's re-reads of its own fields, while its package is not yet
/// listed: the count, the last try, and when the session began
struct PackageTries {
    count: u32,
    last: Option<Instant>,
    born: Instant,
}

impl PackageTries {
    /// whether a try may run now: under the cap, inside the window after the
    /// start, and a gap since the last try
    fn due(&self) -> bool {
        self.count < PACKAGE_TRIES
            && self.born.elapsed() <= PACKAGE_TRY_WINDOW
            && self
                .last
                .is_none_or(|at| at.elapsed() >= macroharness_spaces::conversations::MISS_RESCAN_GAP)
    }
}

impl Default for PackageTries {
    fn default() -> Self {
        Self {
            count: 0,
            last: None,
            born: Instant::now(),
        }
    }
}

/// at most this many re-reads of a package not yet listed (150942)
const PACKAGE_TRIES: u32 = 5;

/// no re-read of a package later than this after the start (150942)
const PACKAGE_TRY_WINDOW: Duration = Duration::from_secs(60);

/// the package a new agent named `name` makes in `home` (none: the
/// microspace root), as its package ids are: a `/`-separated path from the
/// root (`engineer.agent`, `sub/engineer.agent`), with the suffix MICA's
/// package functions use (a debug build's test suffix, `.agent-test`, when
/// set); none for a name with no slug (113131)
fn package_made(name: &str, home: Option<&str>) -> Option<String> {
    let slug = microharness_convos::names::slug(name);
    if slug.is_empty() {
        return None;
    }
    let suffix = microprotocol_util::locations::package_suffix();
    let home = microprotocol_util::workdir::or_root(home);
    Some(if home == microprotocol_util::workdir::ROOT {
        format!("{slug}{suffix}")
    } else {
        format!("{home}/{slug}{suffix}")
    })
}

/// the file a viewer or editor session shows
struct Viewing {
    /// the session's kind: `viewer` or `editor`
    kind: &'static str,
    /// its real path: what makes two opens the same file
    file: PathBuf,
    /// its microspace's location, and the file relative to its root
    microspace: String,
    path: String,
    /// the file, relative to the macrospace root, as it is remembered
    /// (`None`: anonymous, with no macrospace to remember it)
    remembered: Option<String>,
    /// how many times its view was restarted on a moved file
    restarts: u64,
    /// what it relayed since its last summary line (070947)
    relayed: Relayed,
}

/// how often a viewer or an editor logs its summary line
const VIEWER_SUMMARY: Duration = Duration::from_secs(600);

/// a viewer's traffic, for its summary line and its end line
struct Relayed {
    /// frames since the last summary line
    frames: u64,
    /// every frame since it started
    total: u64,
    /// the last frame's `seq`, `-` for none
    last_seq: String,
    /// when the next summary line is due
    due: Instant,
}

impl Relayed {
    fn new() -> Self {
        Self {
            frames: 0,
            total: 0,
            last_seq: "-".into(),
            due: Instant::now() + VIEWER_SUMMARY,
        }
    }
}

/// a file to view or edit, and where it belongs
struct ViewTarget {
    viewing: Viewing,
    /// its microspace's root
    microspace_dir: PathBuf,
    /// its folder: the session's location
    location: String,
}

/// a session's summary, as the clients were last told it
#[derive(Default)]
struct Told {
    summary: Option<Value>,
    /// when it was broadcast (`None`: only with `session-started`)
    at: Option<Instant>,
    /// a newer one waits until then, the interval being up
    due: Option<Instant>,
}

impl Session {
    /// a viewer or an editor: it stays with no watcher, and only a `stop`
    /// ends it
    fn stays(&self) -> bool {
        self.viewing.is_some()
    }

    /// the agent is kept awake (its `meta.json`'s `stay-awake`)
    fn kept_awake(&self) -> bool {
        self.agent_fields
            .as_ref()
            .is_some_and(|(_, fields)| fields.stay_awake)
    }

    /// a viewer, an editor, a standing agent or a kept-awake one: no watcher
    /// leaving ends it, only a `stop`, an exit, an idle end or the harness
    /// stopping
    fn outlives_watchers(&self) -> bool {
        self.stays() || self.standing || self.kept_awake()
    }

    /// the log line for a standing or kept-awake agent that `client`'s
    /// leaving has left with no watcher (nothing for any other session)
    fn log_runs_on(&self, session: &SessionId, client: ClientId) {
        if !self.watchers.is_empty() || self.viewing.is_some() || !self.outlives_watchers() {
            return;
        }
        let why = if self.standing { "standing" } else { "kept awake" };
        tracing::info!("agent {session}: client {client} left, no watcher; runs on ({why})");
    }

    /// `watcher` leaves, and its kind is told (it may answer for it);
    /// `None` when it wasn't watching, else what the watchers that remain
    /// are told (a size controller's successor)
    fn leave(&mut self, watcher: ClientId) -> Option<Vec<Delivery>> {
        if !self.watchers.remove(&watcher) {
            return None;
        }
        for line in self.runtime.detached(watcher) {
            self.instance.send(line);
        }
        let mut told = self.runtime.handover();
        if let Some(shells) = self.shells.as_mut() {
            shells.detached(watcher);
            told.extend(shells.handover());
        }
        Some(told)
    }
}

/// what a front end's `restart-agent` or `stop-agent` leaves after the old
/// MICA has exited
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Then {
    /// a new MICA takes its place, in a new agent session on the
    /// conversation
    Restart,
    /// none does: the session ends
    Stop,
}

impl Then {
    /// the word the summary's `agent_ending` says
    fn word(self) -> &'static str {
        match self {
            Then::Restart => "restarting",
            Then::Stop => "stopped",
        }
    }

    /// what the agent is doing until its MICA has exited, for a refusal
    fn doing(self) -> &'static str {
        match self {
            Then::Restart => "restarting",
            Then::Stop => "stopping",
        }
    }
}

/// an agent's MICA told to come down (its input closed) by `restart-agent`
/// or `stop-agent`, and still running: it is killed past the stop timeout,
/// and its exit does `then`
struct Down {
    kill_at: Instant,
    killed: bool,
    then: Then,
    /// MICA asked for the restart itself (`restart-requested`), and whether
    /// it was mid-turn: the new session starts once it has exited
    asked: Option<bool>,
    /// the harness ended it after it sat idle (`hub::idle_end`): a Stop
    /// that records no stop time and ends the session `idle`
    idle: bool,
    /// the processes below its MICA when a Red Alert took it down, so that a shell in a
    /// session of its own is killed too if MICA dies before its toolbox does (090533)
    tree: Vec<microprotocol_util::process::Proc>,
}

impl Down {
    fn new(then: Then, timeout: Duration) -> Self {
        Self {
            kill_at: Instant::now() + timeout,
            killed: false,
            then,
            asked: None,
            idle: false,
            tree: Vec::new(),
        }
    }

    /// a request the agent can't take while it comes down
    fn refusal(&self) -> &'static str {
        match self.then {
            Then::Restart => "the agent is restarting: its session is replaced in a moment",
            Then::Stop => "the agent is stopping: its session ends in a moment",
        }
    }
}

/// the optional requests this harness takes, as `hello` lists them
const FEATURES: &[&str] = &[
    "restart-agent",
    "stop-agent",
    "restart-folder-agent",
    "stop-folder-agent",
    "rename-conversation",
    "archive-conversation",
    "unpause",
    "dismiss",
    // the iPhone's place, given to the agents (`hub::place`)
    "place",
    // it scans for agent packages, and takes `rescan`
    microprotocol::packages::HARNESS_FEATURE_PACKAGES,
    // it gives a copied package a new identity (`hub::moving`)
    microprotocol::packages::HARNESS_FEATURE_NEW_AGENT_FROM_COPY,
    // it attaches an agent to a file and detaches it (`hub::attaching`)
    microprotocol::packages::HARNESS_FEATURE_ATTACH_AGENT,
    // it paces the agents to the quota, and takes `pacing-set`
    "pacing-set",
    // it sends the sidebar's tree (`hub::nav`)
    macroharness_wire::nav::FEATURE,
    // it switches agents to the emergency provider and back (`hub::emergency`)
    "emergency-on",
    "emergency-off",
    // it stops an agent after its turn, and carries it on (`hub::stopping`)
    microprotocol::agents::HARNESS_FEATURE_AGENT_STOP,
    // it tells the clients that ask which agents wrote (`hub::ticks`)
    "output-ticks",
    // it passes MCP sign-in tokens to its agents (`hub::mcp_tokens`)
    "mcp-token",
    // it lists the agents' reminders, and takes `reminder-cancel` (`hub::schedules`)
    microprotocol::scheduled_prompt::HARNESS_FEATURE_REMINDERS,
    // its reminders' listing carries a call, its timeout, its last exit and `running`
    // (`hub::reminder_runs`)
    microprotocol::scheduled_prompt::HARNESS_FEATURE_REMINDER_CALLS,
    // it takes `reminder-enable`: a reminder switched off and on (`hub::schedules`)
    microprotocol::scheduled_prompt::HARNESS_FEATURE_REMINDER_SWITCH,
    // it runs the declared processes, and sends `processes` (`hub::processes`)
    macroharness_wire::processes::FEATURE,
    macroharness_wire::processes::CONTROL_FEATURE,
    // it sends each open row's level, and takes `nav-open`, `nav-close` and
    // `nav-hidden` (`hub::levels`)
    macroharness_wire::nav::FEATURE_LEVELS,
    // `resume-go` takes `all` (`hub::resuming`)
    microprotocol::ui_events::HARNESS_FEATURE_RESUME_GO_ALL,
    // it takes `prepare-cold` and answers with progress and one answer (`hub::cold`, 133819)
    microprotocol::cold::HARNESS_FEATURE_PREPARE_COLD,
    // it takes `red-alert` (declare, off, status, let-all-go) (`hub::red_alert`, 090533)
    "red-alert",
];

/// whether the session is an agent's (not a file's view)
fn live_is_agent(live: Option<&Session>) -> bool {
    live.is_some_and(|live| live.kind == agent::KIND && live.viewing.is_none())
}

/// an instance told to end, until it exits
struct Ending {
    instance: Box<dyn Instance>,
    reason: EndReason,
    kill_at: Instant,
    killed: bool,
    /// an agent that had a turn running when its input closed: a shutdown
    /// that follows gives it the longer shutdown wait
    winding: bool,
    /// the session whose end its exit announces (`session-ended`); none
    /// for a view replaced on a move
    session: Option<SessionId>,
    /// the session that takes its place, told with its end
    replaced_by: Option<SessionId>,
    /// an agent's conversation (location, stamp): its lock, held until the
    /// exit, is this harness's, not another app's
    conversation: Option<(String, String)>,
}

/// the clients, by id: what every send goes through; then the agent
/// lines' proxy clients (`hub::agent_lines`), which a send to one reaches
/// and no broadcast does; then the count of lines sent (`hub::counts`)
#[derive(Default)]
struct Clients(
    BTreeMap<ClientId, Client>,
    BTreeMap<ClientId, Sender<Outbound>>,
    std::cell::Cell<u64>,
);

impl Clients {
    /// to one client, unless its transport is gone
    /// to a lost client too: its transport keeps what it can for a resume
    fn send(&self, client: ClientId, out: Outbound) {
        self.2.set(self.2.get() + 1);
        if let Some(Client { tx, .. }) = self.0.get(&client) {
            let _ = tx.send(out);
        } else if let Some(tx) = self.1.get(&client) {
            let _ = tx.send(out);
        }
    }

    fn send_each<'a>(&self, clients: impl IntoIterator<Item = &'a ClientId>, out: &Outbound) {
        for &client in clients {
            self.send(client, out.clone());
        }
    }

    fn send_all(&self, out: &Outbound) {
        self.send_each(self.0.keys(), out);
    }

    /// to the session's watchers that `route` includes
    fn send_route(&self, watchers: &BTreeSet<ClientId>, route: &Route, out: &Outbound) {
        self.send_each(
            watchers.iter().filter(|&&watcher| route.includes(watcher)),
            out,
        );
    }
}

pub struct Hub {
    settings: Settings,
    spawner: Box<dyn Spawner>,
    network: Option<Box<dyn Network>>,
    tx: Sender<HubMsg>,
    rx: Receiver<HubMsg>,
    /// messages read from `rx` and not yet handled (`hub::priority`)
    waiting: VecDeque<HubMsg>,
    clients: Clients,
    sessions: BTreeMap<SessionId, Session>,
    ending: BTreeMap<SessionId, Ending>,
    next_session: u64,
    mail: Mail,
    recipients: Box<dyn Recipients>,
    /// runs a `make-microspace`'s inits
    maker: Box<dyn Maker>,
    /// the locations being made microspaces now
    making: BTreeSet<String>,
    /// when to look again at the locks of mail held elsewhere
    lock_check: Option<Instant>,
    /// when to read the agent cap from the config again (`cap_tick`)
    cap_check: Option<Instant>,
    /// an anonymous harness's listed folders, by location
    folders: BTreeSet<String>,
    /// when to sweep the microspaces' tmp folders again, whether one is
    /// running, and where its lines go
    sweeping: Sweeping,
    /// the microspaces as the clients were last told them
    listing: Listing,
    /// the open viewers and editors and the agents, as the macrospace's
    /// state file has them
    remembered: Remembered,
    /// sends phone notifications; none: pushes are off
    pusher: Option<Box<dyn Pusher>>,
    /// the phones registered for pushes
    devices: Vec<Device>,
    /// the phones as the macrospace's credentials file has them
    kept: Credentials,
    /// the sessions asking now, and what each push about it says of it
    asks: BTreeMap<SessionId, push::Asking>,
    /// where the lines of an ask's beginning and end and of a client's
    /// focus go (by default, the harness's log at info)
    ask_log: Arc<dyn Fn(&str) + Send + Sync>,
    /// each agent's usage limit, while it has one (its last `limit` event)
    limits: BTreeMap<SessionId, microprotocol::limits::LimitNotice>,
    /// each limit's alert, as the phones last had it, by the limit's key
    limit_alerts: BTreeMap<String, limits::LimitAlert>,
    /// the phone token each client registered (its app, while connected)
    push_clients: BTreeMap<ClientId, String>,
    /// each live agent session's last ask that ended (`audit-notified`
    /// may name it as well as the open one)
    last_asks: BTreeMap<SessionId, String>,
    /// the clients' `audit-notified` reports this minute (`hub::notified`)
    notifying: notified::Notifying,
    /// the alerts' and crashes' pushes, and the refusals gathering
    /// (`hub::surfacing`)
    surfacing: surfacing::Surfacing,
    /// the agent sessions that wrote since the last tick (`hub::ticks`)
    ticks: ticks::Ticks,
    /// the (sender, recipient) pairs whose first mail is marked
    /// (`hub::first_mail`)
    first_mail: first_mail::FirstMail,
    /// the indexed files found missing, by microspace and path, and since
    /// when
    missing: BTreeMap<(String, String), Instant>,
    /// the attached packages' files found missing (`hub::following`)
    following: following::Following,
    /// when to look at the indexed files again
    follow_at: Option<Instant>,
    /// puts the older scratch folders, once merged, in the Trash
    trasher: Box<dyn macroharness_spaces::scratch::Trasher>,
    /// the scratch notes whose editors are ending, by the instance's key:
    /// each discarded, if empty, once its editor has exited
    closing_notes: BTreeMap<String, PathBuf>,
    /// the scratch agents followed to their end, and archived if never
    /// typed in
    scratch_agents: scratch_agents::ScratchAgents,
    /// removes conversations (by default, MICA's `--delete-convo`)
    deleter: Box<dyn macroharness_spaces::convo_delete::Deleter>,
    /// conversation deletions waiting for their session's instances to exit
    convo_ops: Vec<delete::Pending>,
    /// conversation deletions MICA's command is running (location, id)
    deleting: std::collections::BTreeSet<(String, String)>,
    /// renames conversations no session runs (by default, MICA's
    /// `--rename-agent`)
    renamer: Box<dyn macroharness_spaces::convo_rename::Renamer>,
    /// copies made new, and agents following their packages (`hub::moving`)
    moving: moving::Moving,
    /// archives agents no session runs (by default, MICA's
    /// `--archive-agent`)
    archiver: Box<dyn macroharness_spaces::convo_archive::Archiver>,
    /// the agents being archived (`hub::archive`)
    archiving: archive::Archiving,
    /// the archives of stopped agents that wait for their session to end
    /// (`hub::archive_line`)
    archive_after: archive::AfterStop,
    /// the archive's timer and sweep (`hub::auto_archive`)
    auto_archive: auto_archive::AutoArchive,
    idle_end: idle_end::IdleEnd,
    /// switches agents no session runs to the emergency provider and back
    /// (by default, MICA's `--emergency-on` and `--emergency-off`)
    switcher: Box<dyn macroharness_spaces::emergency_switch::Switcher>,
    /// makes another Claude account active, for the pacer's switch (by
    /// default, MICA's `--claude-account`)
    account_switcher: Box<dyn macroharness_spaces::account_switch::AccountSwitcher>,
    /// the emergency switches under way
    emergency: emergency::Emergency,
    /// the commands agents sent others, held for their prompt (`hub::command`)
    commands: command::Commands,
    /// the agents stopped after their turn (`hub::stopping`)
    stopping: stopping::Stops,
    /// each agent's last end, and its Failed wake count (`hub::ends`)
    ends: ends::Ends,
    /// what an agent no session runs will start with (by default, MICA's
    /// own resolution on the microspace's config chain)
    starts: Box<dyn macroharness_spaces::starts::Resolver>,
    /// the renames under way, and which agents rename while they run
    renames: rename::Renames,
    /// the agents' compaction before a cold event, and which MICAs take it (`hub::cold`)
    cold: cold::Cold,
    /// what prints the installed build's prefix hashes (`fx-microharness --prompt-hashes`)
    prompt_hashes: Box<dyn schedules::ToolboxRun>,
    /// folder conversations being linked to files, waiting for their
    /// session's instances to exit
    adopt_ops: Vec<adopt::Pending>,
    /// the active Claude account (`hub::accounts`)
    account: accounts::Account,
    /// every Claude account's figures, and the pushes about them
    figures: account_figures::Figures,
    /// the account's usage figures as the cores last reported them: the
    /// latest of each `source`, the active account's only, sent to every
    /// client
    usage: BTreeMap<String, UsageLimits>,
    /// the account's extra-usage spend as the cores last reported it: the
    /// latest of each `source`, sent to every client
    spend: BTreeMap<String, UsageSpend>,
    /// since when the hub has had nothing to serve (`hub::lifetime`)
    idle_since: Option<Instant>,
    /// agents started for another (`hub::starting`), by the new agent's
    /// session, until each announces its conversation or fails
    starting: BTreeMap<SessionId, starting::Starting>,
    /// the work resumed after a relaunch (`hub::resuming`)
    resuming: resuming::Resuming,
    /// what the resume pacing reads of the machine and the account
    gauge: Box<dyn resuming::Gauge>,
    /// the Mac's heat, sampled (`hub::thermal`)
    thermal: thermal::Thermal,
    /// the assertion that keeps the Mac awake (`hub::keepawake`)
    keepawake: keepawake::KeepAwake,
    /// the audit log's keeper; off without `audit_dir`
    audit: AuditLog,
    /// what the agent entries still owe (`hub::auditing`)
    auditing: auditing::Auditing,
    /// the agent stores already migrated to packages (`hub::migrating`)
    migrated: std::collections::HashSet<PathBuf>,
    /// the agent stores where the last migration left an agent unmoved, so a
    /// start tries again (`hub::migrating`, 214230)
    unmoved: std::collections::HashSet<PathBuf>,
    /// an agent session's migration note, by session: its package went
    /// elsewhere than asked (`conversations::placed_of`, read with its
    /// fields), shown as its summary's `placed`
    placed: BTreeMap<String, String>,
    /// the place shared, and its source (`hub::place`)
    place: place::PlaceState,
    /// the run file, and the harness's notes to its agents (`hub::run_notes`)
    run: run_notes::RunNotes,
    /// the MCP servers' tokens, and the agents that asked (`hub::mcp_tokens`)
    mcp: mcp_tokens::McpTokens,
    /// pacing to the quota (`hub::pacing`)
    pacing: pacing::PacingState,
    /// the Red Alert record as last read (`hub::red_alert`)
    red_alert: red_alert::RedAlertState,
    /// the agent lines' proxies (`hub::agent_lines`)
    agent_lines: agent_lines::AgentLines,
    /// the scheduled prompts, by microspace (`hub::schedules`)
    schedules: schedules::Schedules,
    /// runs the toolbox's `shells`, for the migration at start (`hub::shells_import`)
    shells_command: Box<dyn schedules::ToolboxRun>,
    /// the sidebar's tree as last sent (`hub::nav`)
    nav: nav::Nav,
    /// what the hub did this minute, logged at its end (`hub::counts`)
    counts: counts::Counts,
    /// the slow steps of the turn under way (`hub::slow`)
    steps: slow::Steps,
    /// when the last pass of timer steps ended, and whether a message since
    /// then left one waiting for the gap's end
    pass: slow::Pass,
    pass_share: slow::PassShare,
    /// the deadlines the last pass left due: stale, they never run the pass
    stuck: Vec<Instant>,
    /// every deadline of the walk the last pass was decided on: one the pass
    /// had its chance at must have been in it
    walked: Vec<Instant>,
    /// each client's open rows, and the repositories' ignored paths
    /// (`hub::levels`)
    levels: levels::Levels,
    /// the watcher on the open levels' folders (`hub::watch`)
    watch: watch::Watch,
    /// the fenced set, and this harness's record of it (`hub::fencing`)
    fencing: fencing::Fencing,
    /// the declared processes (`hub::processes`)
    processes: processes::Processes,
    /// each instance's last stderr lines, for a crash's log line
    /// (`hub::session_log`)
    tails: session_log::Tails,
}

/// the tmp sweeps' state (`hub::sweep`)
struct Sweeping {
    at: Option<Instant>,
    busy: Arc<std::sync::atomic::AtomicBool>,
    /// the lines of the auto archive and the scratch agents' merges
    log: Arc<dyn Fn(&str) + Send + Sync>,
    /// the lines of a tmp sweep's record
    record: Arc<dyn Fn(&str) + Send + Sync>,
}

/// the list of microspaces as every client was last told it (by a
/// `microspaces` reply or a `microspaces-changed`), and when to list again
#[derive(Default)]
struct Listing {
    told: Option<Vec<MicrospaceInfo>>,
    next: Option<Instant>,
}

impl Hub {
    pub fn new(mut settings: Settings, spawner: Box<dyn Spawner>) -> (Self, HubHandle) {
        // mail needs a macrospace
        settings.mail_prompts &= !settings.anonymous;
        let folders = settings.folders.iter().cloned().collect();
        let gather = settings.gather;
        let fencing = fencing::Fencing::new(
            settings.fenced_folder.clone(),
            &settings.user_config,
            &settings.root,
            settings.fenced_poll,
        );
        let (tx, rx) = mpsc::channel();
        let handle = HubHandle {
            tx: tx.clone(),
            next_client: Arc::new(AtomicU64::new(1)),
        };
        let recipients = Box::new(CommandRecipients::new(settings.macromail.clone()));
        let maker = Box::new(CommandMaker {
            mica: settings.mica.clone(),
            macromail: settings.macromail.clone(),
            root: settings.root.clone(),
        });
        let pusher = push::pusher(&settings);
        let starts = Box::new(macroharness_spaces::starts::ConfigResolver::new(
            settings
                .state_dir
                .join(microprotocol_util::claude_accounts::FILE_NAME),
        ));
        let audit = settings
            .audit_dir
            .clone()
            .map_or_else(AuditLog::off, |dir| {
                AuditLog::start_beside(
                    dir,
                    settings.audit_protect,
                    Who::new(None, None, &settings.root.display().to_string()),
                    audit::Beside {
                        // the old Reports folder ages out beside the daily trim
                        old_reports: Some(old_reports::dir(&settings.state_dir)),
                        nano_file: settings.nano_file.clone(),
                        // alerts and crashes, to push (`hub::surfacing`)
                        sink: Some(audit::Sink(Arc::new({
                            let tx = Mutex::new(tx.clone());
                            move |entry| {
                                let tx = tx.lock().unwrap_or_else(|e| e.into_inner());
                                let _ = tx.send(HubMsg::Surfaced(entry));
                            }
                        }))),
                        // its trim and age-out each write a `harness` `chore`
                        chores: true,
                    },
                )
            });
        let hub = Self {
            settings,
            spawner,
            network: None,
            tx,
            rx,
            waiting: VecDeque::new(),
            clients: Clients::default(),
            sessions: BTreeMap::new(),
            ending: BTreeMap::new(),
            next_session: 1,
            mail: Mail::default(),
            recipients,
            maker,
            making: BTreeSet::new(),
            lock_check: None,
            cap_check: None,
            account: accounts::Account::default(),
            figures: account_figures::Figures::default(),
            usage: BTreeMap::new(),
            spend: BTreeMap::new(),
            idle_since: None,
            folders,
            sweeping: Sweeping {
                at: None,
                busy: Arc::default(),
                log: Arc::new(|line| tracing::info!("{line}")),
                record: Arc::new(sweep::record_line),
            },
            listing: Listing::default(),
            remembered: Remembered::default(),
            kept: Credentials::default(),
            pusher,
            devices: Vec::new(),
            asks: BTreeMap::new(),
            ask_log: Arc::new(|line| tracing::info!("{line}")),
            limits: BTreeMap::new(),
            limit_alerts: BTreeMap::new(),
            push_clients: BTreeMap::new(),
            last_asks: BTreeMap::new(),
            notifying: notified::Notifying::default(),
            surfacing: surfacing::Surfacing::gathering(gather),
            ticks: ticks::Ticks::default(),
            first_mail: first_mail::FirstMail::default(),
            missing: BTreeMap::new(),
            following: following::Following::default(),
            follow_at: None,
            trasher: Box::new(macroharness_spaces::scratch::CommandTrasher::default()),
            deleter: Box::new(macroharness_spaces::convo_delete::CommandDeleter::default()),
            convo_ops: Vec::new(),
            deleting: std::collections::BTreeSet::new(),
            renamer: Box::new(macroharness_spaces::convo_rename::CommandRenamer::default()),
            moving: moving::Moving::default(),
            archiver: Box::new(macroharness_spaces::convo_archive::CommandArchiver::default()),
            archiving: archive::Archiving::new(),
            archive_after: archive::AfterStop::new(),
            auto_archive: auto_archive::AutoArchive::default(),
            idle_end: idle_end::IdleEnd::default(),
            switcher: Box::new(macroharness_spaces::emergency_switch::CommandSwitcher::default()),
            account_switcher: Box::new(
                macroharness_spaces::account_switch::CommandAccountSwitcher::default(),
            ),
            emergency: emergency::Emergency::default(),
            commands: command::Commands::default(),
            stopping: stopping::Stops::default(),
            ends: ends::Ends::default(),
            starts,
            renames: rename::Renames::default(),
            cold: cold::Cold::default(),
            prompt_hashes: schedules::default_command("--prompt-hashes"),
            adopt_ops: Vec::new(),
            closing_notes: BTreeMap::new(),
            scratch_agents: scratch_agents::ScratchAgents::default(),
            starting: BTreeMap::new(),
            resuming: resuming::Resuming::default(),
            gauge: Box::new(resuming::SystemGauge),
            thermal: thermal::Thermal::default(),
            keepawake: keepawake::KeepAwake::default(),
            audit,
            auditing: auditing::Auditing::default(),
            migrated: std::collections::HashSet::new(),
            unmoved: std::collections::HashSet::new(),
            placed: BTreeMap::new(),
            place: place::PlaceState::default(),
            run: run_notes::RunNotes::default(),
            mcp: mcp_tokens::McpTokens::default(),
            pacing: pacing::PacingState::default(),
            red_alert: red_alert::RedAlertState::default(),
            agent_lines: agent_lines::AgentLines::default(),
            schedules: schedules::Schedules::default(),
            shells_command: schedules::default_command("shells"),
            nav: nav::Nav::default(),
            counts: counts::Counts::new(Instant::now()),
            steps: slow::Steps::default(),
            pass: slow::Pass::new(Instant::now()),
            pass_share: slow::PassShare::default(),
            stuck: Vec::new(),
            walked: Vec::new(),
            levels: levels::Levels::default(),
            watch: watch::Watch::default(),
            fencing,
            processes: processes::Processes::default(),
            tails: session_log::Tails::default(),
        };
        (hub, handle)
    }

    /// what the resume pacing reads of the usage (by default, the
    /// account's shared usage file)
    pub fn with_gauge(mut self, gauge: Box<dyn resuming::Gauge>) -> Self {
        self.gauge = gauge;
        self
    }

    /// the clock the pacer reads, in epoch seconds (by default, the
    /// system's; a test's fake one)
    pub fn with_pacing_clock(mut self, clock: pacing::Clock) -> Self {
        self.pacing.set_clock(clock);
        self
    }

    /// what sets a microbox's recipient (by default, `fx-macromail recipient`)
    pub fn with_recipients(mut self, recipients: Box<dyn Recipients>) -> Self {
        self.recipients = recipients;
        self
    }

    /// what runs a `make-microspace`'s inits (by default, the programs)
    pub fn with_maker(mut self, maker: Box<dyn Maker>) -> Self {
        self.maker = maker;
        self
    }

    /// what sends phone notifications, in place of APNs's
    pub fn with_pusher(mut self, pusher: Box<dyn Pusher>) -> Self {
        self.pusher = Some(pusher);
        self
    }

    /// what moves a scratch microspace to the Trash (by default, `trash`)
    pub fn with_trasher(mut self, trasher: Box<dyn macroharness_spaces::scratch::Trasher>) -> Self {
        self.trasher = trasher;
        self
    }

    /// what removes a conversation (by default, `fx-microharness --delete-convo`)
    pub fn with_deleter(
        mut self,
        deleter: Box<dyn macroharness_spaces::convo_delete::Deleter>,
    ) -> Self {
        self.deleter = deleter;
        self
    }

    /// what archives an agent no session runs (by default,
    /// `fx-microharness --archive-agent`)
    pub fn with_archiver(
        mut self,
        archiver: Box<dyn macroharness_spaces::convo_archive::Archiver>,
    ) -> Self {
        self.archiver = archiver;
        self
    }

    /// what renames a conversation no session runs (by default,
    /// `fx-microharness --rename-agent`)
    pub fn with_renamer(
        mut self,
        renamer: Box<dyn macroharness_spaces::convo_rename::Renamer>,
    ) -> Self {
        self.renamer = renamer;
        self
    }

    /// what switches an agent no session runs to the emergency provider
    /// and back (by default, `fx-microharness --emergency-on|--emergency-off`)
    pub fn with_switcher(
        mut self,
        switcher: Box<dyn macroharness_spaces::emergency_switch::Switcher>,
    ) -> Self {
        self.switcher = switcher;
        self
    }

    /// what makes another Claude account active, for the pacer's switch
    /// (by default, `fx-microharness --claude-account`)
    pub fn with_account_switcher(
        mut self,
        account_switcher: Box<dyn macroharness_spaces::account_switch::AccountSwitcher>,
    ) -> Self {
        self.account_switcher = account_switcher;
        self
    }

    /// what resolves the start of an agent no session runs (by default,
    /// MICA's own resolution on the microspace's config chain)
    pub fn with_starts(mut self, starts: Box<dyn macroharness_spaces::starts::Resolver>) -> Self {
        self.starts = starts;
        self
    }

    /// what asks a toolbox for its features (by default, `--features`; none
    /// in unit tests)
    #[cfg(test)]
    pub(crate) fn with_fencing_probe(mut self, probe: Box<dyn fencing::FeatureProbe>) -> Self {
        self.fencing = self.fencing.with_probe(probe);
        self
    }

    /// what runs the toolbox's `reminders` (by default, the toolbox; none in unit tests)
    #[cfg(test)]
    pub(crate) fn with_reminder_command(mut self, command: Box<dyn schedules::ToolboxRun>) -> Self {
        self.schedules = self.schedules.with_command(command);
        self
    }

    /// what starts a call reminder's `reminder-run` (by default, MICA; none in unit tests)
    #[cfg(test)]
    pub(crate) fn with_reminder_runner(mut self, runner: Box<dyn reminder_runs::ReminderRunner>) -> Self {
        self.schedules = self.schedules.with_runner(runner);
        self
    }

    /// what runs the toolbox's `shells` (by default, the toolbox; none in unit tests)
    #[cfg(test)]
    pub(crate) fn with_shells_command(mut self, command: Box<dyn schedules::ToolboxRun>) -> Self {
        self.shells_command = command;
        self
    }

    /// what runs MICA's `--prompt-hashes` (by default, MICA; none in unit tests)
    #[cfg(test)]
    pub(crate) fn with_prompt_hashes(mut self, command: Box<dyn schedules::ToolboxRun>) -> Self {
        self.prompt_hashes = command;
        self
    }

    /// the name of this harness's fenced record (by default, its process id)
    pub fn with_fencing_id(mut self, id: u32) -> Self {
        self.fencing = self.fencing.with_id(id);
        self
    }

    /// where the lines of the tmp sweeps, the auto archive and the scratch
    /// agents' merges and the wake gap's line go (by default, the harness's log at info)
    pub fn with_sweep_log(mut self, log: Arc<dyn Fn(&str) + Send + Sync>) -> Self {
        self.sweeping.record = log.clone();
        self.sweeping.log = log;
        self
    }

    /// where the lines of the asks and of the clients' focus go (by
    /// default, the harness's log at info)
    pub fn with_ask_log(mut self, log: Arc<dyn Fn(&str) + Send + Sync>) -> Self {
        self.ask_log = log;
        self
    }

    /// the listener `share` turns on; without one, `share` is refused
    pub fn with_network(mut self, network: Box<dyn Network>) -> Self {
        self.network = Some(network);
        self
    }

    /// runs until `Shutdown`, then ends every session and returns once every
    /// instance has exited (killed, past the stop timeout)
    pub fn run(mut self) {
        self.audit_harness_started();
        // the kept scans of the agent stores are renewed off this thread, so
        // no lookup scans here (214230)
        let _rescanner = macroharness_spaces::conversations::start_rescanner(self.settings.relist);
        // first, so the viewers and the notes' sweep see the merged scratch/
        self.merge_scratch();
        self.reopen_viewers();
        self.sweep_notes();
        self.sweep_scratch_agents();
        // a file moved or gone while no harness ran: searched for at once
        self.follow_files(Instant::now(), Duration::ZERO);
        // the workers' index of a harness before v7.15.0 is no longer kept
        self.remove_workers_index();
        self.sweep_tmp(Instant::now());
        self.auto_archive_start(Instant::now());
        self.schedules_start();
        self.processes_start();
        // the cap's first look is due a `relist` from now
        self.cap_tick(Instant::now());
        self.idle_expired(Instant::now());
        loop {
            // the walk of the deadlines that sets the wake; right after a pass
            // it also keeps the deadlines the pass left due (`stuck`)
            let walked = Instant::now();
            let all: Vec<Instant> = self.all_deadlines().collect();
            if let Some(at) = self.pass.take_ran() {
                // stuck: due when the pass ran, in the walk it was decided on
                // (so a step before it had its chance) and still there; one a
                // step of the pass made, however old its time, is live
                let seen = std::mem::take(&mut self.walked);
                self.stuck = slow::stuck(&all, &seen, at);
            }
            let mut deadlines = slow::Deadlines::split(all.iter().copied(), &self.stuck);
            self.walked = all;
            self.steps
                .record("next_deadline", walked.elapsed(), Settings::SLOW_STEP);
            let wait = self
                .pass
                .wake(&deadlines, Settings::PASS_GAP)
                .map_or(Duration::from_secs(3600), |at| {
                    at.saturating_duration_since(Instant::now())
                });
            let received = self.next_message(wait);
            // timed from here, so a quiet turn's idle wait never counts
            let turn = Instant::now();
            let mut kind = slow::kind(None);
            let mut handle = Duration::ZERO;
            let mut request = None;
            let message = matches!(received, Ok(_));
            match received {
                Ok(HubMsg::Shutdown) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(msg) => {
                    self.counts.event(&msg);
                    kind = slow::kind(Some(&msg));
                    // a session-output line names its `type` as a client line
                    // names its request (214230)
                    let line_kind = match &msg {
                        HubMsg::Output { line, .. } => Some(slow::request_kind(line)),
                        _ => None,
                    };
                    let sender = match &msg {
                        HubMsg::Line { client, .. } => Some(*client),
                        _ => None,
                    };
                    let started = self.next_session;
                    self.handle(msg);
                    handle = turn.elapsed();
                    // taken before the ticks: `counts_tick` starts the counts afresh
                    request = self.counts.turn_kind.take();
                    if self.next_session != started {
                        request = Some(match line_kind {
                            Some(line) => format!("{line}, start"),
                            None => "start".to_owned(),
                        });
                    } else if request.is_none() {
                        request = line_kind;
                    }
                    request = slow::with_client(request, sender);
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
            self.timed("agent_answers", |hub| hub.agent_answers());
            let now = Instant::now();
            if message {
                // what the message made due is new, however old its time
                let walked = Instant::now();
                let all: Vec<Instant> = self.all_deadlines().collect();
                deadlines = slow::Deadlines::split(all.iter().copied(), &self.stuck);
                self.walked = all;
                self.steps
                    .record("next_deadline", walked.elapsed(), Settings::SLOW_STEP);
            }
            // what a message changes runs after each; the rest of the pass at
            // most once per gap, and at the gap's end when one was skipped
            let pass = self.pass.due(now, message, &deadlines);
            let pass_began = Instant::now();
            if pass {
                self.timed("reap", |hub| hub.reap(now));
            } else if message {
                // the queue of limited agents is state-driven: each message
                // can change what it holds, so it looks after each one, as
                // the pass's `reap` does when it runs (the pass above)
                self.timed("resume_tick", |hub| hub.resume_tick(now));
            }
            self.timed("notified_tick", |hub| hub.notified_tick(now));
            if pass {
                self.timed("surfacing_tick", |hub| hub.surfacing_tick(now));
                self.timed("place_tick", |hub| hub.place_tick(now));
                self.timed("cold_tick", |hub| hub.cold_tick(now));
                self.timed("nav_tick", |hub| hub.nav_tick(now));
                self.timed("watch_tick", |hub| hub.watch_tick(now));
                let took = pass_began.elapsed();
                self.pass.ended(
                    Instant::now(),
                    took,
                    Settings::PASS_SHARE,
                    Settings::PASS_GAP,
                );
                if let Some((over, line)) = self.pass_share.add(Instant::now(), took) {
                    if over {
                        tracing::info!("{line}");
                    } else {
                        tracing::debug!("{line}");
                    }
                }
            }
            self.timed("counts_tick", |hub| hub.counts_tick(now));
            let took = turn.elapsed();
            let live = self.sessions.len();
            let mut logged = false;
            if took > Settings::SLOW_TURN {
                // a client line names its request (115939)
                let named = slow::named(kind, request.as_deref());
                if let Some(line) =
                    slow::turn_line(took, handle, Settings::SLOW_TURN, &named)
                {
                    tracing::warn!("{line}{}", self.steps.turn_suffix(live));
                    logged = true;
                }
            }
            for line in self.steps.finish(now, logged, live) {
                tracing::warn!("{line}");
            }
            if self.idle_expired(now) {
                let idle = self.settings.idle_exit.unwrap_or_default();
                tracing::info!(
                    "nothing to serve for {} seconds: ending",
                    idle.as_secs()
                );
                break;
            }
        }
        self.shut_down();
    }

    /// runs one step of the pass, keeping its time when it is slow (`hub::slow`)
    pub(super) fn timed<R>(&mut self, name: &'static str, step: impl FnOnce(&mut Self) -> R) -> R {
        let began = Instant::now();
        let out = step(self);
        self.steps.record(name, began.elapsed(), Settings::SLOW_STEP);
        out
    }

    fn handle(&mut self, msg: HubMsg) {
        match msg {
            HubMsg::Connected {
                client,
                tx,
                remote,
                loopback,
                stdio,
            } => {
                let _ = tx.send(Outbound::Hello {
                    protocol: PROTOCOL,
                    version: env!("CARGO_PKG_VERSION").into(),
                    kinds: self.kinds(),
                    root: (!self.settings.anonymous)
                        .then(|| self.settings.root.display().to_string().into()),
                    anonymous: self.settings.anonymous,
                    client,
                    host: self.settings.host.clone().map(Box::new),
                    color: self.settings.color.as_deref().map(Into::into),
                    agent_colors: self.settings.agent_colors.clone(),
                    agent_color_default: self
                        .settings
                        .agent_color_default
                        .as_deref()
                        .map(Into::into),
                    features: FEATURES.iter().map(|&name| name.to_owned()).collect(),
                });
                for out in self.mail_marks() {
                    let _ = tx.send(out);
                }
                for held in self.usage.values() {
                    let _ = tx.send(Outbound::UsageLimits(Box::new(held.clone())));
                }
                for held in self.spend.values() {
                    let _ = tx.send(Outbound::UsageSpend(Box::new(held.clone())));
                }
                if let Some(pacing) = self.pacing.last() {
                    let _ = tx.send(Outbound::Pacing(Box::new(pacing.clone())));
                }
                if let Some(line) = self.figures.last() {
                    let _ = tx.send(Outbound::ClaudeAccounts(Box::new(line.clone())));
                }
                for out in self.schedules_replay() {
                    let _ = tx.send(out);
                }
                if let Some(out) = self.red_alert_replay() {
                    let _ = tx.send(out);
                }
                let alone = self.clients.0.is_empty();
                for out in self.nav_replay(Instant::now(), alone) {
                    let _ = tx.send(out);
                }
                if let Some(out) = self.processes_replay() {
                    let _ = tx.send(out);
                }
                if let Some(out) = self.place_now(remote) {
                    let _ = tx.send(out);
                }
                self.clients.0.insert(
                    client,
                    Client {
                        tx,
                        lost_since: None,
                        remote,
                        loopback,
                        stdio,
                        focus: None,
                        ticks: false,
                    },
                );
                tracing::info!("{}", session_log::connected_line(client, remote, stdio));
                self.schedule_listing(Instant::now());
            }
            HubMsg::Resumed { client, catch_up } => self.resume(client, catch_up),
            HubMsg::Line { client, line, at } => self.line(client, &line, at),
            HubMsg::Lost { client } => {
                if let Some(entry) = self.clients.0.get_mut(&client) {
                    if entry.lost_since.is_none() {
                        tracing::info!("client {client} lost: kept for the watcher grace");
                    }
                    entry.lost_since.get_or_insert_with(Instant::now);
                }
                // gone from its screen, as far as anyone can tell
                self.unfocus(client);
                self.hold_lost_within_bound();
            }
            HubMsg::Closed { client } => self.drop_client(client),
            HubMsg::Output { session: key, line } => {
                if let Some(session) = self.part_of(&key) {
                    self.output(&session, &line);
                }
            }
            HubMsg::Stderr { session: key, text } => {
                // only an instance not yet exited: a straggler holding the
                // pipe past its exit would leave a tail never taken
                let session = self.part_of(&key);
                if session.is_some() || self.ending.contains_key(&key) {
                    self.tails.push(&key, &text);
                }
                if let Some(session) = session {
                    // an agent started for another: its first words may say
                    // why it can't start
                    self.starting_stderr(&session, &text);
                    let live = &self.sessions[&session];
                    // a viewer's or editor's log lines go to the log, and
                    // only its warnings on to the watchers (070947)
                    let text = if live.kind == viewer::KIND || live.kind == editor::KIND {
                        files::viewer_stderr(&session, &text)
                    } else {
                        Some(text)
                    };
                    if let Some(text) = text {
                        self.clients
                            .send_each(&live.watchers, &Outbound::Diagnostic { session, text });
                    }
                }
            }
            HubMsg::Exited { session: key, code } => self.exited(key, code),
            HubMsg::ShellLink { session, line } => self.link_heard(&session, line),
            HubMsg::Deleted { result, reply } => self.convo_deleted(result, reply),
            HubMsg::Archived { result, reply } => self.convo_archived(result, reply),
            HubMsg::KeptMailArchived { dir, reply, moved } => {
                self.kept_mail_archived(dir, reply, moved);
            }
            HubMsg::ArchiveSwept { swept } => self.archive_swept(swept),
            HubMsg::Renamed { result, reply } => self.convo_rename_done(result, reply),
            HubMsg::Copied { made, reply } => self.copy_made(made, reply),
            HubMsg::MoveRenamed {
                session,
                code,
                result,
                location,
                cwd,
            } => self.move_renamed(&session, code, result, (location, cwd)),
            HubMsg::Switched { result, reply } => self.emergency_switched(result, reply),
            HubMsg::AccountSet { result } => self.pacing_switch_done(result),
            HubMsg::RecipientSet { result, reply } => self.recipient_set(result, reply),
            HubMsg::MicrospaceMade { result, reply } => self.microspace_made(result, reply),
            HubMsg::Pushed {
                token,
                outcome,
                about,
            } => self.pushed(&token, outcome, about),
            HubMsg::Surfaced(entry) => self.surfaced(&entry, Instant::now()),
            HubMsg::Chore { what, ok, detail } => self.audit_chore(what, ok, &detail),
            HubMsg::Processes(rows) => self.processes_changed(rows),
            HubMsg::Ignored {
                repo,
                generation,
                found,
            } => self.ignored_found(repo, generation, found),
            HubMsg::Disk { paths, rescan } => self.disk_changed(paths, rescan, Instant::now()),
            HubMsg::ReminderRan { fired, ended } => self.reminder_ran(fired, ended),
            HubMsg::Refused { remote, path } => {
                self.access_refused(&remote, &path, Instant::now());
            }
            HubMsg::Shutdown => unreachable!("run() handles it"),
        }
    }

    fn line(&mut self, client: ClientId, line: &str, at: Instant) {
        let Some(entry) = self.clients.0.get_mut(&client) else {
            return;
        };
        if entry.lost_since.take().is_some() {
            tracing::info!("client {client} back");
        }
        if line.trim().is_empty() {
            return;
        }
        match parse_request(line) {
            Ok(request) => {
                let queued = match &request {
                    Request::Start { req, .. } => Some(("start", req)),
                    Request::Attach { req, .. } => Some(("attach", req)),
                    Request::QueueStart { req, .. } => Some(("queue-start", req)),
                    _ => None,
                };
                if let Some((kind, req)) = queued {
                    let (warn, text) =
                        slow::queue_wait_line(kind, req.as_deref(), client, at.elapsed());
                    if warn {
                        tracing::warn!("{text}");
                    } else {
                        tracing::info!("{text}");
                    }
                }
                self.counts.request(slow::request_kind(line));
                self.request(client, request);
            }
            Err(error) => {
                self.counts.request("unparsed".into());
                self.clients.send(client, error);
            }
        }
    }

    /// one request: its handler sends its reply (and any broadcast) itself,
    /// or returns the error to send back
    fn request(&mut self, client: ClientId, request: Request) {
        let outcome = match request {
            Request::List { req } => {
                self.clients.send(
                    client,
                    Outbound::Sessions {
                        req,
                        sessions: self.list(),
                    },
                );
                Ok(())
            }
            Request::Ping { req } => {
                self.clients.send(client, Outbound::Pong { req });
                Ok(())
            }
            Request::WatchOutputTicks { req } => {
                self.watch_ticks(client, req);
                Ok(())
            }
            Request::Start {
                req,
                kind,
                location,
                payload,
                lift_stop,
            } => self.start(client, req, &kind, &location, &payload, lift_stop),
            Request::QueueStart {
                req,
                microspace,
                name,
                provider,
                model,
                role,
                task,
                tier,
                home,
            } => {
                self.queue_start(
                    client, req, microspace, name, provider, model, role, task, tier, home,
                );
                Ok(())
            }
            Request::Attach { req, session } => self.attach(client, req, session),
            Request::Detach { req, session } => self.detach(client, req, session),
            Request::Stop { req, session } => self.stop(client, req, session),
            Request::Input {
                req,
                session,
                payload,
            } => self.input(client, req, session, &payload),
            Request::Queue {
                req,
                session,
                text,
                append,
                rest,
            } => self.queue(client, req, session, &text, append, rest),
            Request::Unqueue { req, session, id } => self.unqueue(client, req, session, id),
            Request::Label {
                req,
                session,
                paused,
            } => self.label(client, req, session, paused),
            Request::Pause { req, session } => self.pause(client, req, session),
            Request::Unpause {
                req,
                session,
                lift_stop,
            } => self.unpause(client, req, session, lift_stop),
            Request::RestartAgent {
                req,
                session,
                lift_stop,
            } => self.restart_agent(client, req, session, lift_stop),
            Request::StopAgent { req, session } => {
                self.take_agent_down(client, req, session, Then::Stop)
            }
            Request::RedAlert { req, action, topic } => {
                self.red_alert_request(client, req, action, &topic);
                Ok(())
            }
            Request::ProcessStop {
                req,
                microspace,
                name,
            } => self.process_control(client, req, &microspace, &name, true),
            Request::ProcessStart {
                req,
                microspace,
                name,
            } => self.process_control(client, req, &microspace, &name, false),
            Request::MakeMicrospace {
                req,
                location,
                address,
            } => self.make_microspace(client, req, &location, address.as_deref()),
            Request::ListFolders { req, location } => self.list_folders(client, req, &location),
            Request::Nominate {
                req,
                location,
                conversation,
            } => self.nominate(client, req, &location, &conversation),
            Request::Relink {
                req,
                conversation,
                location,
                path,
                replace,
            } => self.relink(client, req, &conversation, &location, &path, replace),
            Request::Repair {
                req,
                conversation,
                location,
            } => self.repair(client, req, &conversation, &location),
            Request::ScratchNew { req, name } => self.scratch_new(client, req, name.as_deref()),
            Request::ScratchNoteNew { req } => self.scratch_note_new(client, req),
            Request::Share {
                req,
                port,
                token,
                place_source,
            } => self
                .share(client, req, port, &token)
                // (FXMacroscope's source, so a restarted harness knows it)
                .inspect(|_| self.place_source_set(place_source)),
            Request::Place {
                req,
                device,
                device_name,
                place,
            } => self.place_report(client, req, device, device_name, place),
            Request::PlaceSource { req, device } => self.place_source(client, req, device),
            Request::Unshare { req } => self.unshare(client, req),
            Request::McpToken {
                req,
                key,
                authorization,
                state,
            } => self.mcp_token(client, req, key, authorization, state),
            Request::Microspaces { req } => {
                let items = self.microspaces();
                self.clients.send(
                    client,
                    Outbound::Microspaces {
                        req,
                        items: items.clone(),
                    },
                );
                self.relisted(items, false);
                Ok(())
            }
            Request::ListDir {
                req,
                microspace,
                path,
                dot_files,
            } => self.list_dir(client, req, &microspace, &path, dot_files),
            Request::ConversationHistory {
                req,
                conversation,
                microspace,
                before,
                limit,
            } => self.conversation_history(
                client,
                req,
                &conversation,
                microspace.as_deref(),
                before.as_deref(),
                limit,
            ),
            Request::AddFolder { req, path } => self.add_folder(client, req, &path),
            Request::RemoveFolder { req, location } => self.remove_folder(client, req, &location),
            Request::Conversations { req, location } => {
                self.conversations(client, req, location.as_deref())
            }
            Request::Rescan { req, location } => self.rescan(client, req, &location),
            Request::NewAgentFromCopy {
                req,
                location,
                path,
            } => self.new_agent_from_copy(client, req, &location, &path),
            Request::AttachAgent {
                req,
                location,
                agent,
                path,
            } => self.attach_agent(client, req, &location, &agent, &path),
            Request::DetachAgent {
                req,
                location,
                agent,
            } => self.detach_agent(client, req, &location, &agent),
            Request::PacingSet { change } => self.pacing_set(client, change),
            Request::StopAfterTurn { agent } => self.stop_from_client(client, &agent, true),
            Request::CarryOn { agent } => self.stop_from_client(client, &agent, false),
            Request::EmergencyOn { scope } => self.emergency_request(scope, true),
            Request::EmergencyOff { scope } => self.emergency_request(scope, false),
            Request::PrepareCold => self.cold_request(client),
            Request::ReminderCancel {
                microspace,
                stamp,
                id,
            } => {
                self.reminder_cancel(&microspace, &stamp, &id);
                Ok(())
            }
            Request::ReminderEnable {
                microspace,
                stamp,
                id,
                enabled,
            } => {
                self.reminder_enable(&microspace, &stamp, &id, enabled);
                Ok(())
            }
            Request::DeleteConversation {
                req,
                location,
                conversation,
            } => self.delete_conversation(client, req, &location, &conversation),
            Request::ArchiveConversation {
                req,
                location,
                conversation,
            } => self.archive_conversation(client, req, &location, &conversation),
            Request::RenameConversation {
                req,
                location,
                conversation,
                name,
            } => self.rename_conversation(client, req, &location, &conversation, &name),
            Request::PushRegister {
                req,
                token,
                environment,
                features,
            } => self.push_register(client, req, &token, environment, features),
            Request::PushUnregister { req, token } => self.push_unregister(client, req, &token),
            Request::Focus { req, session } => self.focus(client, req, session),
            Request::Decide {
                req,
                session,
                ask,
                decision,
                choice,
            } => self.decide(client, req, session, ask, decision, choice),
            Request::Dismiss { req, session, ask } => self.dismiss(client, req, session, ask),
            Request::NavOpen { keys, .. } => {
                self.level_open(client, keys);
                Ok(())
            }
            Request::NavClose { keys, .. } => {
                self.level_close(client, &keys);
                Ok(())
            }
            Request::NavHidden { show, .. } => {
                self.level_hidden(client, show);
                Ok(())
            }
        };
        if let Err(error) = outcome {
            self.clients.send(client, error);
        }
    }

    /// a client back after a drop: each session it watches gives it
    /// `attached` (with no `req`) and its catch-up, as a late watcher gets,
    /// then the listings, the tree last sent, its open levels and the
    /// standing mail marks (unless it has already been resent all it
    /// missed): it may have missed a `mail-cleared`, so it drops its marks
    /// on a catch-up and is told them afresh (100944)
    fn resume(&mut self, client: ClientId, catch_up: bool) {
        let Some(entry) = self.clients.0.get_mut(&client) else {
            return;
        };
        if entry.lost_since.take().is_some() {
            tracing::info!("client {client} back");
        }
        if !catch_up {
            return;
        }
        let watched: Vec<SessionId> = self
            .sessions
            .iter()
            .filter(|(_, live)| live.watchers.contains(&client))
            .map(|(id, _)| id.clone())
            .collect();
        for session in watched {
            self.catch_up(client, None, &session);
        }
        self.nav_resume(client);
        self.levels_resume(client);
        for out in self.mail_marks() {
            self.clients.send(client, out);
        }
    }

    fn share(
        &mut self,
        client: ClientId,
        req: Option<String>,
        port: Option<u16>,
        token: &str,
    ) -> Handled {
        self.local_only(client, &req, "share")?;
        if token.is_empty() {
            return Err(Outbound::error(req, None, "a share needs a token"));
        }
        let Some(network) = self.network.as_mut() else {
            return Err(Outbound::error(req, None, "this harness can't share"));
        };
        match network.share(port, token) {
            Ok(port) => {
                self.write_port_file(port);
                self.clients.send(client, Outbound::Shared { req, port });
                Ok(())
            }
            Err(message) => Err(Outbound::error(req, None, message)),
        }
    }

    fn unshare(&mut self, client: ClientId, req: Option<String>) -> Handled {
        self.local_only(client, &req, "unshare")?;
        // the reply first, then what it does (as `stop` does)
        self.clients.send(client, Outbound::Unshared { req });
        self.stop_sharing();
        Ok(())
    }

    /// where the queue tool finds this macrospace's share port: one number
    /// in the macrospace's config folder, a `.local` file (git ignores it),
    /// there only while the harness shares; none when anonymous
    fn port_file(&self) -> Option<PathBuf> {
        (!self.settings.anonymous).then(|| {
            self.settings
                .root
                .join(".macrospace")
                .join(PORT_FILE)
        })
    }

    fn write_port_file(&self, port: u16) {
        let Some(file) = self.port_file() else {
            return;
        };
        // (a root with no `.macrospace` has no queue tool to tell)
        if !file.parent().is_some_and(Path::is_dir) {
            return;
        }
        if let Err(err) = std::fs::write(&file, format!("{port}\n")) {
            tracing::warn!("can't write the share port file: {}", err.kind());
        }
    }

    fn remove_port_file(&self) {
        if let Some(file) = self.port_file() {
            let _ = std::fs::remove_file(file);
        }
    }

    /// the listener off, and every remote client gone (detaching it from
    /// its sessions, under the usual rules)
    fn stop_sharing(&mut self) {
        if let Some(network) = self.network.as_mut() {
            network.unshare();
        }
        self.remove_port_file();
        let remote: Vec<ClientId> = self
            .clients
            .0
            .iter()
            .filter(|(_, entry)| entry.remote)
            .map(|(&id, _)| id)
            .collect();
        for client in remote {
            self.drop_client(client);
        }
    }

    /// the kinds this harness starts: no mover without a macrospace (the
    /// audit trail is the user's, so an anonymous harness serves it), and no
    /// `audit` without an audit log
    fn kinds(&self) -> Vec<String> {
        kinds()
            .into_iter()
            .filter(|kind| !(self.settings.anonymous && kind == mover::KIND))
            .filter(|kind| self.audit.is_on() || kind != audit::KIND)
            .collect()
    }

    /// a microspace's conversations directory: its `.microspace/convos/`,
    /// or (anonymous) a plain folder's state dir's
    fn convos(&self, location: &str, dir: &std::path::Path) -> PathBuf {
        if self.settings.anonymous && !walked::is_dir(&dir.join(".microspace")) {
            conversations::anonymous_directory(&self.settings.state_dir, location)
        } else {
            conversations::directory(dir)
        }
    }

    /// every microspace: the walk of the root, or the listed folders, each
    /// with its mail recipient
    fn microspaces(&self) -> Vec<MicrospaceInfo> {
        let walk = Instant::now();
        let mut items = if self.settings.anonymous {
            self.folders
                .iter()
                .map(|location| microspaces::folder(location))
                .collect()
        } else {
            microspaces::find(&self.settings.root, &self.settings.user_config)
        };
        self.mark_recipients(&mut items);
        // rooted at the scratch macrospace, the walk has them all already
        if !self.scratch_is_root() {
            items.extend(macroharness_spaces::scratch::items(&self.settings.scratch));
        }
        if let Some(line) = slow::walk_line(walk.elapsed(), Settings::SLOW_WALK, items.len()) {
            tracing::info!("{line}");
        }
        items
    }

    /// a location, as a session or a microspace has it, and its directory:
    /// a folder within the root, or (anonymous) a listed folder, named by
    /// its location or by any path that leads to it
    fn locate(&self, location: &str) -> Result<(String, PathBuf), String> {
        if let Some(found) = self.scratch_location(location) {
            return Ok(found);
        }
        if self.scratch_is_root() {
            return self.rooted_location(location);
        }
        if self.settings.anonymous {
            let listed = if self.folders.contains(location) {
                Some(location.to_owned())
            } else {
                microspaces::canonical_folder(location)
                    .ok()
                    .filter(|real| self.folders.contains(real))
            };
            return listed
                .map(|location| {
                    let dir = PathBuf::from(&location);
                    (location, dir)
                })
                .ok_or_else(|| format!("location {location:?} is not a listed folder"));
        }
        let normal = workdir::normalise(location).ok_or_else(|| {
            format!("location {location:?} is not a folder within the macrospace")
        })?;
        let dir = workdir::resolve(&self.settings.root, &normal);
        if let Some(link) = walked::through_link(&dir) {
            return Err(format!(
                "location {location:?} is outside the macrospace: {link}"
            ));
        }
        Ok((normal, dir))
    }

    fn anonymous_only(&self, req: &Option<String>, what: &str) -> Handled {
        if self.settings.anonymous {
            Ok(())
        } else {
            Err(Outbound::error(
                req.clone(),
                None,
                format!("{what} needs an anonymous harness (it has a macrospace)"),
            ))
        }
    }

    /// list a folder (anonymous, local only); listing one already listed
    /// is answered but changes nothing
    fn add_folder(&mut self, client: ClientId, req: Option<String>, path: &str) -> Handled {
        self.local_only(client, &req, "add-folder")?;
        self.anonymous_only(&req, "add-folder")?;
        let location = microspaces::canonical_folder(path)
            .map_err(|message| Outbound::error(req.clone(), None, message))?;
        let added = self.folders.insert(location.clone());
        self.clients
            .send(client, Outbound::FolderAdded { req, location });
        if added {
            self.microspaces_changed();
        }
        Ok(())
    }

    /// take a folder off the list (anonymous, local only), unless sessions
    /// run there
    fn remove_folder(&mut self, client: ClientId, req: Option<String>, location: &str) -> Handled {
        self.local_only(client, &req, "remove-folder")?;
        self.anonymous_only(&req, "remove-folder")?;
        let refuse = |message: String| Outbound::error(req.clone(), None, message);
        let (location, _) = self.locate(location).map_err(refuse)?;
        let running: Vec<&str> = self
            .sessions
            .iter()
            // a viewer's location is its file's folder, inside the listed one
            .filter(|(_, live)| Path::new(&live.location).starts_with(&location))
            .map(|(id, _)| id.as_str())
            .collect();
        if !running.is_empty() {
            return Err(refuse(format!(
                "{location} has sessions running ({}): stop them first",
                running.join(", ")
            )));
        }
        self.folders.remove(&location);
        self.clients
            .send(client, Outbound::FolderRemoved { req, location });
        self.microspaces_changed();
        Ok(())
    }

    /// every client is told the new list of microspaces
    fn microspaces_changed(&mut self) {
        let items = self.microspaces();
        self.relisted(items, true);
    }

    /// the microspaces, listed again: every client is told them when they
    /// differ from what it was last told (`always`: whatever it was told);
    /// the first list is only noted
    fn relisted(&mut self, items: Vec<MicrospaceInfo>, always: bool) {
        let changed = self
            .listing
            .told
            .as_ref()
            .is_some_and(|told| *told != items);
        if always || changed {
            self.clients.send_all(&Outbound::MicrospacesChanged {
                items: items.clone(),
            });
        }
        // a microspace new to the list: its schedules are read
        self.schedules_load(items.iter().map(|item| item.location.as_str()));
        self.listing.told = Some(items);
        // the tree is built from the list told (`hub::nav`)
        if always || changed {
            self.nav_changed(Instant::now());
        }
    }

    /// the next timed listing, while there are clients to tell
    fn schedule_listing(&mut self, now: Instant) {
        if self.listing.next.is_none()
            && !self.settings.relist.is_zero()
            && !self.clients.0.is_empty()
        {
            self.listing.next = Some(now + self.settings.relist);
        }
    }

    fn local_only(&self, client: ClientId, req: &Option<String>, what: &str) -> Handled {
        match self.clients.0.get(&client) {
            Some(entry) if entry.remote => Err(Outbound::error(
                req.clone(),
                None,
                format!("a remote client can't {what}"),
            )),
            _ => Ok(()),
        }
    }

    fn list(&self) -> Vec<SessionInfo> {
        self.sessions
            .iter()
            .map(|(id, live)| SessionInfo {
                session: id.clone(),
                kind: live.kind.clone(),
                location: live.location.clone(),
                watchers: live.watchers.len(),
                pid: live.instance.pid(),
                summary: self.summary_of(id, live),
            })
            .collect()
    }

    /// the session's summary: its kind's, with an agent's waiting mail
    fn summary_of(&self, id: &str, live: &Session) -> Option<Value> {
        let mut summary = live.runtime.summary();
        if let (Some(down), Some(Value::Object(fields))) = (&live.down, summary.as_mut()) {
            fields.insert("agent_ending".into(), down.then.word().into());
        }
        if live.kind == agent::KIND {
            let count = self
                .mail
                .waiting_for(id, &live.location, live.conversation.as_deref());
            if let Some(Value::Object(fields)) = summary.as_mut() {
                // before MICA's first `conversation-changed`, the one the
                // harness started it on (a restart's, a resume's, mail's):
                // a client finds the agent's row by it, and makes no
                // nameless one for a replacement it hasn't been told of yet
                if !fields.contains_key("conversation") {
                    if let Some(stamp) = Self::agent_stamp(live) {
                        fields.insert("conversation".into(), stamp.into());
                    }
                }
                if count > 0 {
                    fields.insert("mail".into(), count.into());
                }
                if !live.queue.is_empty() {
                    fields.insert("queued".into(), live.queue.to_json());
                }
                if live.pausing.is_some() {
                    fields.insert("pausing".into(), true.into());
                }
                // 081024 maha-1: so a client can leave a standing agent, as a
                // kept-awake one, out of a window close's stops
                if live.standing {
                    fields.insert("standing".into(), true.into());
                }
                // the start's folders until MICA tells its own (a new agent
                // in a subfolder shows there, not at the root first); its
                // home beats the meta's, which MICA may not have written yet
                let started_home = (!live.folder_told && !fields.contains_key("home"))
                    .then(|| {
                        live.home
                            .as_deref()
                            .and_then(microprotocol_util::workdir::normalise)
                    })
                    .flatten();
                if !live.folder_told && !fields.contains_key("cwd") {
                    if let Some(cwd) = live
                        .cwd
                        .as_deref()
                        .and_then(microprotocol_util::workdir::normalise)
                    {
                        fields.insert("cwd".into(), cwd.into());
                    }
                }
                if let Some((_, given)) = &live.agent_fields {
                    if let Value::Object(mut more) =
                        serde_json::to_value(given).expect("plain data")
                    {
                        // MICA's own word beats its meta's: the resolved tier
                        // once it has told its provider, the home once it has
                        // told its cwd (till then the meta's, or the default,
                        // stands for it)
                        if fields.contains_key("provider") {
                            more.remove("tier");
                        }
                        if fields.contains_key("home") {
                            more.remove("home");
                        }
                        // the meta's values capped as MICA's told ones are
                        // (a hand-edited meta could hold anything)
                        for (key, max) in [
                            ("tier", agent::SUMMARY_TEXT_MAX),
                            ("home", agent::SUMMARY_PATH_MAX),
                        ] {
                            let fits = more
                                .get(key)
                                .and_then(Value::as_str)
                                .is_none_or(|text| agent::fits(text, max).is_some());
                            if !fits {
                                more.remove(key);
                            }
                        }
                        fields.extend(more);
                    }
                }
                // a start's name: the package it makes, till the agent's
                // own fields hold one, which then wins; a failed start, or a
                // read that missed the just-made package, keeps it
                // (113131, 150942)
                if !fields.contains_key("package") {
                    let package = live
                        .name
                        .as_deref()
                        .and_then(|name| package_made(name, live.home.as_deref()));
                    if let Some(package) = package {
                        fields.insert("package".into(), package.into());
                    }
                }
                if let Some(home) = started_home {
                    fields.insert("home".into(), home.into());
                }
                if let Some(note) = self.placed.get(id) {
                    let placed = microprotocol::agents::SummaryFields {
                        placed: Some(note.clone()),
                        ..Default::default()
                    };
                    if let Ok(Value::Object(more)) = serde_json::to_value(placed) {
                        fields.extend(more);
                    }
                }
            }
        }
        if let (Some(shells), Some(Value::Object(fields))) = (&live.shells, summary.as_mut()) {
            let shells = serde_json::to_value(shells.summary()).expect("plain data");
            fields.insert("shells".into(), shells);
        }
        if let (Some(ask), Some(Value::Object(fields))) =
            (self.dismissed(id, summary.as_ref()), summary.as_mut())
        {
            fields.insert("dismissed".into(), ask.into());
        }
        if self.on_screen(id) {
            let fields = summary.get_or_insert_with(|| Value::Object(Default::default()));
            if let Value::Object(fields) = fields {
                fields.insert("on-screen".into(), true.into());
            }
        }
        // an idle agent whose harness line waits for a slot (`hub::pacing`)
        if self.pacing.holds(id) {
            if let Some(Value::Object(fields)) = summary.as_mut() {
                if fields.get("state").and_then(Value::as_str) == Some("idle") {
                    fields.insert("held".into(), "pace".into());
                }
            }
        }
        // a window-limited agent whose try waits for a slot (180610): the
        // queue's own hold only, never a stale `pacing.held`
        if let Some(Value::Object(fields)) = summary.as_mut() {
            if status::held_limited(fields) && self.resume_pace_held(id) {
                fields.insert("held".into(), "pace".into());
            }
        }
        // stopped after its turn, or to be (`hub::stopping`)
        if let Some(stop) = self.session_stop(id) {
            let stop = serde_json::to_value(stop).unwrap_or(Value::Null);
            let fields = summary.get_or_insert_with(|| Value::Object(Default::default()));
            if let Value::Object(fields) = fields {
                fields.insert("stop".into(), stop);
            }
        }
        Self::add_status(live, &mut summary);
        summary
    }

    /// the Level 3 state's token (`hub::status`): on an agent session's
    /// summary, from its own fields with the session's `agent_ending` and
    /// `stop`
    fn add_status(live: &Session, summary: &mut Option<Value>) {
        if live.kind != agent::KIND {
            return;
        }
        let fields = summary.get_or_insert_with(|| Value::Object(Default::default()));
        if let Value::Object(fields) = fields {
            let status = status::status_value(fields, live.restarted);
            fields.insert("status".into(), status);
        }
    }

    fn start(
        &mut self,
        client: ClientId,
        req: Option<String>,
        kind: &str,
        location: &str,
        payload: &Value,
        lift_stop: bool,
    ) -> Handled {
        // The human confirmed the start of a stopped agent (101150): started on
        // its conversation, so its held mail finds it, and the stop lifted
        // before the hub reads a line from it
        let lift = (lift_stop && kind == agent::KIND)
            .then(|| self.start_stop_key(location, payload))
            .flatten();
        // The human's confirmed start of an agent passes a Red Alert's start gate
        self.red_alert.confirmed = lift_stop && kind == agent::KIND;
        let Some(key) = lift else {
            let started = self.start_session(client, req, kind, location, payload);
            self.red_alert.confirmed = false;
            return started.map(|_| ());
        };
        let started = self.start_session_on(client, req, kind, location, payload, Some(&key.1));
        self.red_alert.confirmed = false;
        let session = started?;
        self.stop_lift_on(client, &session, &key, stopping::Confirmed::Start);
        Ok(())
    }

    /// `start`, naming the session it started, or joined
    fn start_session(
        &mut self,
        client: ClientId,
        req: Option<String>,
        kind: &str,
        location: &str,
        payload: &Value,
    ) -> Result<SessionId, Outbound> {
        self.start_session_on(client, req, kind, location, payload, None)
    }

    /// `start_session`, for an agent the harness starts on a conversation
    /// it knows (`stamp`): its first summary names it, before MICA does
    fn start_session_on(
        &mut self,
        client: ClientId,
        req: Option<String>,
        kind: &str,
        location: &str,
        payload: &Value,
        stamp: Option<&str>,
    ) -> Result<SessionId, Outbound> {
        // a terminal is a login shell on the host: a local client's alone
        // (item 204959, a share token is not a host shell)
        if kind == terminal::KIND {
            self.local_only(client, &req, "start a terminal")?;
        }
        let refuse = |message: String| Err(Outbound::error(req.clone(), None, message));
        // a Red Alert holds every start but the human's confirmed one (090533)
        if kind == agent::KIND {
            if let Some(message) = self.red_alert_gate_start(location, payload) {
                return refuse(message);
            }
        }
        let (session, location, greeting) =
            match self.spawn_session(Some(client), kind, location, payload) {
                Ok(Spawned::New {
                    session,
                    location,
                    greeting,
                }) => (session, location, greeting),
                // one mover per harness, one viewer and one editor per file: starting
                // another joins the one running
                Ok(Spawned::Running(running)) => {
                    self.join(client, req, running.clone())?;
                    return Ok(running);
                }
                Err(message) => return refuse(message),
            };
        // The human's start of an agent resets its Failed wake count
        if kind == agent::KIND {
            self.ends_by_human(&session);
            if let (Some(stamp), Some(live)) = (stamp, self.sessions.get_mut(&session)) {
                live.conversation = Some(stamp.to_owned());
            } else if let Some(id) = payload.get("conversation").and_then(Value::as_str) {
                // a client's resume: its package in its first summary (113131)
                self.learn_resumed(&session, id);
            }
        }
        // before the reply: what is started is remembered
        self.remember();
        let pid = self.sessions[&session].instance.pid();
        self.clients.send(
            client,
            Outbound::Started {
                req,
                session: session.clone(),
                kind: kind.into(),
                location,
                pid,
            },
        );
        self.announce_started(&session);
        for delivery in greeting {
            if delivery.to.includes(client) {
                let payload = delivery.payload;
                let session = session.clone();
                self.clients
                    .send(client, Outbound::Event { session, payload });
            }
        }
        Ok(session)
    }

    /// every client is told of a new session, with its first summary
    fn announce_started(&mut self, session: &str) {
        // an agent's own fields from the start, its package among them, when
        // its conversation is known (a resume's, a restart's); its first
        // output's other steps still wait for it (113131)
        let unread = |live: &Session, stamp: &str| {
            let fields = live.agent_fields.as_ref();
            live.kind == agent::KIND && fields.is_none_or(|(have, _)| have != stamp)
        };
        if let Some(stamp) = self.stamp_of(session) {
            let live = self.sessions.get(session);
            if live.is_some_and(|live| unread(live, &stamp)) {
                self.learn_fields(session, &stamp);
            }
        }
        let Some(live) = self.sessions.get(session) else {
            return;
        };
        let summary = self.summary_of(session, live);
        let out = Outbound::SessionStarted {
            session: session.into(),
            kind: live.kind.clone(),
            location: live.location.clone(),
            summary: summary.clone().map(Box::new),
        };
        self.sessions
            .get_mut(session)
            .expect("just found")
            .summary
            .summary = summary;
        self.clients.send_all(&out);
        // an editor opened on a file with agents attached: they are told
        if self.sessions[session].viewing.is_some() {
            self.editor_known(session);
        }
        self.nav_follow();
    }

    /// a new session in the registry, its instance running; `starter` is its
    /// first watcher (none: started for mail); a mover already running is
    /// given instead of a second
    /// `conversations`: one microspace's, or with no location every one's
    fn conversations(
        &mut self,
        client: ClientId,
        req: Option<String>,
        location: Option<&str>,
    ) -> Handled {
        let mut items = Vec::new();
        for location in self.listed_locations(&req, location)? {
            let Ok((_, dir)) = self.locate(&location) else {
                continue;
            };
            self.migrate_once(&location, &dir);
            let entries = conversations::list_in(&self.convos(&location, &dir));
            items.extend(self.infos_at(&location, entries));
            // a package restored or moved in since brings its reminders
            self.schedules_load([location.as_str()]);
        }
        self.clients
            .send(client, Outbound::Conversations { req, items });
        Ok(())
    }

    /// `rescan`: the microspace's packages scanned again
    /// (`conversations::rescan_in`; other listings use the last scan), answered `rescanned` with the counts,
    /// then its refreshed `conversations`, as a client asks for at an open
    fn rescan(&mut self, client: ClientId, req: Option<String>, location: &str) -> Handled {
        let location = self
            .listed_locations(&req, Some(location))?
            .pop()
            .ok_or_else(|| {
                Outbound::error(req.clone(), None, format!("{location} is not a microspace"))
            })?;
        let (_, dir) = self
            .locate(&location)
            .map_err(|message| Outbound::error(req.clone(), None, message))?;
        self.migrate_at(&location, &dir);
        let convos = self.convos(&location, &dir);
        let entries = conversations::rescan_in(&convos);
        let (agents, notices) = conversations::counts(&convos, &entries);
        // an agent whose package went to another microspace follows it
        self.moves_seen(&location, &entries);
        let items = self.infos_at(&location, entries);
        // a package restored or moved in brings its reminders
        self.schedules_load([location.as_str()]);
        self.clients.send(
            client,
            Outbound::Rescanned {
                req,
                location,
                agents,
                notices,
            },
        );
        self.clients
            .send(client, Outbound::Conversations { req: None, items });
        self.nav_follow();
        Ok(())
    }

    /// a listing of a location's store as the wire gives it
    fn infos_at(
        &self,
        location: &str,
        entries: Vec<microharness_convos::Entry>,
    ) -> Vec<ConversationInfo> {
        let infos = self.infos_read(location, entries);
        self.infos_laid(location, infos)
    }

    /// a listing of a location's store, from its entries and the disk (its
    /// config chain, each inactive agent's meta), before the hub's own state
    /// is laid over it ([`Hub::infos_laid`])
    fn infos_read(
        &self,
        location: &str,
        entries: Vec<microharness_convos::Entry>,
    ) -> Vec<ConversationInfo> {
        let running = |stamp: &str| self.session_on(location, stamp);
        let ending = |stamp: &str| self.ending_on(location, stamp);
        let located = self.locate(location).ok();
        let convos = located
            .as_ref()
            .map(|(_, dir)| self.convos(location, dir))
            .unwrap_or_default();
        // the config chain read once for the whole listing
        let starts = match &located {
            Some((_, dir)) => self.starts.at(dir),
            None => macroharness_spaces::starts::StartsIn::none(),
        };
        conversations::infos_of(&convos, entries, location, running, ending, &starts)
    }

    /// a listing read ([`Hub::infos_read`]) with what the hub holds laid
    /// over it: each agent's stop mark, mail and, inactive, status
    fn infos_laid(&self, location: &str, mut infos: Vec<ConversationInfo>) -> Vec<ConversationInfo> {
        // the stop marks, kept by (microspace, stamp), with `location` the
        // marks' key; an app reads a running agent's from its summary, so
        // this is what an inactive row has (agent-stop)
        // and, for an agent no session runs, its status: its last end and
        // its mail say it (agent-states)
        for info in &mut infos {
            info.stop = self.stop_at(location, &info.stamp).cloned();
            let mail = self.mail.waiting_for("", location, Some(&info.stamp));
            info.mail = (mail > 0).then(|| u32::try_from(mail).unwrap_or(u32::MAX));
            if info.session.is_none() {
                let status =
                    self.off_status(location, &info.stamp, info.active_elsewhere, mail);
                info.status = Some(status);
            }
        }
        infos
    }

    /// the locations a `conversations` (or `rescan`) asks for: the one
    /// named, or with none every microspace
    fn listed_locations(
        &self,
        req: &Option<String>,
        location: Option<&str>,
    ) -> Result<Vec<String>, Outbound> {
        Ok(match location {
            None => self
                .microspaces()
                .into_iter()
                .map(|found| found.location)
                .collect(),
            Some(asked) if self.settings.anonymous || asked.starts_with('/') => {
                let (location, _) = self
                    .locate(asked)
                    .map_err(|message| Outbound::error(req.clone(), None, message))?;
                vec![location]
            }
            Some(asked) => {
                let location = workdir::normalise(asked)
                    .filter(|location| {
                        walked::is_dir(
                            &workdir::resolve(&self.settings.root, location).join(".microspace"),
                        )
                    })
                    .ok_or_else(|| {
                        Outbound::error(req.clone(), None, format!("{asked} is not a microspace"))
                    })?;
                vec![location]
            }
        })
    }

    /// this harness's session on a conversation (by its stamp) in a location
    fn session_on(&self, location: &str, stamp: &str) -> Option<SessionId> {
        self.sessions
            .iter()
            .find(|(_, live)| {
                live.location == location && Self::agent_stamp(live).as_deref() == Some(stamp)
            })
            .map(|(id, _)| id.clone())
    }

    /// a folder agent's conversation stamp: MICA's announced one, else the
    /// one mail started it for
    fn agent_stamp(live: &Session) -> Option<String> {
        if live.kind != agent::KIND || live.viewing.is_some() {
            return None;
        }
        let announced = live
            .runtime
            .summary()
            .and_then(|summary| summary["conversation"].as_str().map(str::to_owned));
        announced.or_else(|| {
            live.conversation
                .as_deref()
                .map(|name| conversations::stamp(name).to_owned())
        })
    }

    /// whether an agent this harness ended is still exiting on a
    /// conversation (by its stamp) in a location: its lock is ours
    fn ending_on(&self, location: &str, stamp: &str) -> bool {
        self.ending.values().any(|ending| {
            ending
                .conversation
                .as_ref()
                .is_some_and(|(at, on)| at == location && on == stamp)
        })
    }

    fn spawn_session(
        &mut self,
        starter: Option<ClientId>,
        kind: &str,
        location: &str,
        payload: &Value,
    ) -> Result<Spawned, String> {
        let refuse = Err;
        if kind == resume::KIND {
            return self.spawn_resume(starter, location, payload);
        }
        if kind == audit::KIND {
            return self.spawn_audit(starter, location, payload);
        }
        let (mut location, dir) = self.locate(location)?;
        if !walked::is_dir(&dir) {
            return refuse(format!("location {location:?} is not a folder"));
        }
        // its old store moved to packages before any agent there starts
        self.timed("start_migrate", |hub| hub.migrate_for_start(&location, &dir));
        let mut viewing = None;
        let (launch, runtime): (_, Box<dyn Runtime>) = match kind {
            viewer::KIND | editor::KIND => {
                let kind = if kind == viewer::KIND {
                    viewer::KIND
                } else {
                    editor::KIND
                };
                let target = self.view_target(kind, &dir, payload)?;
                if let Some(running) = self.open_on(kind, &target.viewing.file) {
                    return Ok(Spawned::Running(running));
                }
                let ViewTarget {
                    viewing: open,
                    microspace_dir,
                    location: folder,
                } = target;
                let toolbox = &self.settings.toolbox;
                let level = self.settings.log_level.as_str();
                let (path, microspace) = (open.path.clone(), open.microspace.clone());
                let made: (_, Box<dyn Runtime>) = if kind == viewer::KIND {
                    (
                        viewer::launch(&microspace_dir, &path, toolbox, level),
                        Box::new(Viewer::new(path, microspace)),
                    )
                } else {
                    (
                        editor::launch(&microspace_dir, &path, toolbox, level),
                        Box::new(Editor::new(path, microspace)),
                    )
                };
                location = folder;
                viewing = Some(open);
                made
            }
            agent::KIND => {
                if let Some(message) = self.archiving_refusal(&location, &dir, payload) {
                    return refuse(message);
                }
                // a scratch microspace is a real one, in an anonymous harness too
                let anonymous =
                    self.settings.anonymous && self.scratch_microspace_of(&dir).is_none();
                let began = Instant::now();
                let made = agent::launch(&dir, payload, &self.settings.mica, anonymous);
                self.steps.record("start_launch", began.elapsed(), Settings::SLOW_STEP);
                match made {
                    Ok(launch) => {
                        // the new agent's package: found by the worker off
                        // this thread, within about a second (214230)
                        macroharness_spaces::conversations::wake_rescanner();
                        (
                            launch,
                            Box::new(Agent::new().labelled(&format!("s{}", self.next_session))),
                        )
                    }
                    Err(message) => return refuse(message),
                }
            }
            mover::KIND if self.settings.anonymous => {
                return refuse("no mover without a macrospace".into())
            }
            mover::KIND => {
                let launch = match mover::launch(
                    &self.settings.root,
                    &location,
                    payload,
                    &self.settings.macromail,
                    self.settings.log_level.as_str(),
                ) {
                    Ok(launch) => launch,
                    Err(message) => return refuse(message),
                };
                if let Some(running) = self.running(mover::KIND) {
                    return Ok(Spawned::Running(running));
                }
                (launch, Box::new(Mover::new()))
            }
            terminal::KIND => match terminal::launch(&dir, payload, &self.settings.shell) {
                Ok((launch, terminal)) => (launch, Box::new(terminal)),
                Err(message) => return refuse(message),
            },
            other => {
                return refuse(format!(
                    "unknown session kind {other:?} (this harness starts: {})",
                    kinds().join(", ")
                ))
            }
        };
        let session = format!("s{}", self.next_session);
        // an agent's `harness` line, with the fenced set as it is now (the
        // others told first, should taking it again change it); a view's
        // toolbox passed its links
        let harness = (kind == agent::KIND).then(|| {
            self.timed("start_fencing", |hub| {
                hub.fencing.refresh();
                hub.tell_fenced();
            });
            harness_line(
                self.settings.shells,
                true,
                !self.settings.anonymous,
                self.fencing.set().to_vec(),
            )
        });
        let launch = match &harness {
            Some(harness) => with_handoff(launch, harness),
            None if viewing.is_some() => self.fencing.fence(launch, &session),
            None => launch,
        };
        let events = HubMsg::events(session.clone(), self.tx.clone());
        // an agent's MICA gets a shell link, for its toolbox, which holds
        // its shells (`agent-shells`)
        let began = Instant::now();
        let spawned = if kind == agent::KIND && self.settings.shells {
            self.spawner.spawn_linked(launch, events)
        } else {
            self.spawner.spawn(launch, events).map(|instance| (instance, None))
        };
        self.steps.record("start_spawn", began.elapsed(), Settings::SLOW_STEP);
        let (mut instance, shell_link) = match spawned {
            Ok(spawned) => spawned,
            Err(message) => {
                self.fencing.forget(&session);
                self.tell_fenced();
                return refuse(message);
            }
        };
        // its lines up come to the hub as `HubMsg::ShellLink`
        let shell_link = shell_link.and_then(|link| {
            let tx = self.tx.clone();
            let tagged = session.clone();
            let relayed = link.relay(move |event| {
                let line = match event {
                    LinkEvent::Line(line) => Some(line),
                    LinkEvent::Closed => None,
                };
                let _ = tx.send(HubMsg::ShellLink {
                    session: tagged.clone(),
                    line,
                });
            });
            relayed
                .map_err(|err| {
                    tracing::error!("session {session}'s shell link didn't start: {err}");
                })
                .ok()
        });
        let shells = (kind == agent::KIND && self.settings.shells)
            .then(|| macroharness_terminal::shells::Shells::new(&dir, starter));
        if let Some(harness) = harness {
            // before anything else: MICA learns a harness reads its events
            // (the launch carried it; on stdin, it is heard as ever)
            instance.send(harness);
            // the place waits for MICA's `hello` to offer it (`hub::place`)
            if !self.settings.anonymous {
                self.pacing.offer(&session);
            }
        }
        self.next_session += 1;
        let mut runtime = runtime;
        let greeting = starter.map_or_else(Vec::new, |starter| runtime.started(starter));
        self.sessions.insert(
            session.clone(),
            Session {
                kind: kind.into(),
                location: location.clone(),
                key: session.clone(),
                watchers: starter.into_iter().collect(),
                runtime,
                instance,
                summary: Told::default(),
                by_mail: starter.is_none(),
                conversation: None,
                cwd: payload
                    .get("cwd")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                home: payload
                    .get("home")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                name: payload
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                folder_told: false,
                watcher_line: false,
                typed_at: None,
                last_line: None,
                queue: Queue::default(),
                pausing: None,
                viewing,
                editors: Vec::new(),
                shells,
                shell_link,
                no_link_noted: false,
                down: None,
                held_task: None,
                held_note: None,
                agent_fields: None,
                first_output: None,
                mail_unsent: None,
                mail_queued_at: None,
                mail_stalled_logged: false,
                restarted: false,
                standing: false,
                package_tries: Default::default(),
            },
        );
        let pid = self.sessions[&session].instance.pid();
        tracing::info!("{}", session_log::started_line(&session, kind, &location, pid));
        if kind == agent::KIND {
            self.audit_spawned(&session, payload);
        }
        // a new agent is told what is open; a new editor, every agent
        self.tell_editors();
        // a view's launch may have changed the fenced set
        self.tell_fenced();
        Ok(Spawned::New {
            session,
            location,
            greeting,
        })
    }

    /// the audit session: a window onto the harness's audit keeper (no
    /// process); one per harness, started or joined at the macrospace root,
    /// in an anonymous harness too (the log is the user's)
    fn spawn_audit(
        &mut self,
        starter: Option<ClientId>,
        location: &str,
        payload: &Value,
    ) -> Result<Spawned, String> {
        let client_id = audit::check(location, payload)?;
        if !self.audit.is_on() {
            return Err("this harness keeps no audit log".into());
        }
        if !self.audit.is_verified() {
            // no chain to serve yet: claiming one ok before a verify would mislead
            return Err("the audit log is still being read: try again shortly".into());
        }
        if let Some(starter) = starter {
            // its snapshot carries `nano_seq` when it names a client_id
            self.audit.name_client(starter, client_id);
        }
        if let Some(running) = self.running(audit::KIND) {
            return Ok(Spawned::Running(running));
        }
        let session = format!("s{}", self.next_session);
        let instance = AuditSession::start(
            &self.audit,
            HubMsg::events(session.clone(), self.tx.clone()),
        );
        self.next_session += 1;
        let mut runtime = AuditRuntime::new(self.audit.clone());
        let greeting = starter.map_or_else(Vec::new, |starter| runtime.started(starter));
        self.sessions.insert(
            session.clone(),
            Session {
                kind: audit::KIND.into(),
                mail_unsent: None,
                mail_queued_at: None,
                mail_stalled_logged: false,
                restarted: false,
                standing: false,
                package_tries: Default::default(),
                typed_at: None,
                last_line: None,
                location: audit::LOCATION.into(),
                key: session.clone(),
                watchers: starter.into_iter().collect(),
                runtime: Box::new(runtime),
                instance: Box::new(instance),
                summary: Told::default(),
                by_mail: starter.is_none(),
                conversation: None,
                cwd: None,
                home: None,
                name: None,
                first_output: None,
                folder_told: false,
                watcher_line: false,
                queue: Queue::default(),
                pausing: None,
                viewing: None,
                editors: Vec::new(),
                shells: None,
                shell_link: None,
                no_link_noted: false,
                down: None,
                held_task: None,
                held_note: None,
                agent_fields: None,
            },
        );
        Ok(Spawned::New {
            session,
            location: audit::LOCATION.into(),
            greeting,
        })
    }

    /// the resume session: the harness's own (no process, no thread), over
    /// the resume queue; one per harness, started or joined at the
    /// macrospace root
    fn spawn_resume(
        &mut self,
        starter: Option<ClientId>,
        location: &str,
        payload: &Value,
    ) -> Result<Spawned, String> {
        resume::check(location, payload)?;
        if let Some(running) = self.running(resume::KIND) {
            return Ok(Spawned::Running(running));
        }
        let session = format!("s{}", self.next_session);
        let instance = Resume::start(HubMsg::events(session.clone(), self.tx.clone()));
        self.next_session += 1;
        let mut runtime = ResumeRuntime::new(self.resuming.cell.clone());
        let greeting = starter.map_or_else(Vec::new, |starter| runtime.started(starter));
        self.sessions.insert(
            session.clone(),
            Session {
                kind: resume::KIND.into(),
                mail_unsent: None,
                mail_queued_at: None,
                mail_stalled_logged: false,
                restarted: false,
                standing: false,
                package_tries: Default::default(),
                typed_at: None,
                last_line: None,
                location: resume::LOCATION.into(),
                key: session.clone(),
                watchers: starter.into_iter().collect(),
                runtime: Box::new(runtime),
                instance: Box::new(instance),
                summary: Told::default(),
                by_mail: starter.is_none(),
                conversation: None,
                cwd: None,
                home: None,
                name: None,
                first_output: None,
                folder_told: false,
                watcher_line: false,
                queue: Queue::default(),
                pausing: None,
                viewing: None,
                editors: Vec::new(),
                shells: None,
                shell_link: None,
                no_link_noted: false,
                down: None,
                held_task: None,
                held_note: None,
                agent_fields: None,
            },
        );
        Ok(Spawned::New {
            session,
            location: resume::LOCATION.into(),
            greeting,
        })
    }

    /// the file a viewer or editor start (of `kind`) names under `dir`, and
    /// where it belongs: its microspace (refused when it is outside every
    /// one), and its folder
    fn view_target(
        &self,
        kind: &'static str,
        dir: &Path,
        payload: &Value,
    ) -> Result<ViewTarget, String> {
        let file = viewer::file(kind, dir, payload)?;
        let outside = || format!("{} is outside every microspace", file.display());
        let folder = file.parent().ok_or_else(outside)?;
        if let Some(microspace_dir) = self.scratch_microspace_of(&file) {
            return Ok(ViewTarget {
                location: folder.to_str().ok_or_else(outside)?.to_owned(),
                viewing: Viewing {
                    kind,
                    path: viewer::relative(&microspace_dir, &file).ok_or_else(outside)?,
                    microspace: microspace_dir.display().to_string(),
                    file,
                    remembered: None,
                    restarts: 0,
                    relayed: Relayed::new(),
                },
                microspace_dir,
            });
        }
        if self.settings.anonymous {
            // the listed folder holding it: the innermost, if one holds another
            let microspace = self
                .folders
                .iter()
                .filter(|listed| folder.starts_with(listed))
                .max_by_key(|listed| listed.len())
                .cloned()
                .ok_or_else(outside)?;
            let microspace_dir = PathBuf::from(&microspace);
            return Ok(ViewTarget {
                location: folder.to_str().ok_or_else(outside)?.to_owned(),
                viewing: Viewing {
                    kind,
                    path: viewer::relative(&microspace_dir, &file).ok_or_else(outside)?,
                    microspace,
                    file,
                    remembered: None,
                    restarts: 0,
                    relayed: Relayed::new(),
                },
                microspace_dir,
            });
        }
        let root = self
            .settings
            .root
            .canonicalize()
            .map_err(|err| format!("the macrospace root: {err}"))?;
        let microspace_dir = viewer::microspace_of(&root, &file).ok_or_else(outside)?;
        Ok(ViewTarget {
            location: viewer::relative(&root, folder).ok_or_else(outside)?,
            viewing: Viewing {
                kind,
                path: viewer::relative(&microspace_dir, &file).ok_or_else(outside)?,
                microspace: viewer::relative(&root, &microspace_dir).ok_or_else(outside)?,
                remembered: viewer::relative(&root, &file),
                file,
                restarts: 0,
                relayed: Relayed::new(),
            },
            microspace_dir,
        })
    }

    /// the session of `kind` (a viewer or an editor) on `file`, if there is one
    fn open_on(&self, kind: &str, file: &Path) -> Option<SessionId> {
        self.sessions
            .iter()
            .find(|(_, live)| {
                live.viewing
                    .as_ref()
                    .is_some_and(|open| open.kind == kind && open.file == file)
            })
            .map(|(id, _)| id.clone())
    }

    /// an agent's `open-file-viewer` or `open-file-editor`: a session of
    /// `kind` on the file, in that agent's microspace, with no watcher (a
    /// front end attaches when the human looks); nothing new when the file
    /// is open in one already; a viewer's with `window` (112416): every
    /// client is then told to show it alone in a new window, the new one or
    /// the one open (an editor's `window` is ignored)
    fn open_file(&mut self, agent: &str, kind: &str, payload: &Value) {
        let Some(location) = self.sessions.get(agent).map(|live| live.location.clone()) else {
            return;
        };
        let path = payload.get("path").and_then(Value::as_str).unwrap_or("");
        let window = kind == viewer::KIND
            && payload
                .get("window")
                .and_then(Value::as_bool)
                .unwrap_or(false);
        let start = serde_json::json!({ "path": path });
        match self.spawn_session(None, kind, &location, &start) {
            Ok(Spawned::New { session, .. }) => {
                self.remember();
                self.announce_started(&session);
                if window {
                    self.clients.send_all(&Outbound::ShowWindow { session });
                }
            }
            Ok(Spawned::Running(session)) => {
                if window {
                    self.clients.send_all(&Outbound::ShowWindow { session });
                }
            }
            Err(message) => {
                if let Some(live) = self.sessions.get(agent) {
                    let what = if kind == editor::KIND {
                        "an editor"
                    } else {
                        "a viewer"
                    };
                    let out = Outbound::Diagnostic {
                        session: agent.into(),
                        text: format!("can't open {what} for {path:?}: {message}"),
                    };
                    self.clients.send_each(&live.watchers, &out);
                }
            }
        }
    }

    /// the viewers and editors the macrospace remembers, opened again (as
    /// the harness starts, before any client); one that won't open is
    /// forgotten
    fn reopen_viewers(&mut self) {
        if self.settings.anonymous {
            return;
        }
        // (the start's `--check-data` refused a file that won't read; one
        // that went bad since is left, and replaced at the next save)
        match Credentials::read(&self.settings.root) {
            Ok(kept) => {
                self.devices = kept.devices.clone();
                self.kept = kept;
            }
            Err(message) => {
                tracing::warn!("the phones aren't kept: {message}");
            }
        }
        let remembered = Remembered::read(&self.settings.root).unwrap_or_else(|message| {
            // its stop marks go too (113104 part 3: said, so a lost mark
            // can be traced)
            tracing::warn!("nothing reopened, and no stop marks kept: {message}");
            Remembered::default()
        });
        let open = [
            (viewer::KIND, &remembered.viewers),
            (editor::KIND, &remembered.editors),
        ];
        for (kind, paths) in open {
            for path in paths {
                let start = serde_json::json!({ "path": path });
                match self.spawn_session(None, kind, workdir::ROOT, &start) {
                    Ok(Spawned::New { session, .. }) => self.announce_started(&session),
                    Ok(Spawned::Running(_)) => {}
                    Err(message) => {
                        tracing::warn!("can't reopen the {kind} of {path}: {message}");
                    }
                }
            }
        }
        self.remembered = remembered;
        self.stops_load();
        self.ends_load();
        self.remember();
        self.run_begin();
        // the heat read before the queue's first look, so a hot start holds it
        self.thermal_tick(Instant::now());
        self.resume_begin();
    }

    /// keep the open viewers' and editors' paths in the macrospace's state
    /// file, and the phones in its credentials file, when they differ from
    /// what each has
    fn remember(&mut self) {
        if self.settings.anonymous {
            return;
        }
        if self.devices != self.kept.devices {
            let kept = Credentials {
                devices: self.devices.clone(),
            };
            // (kept only when saved, so a failure is tried again)
            match kept.save(&self.settings.root) {
                Ok(()) => {
                    self.kept = kept;
                }
                Err(err) => {
                    tracing::warn!("can't keep the phones: {}", err.kind());
                }
            }
        }
        let open = |kind: &str| -> Vec<String> {
            self.sessions
                .values()
                .filter_map(|live| live.viewing.as_ref())
                .filter(|open| open.kind == kind)
                .filter_map(|open| open.remembered.clone())
                .collect()
        };
        let remembered = Remembered {
            viewers: open(viewer::KIND),
            editors: open(editor::KIND),
            agents: self.remembered.agents.clone(),
            stops: self.stops_remembered(),
            ends: self.ends_remembered(),
            alive: self.remembered.alive.clone(),
        };
        self.store(remembered);
    }

    /// save the remembered state, when it differs from what the state file
    /// has
    fn store(&mut self, remembered: Remembered) {
        if self.settings.anonymous || remembered == self.remembered {
            return;
        }
        // fewer stop marks than the file held: a trace, should another
        // harness's save have overwritten them
        let held = Remembered::read(&self.settings.root).map_or(0, |file| file.stops.len());
        if let Some(line) = stopping::stops_shrink_line(held, remembered.stops.len()) {
            tracing::warn!("{line}");
        }
        if let Err(err) = remembered.save(&self.settings.root) {
            tracing::error!("can't remember the open viewers, editors and agents: {err}");
        }
        self.remembered = remembered;
    }

    /// each agent is told the files of its microspace open in editors
    /// (`editors`), when they differ from what it was last told (at first,
    /// none)
    fn tell_editors(&mut self) {
        let mut open: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for live in self.sessions.values() {
            if let Some(edited) = live
                .viewing
                .as_ref()
                .filter(|open| open.kind == editor::KIND)
            {
                open.entry(edited.microspace.clone())
                    .or_default()
                    .insert(edited.path.clone());
            }
        }
        for live in self.sessions.values_mut() {
            if live.kind != agent::KIND {
                continue;
            }
            let paths: Vec<String> = open
                .get(&live.location)
                .map(|paths| paths.iter().cloned().collect())
                .unwrap_or_default();
            if paths == live.editors {
                continue;
            }
            let line = microprotocol::ui_events::Request::Editors {
                paths: paths.clone(),
            };
            live.instance
                .send(serde_json::to_string(&line).expect("an editors line is JSON"));
            live.editors = paths;
        }
    }

    /// a `start` that found its session running already (the mover, a
    /// file's viewer or editor): the client joins it, and is told so even when it is
    /// watching it already, so it can reveal it (and, an editor, its role)
    fn join(&mut self, client: ClientId, req: Option<String>, session: SessionId) -> Handled {
        let watching = self
            .sessions
            .get(&session)
            .is_some_and(|live| live.stays() && live.watchers.contains(&client));
        if watching {
            self.catch_up(client, req, &session);
            return Ok(());
        }
        self.attach(client, req, session)
    }

    /// the running session of `kind`, if there is one (the first, by id)
    fn running(&self, kind: &str) -> Option<SessionId> {
        self.sessions
            .iter()
            .find(|(_, live)| live.kind == kind)
            .map(|(id, _)| id.clone())
    }

    fn attach(&mut self, client: ClientId, req: Option<String>, session: SessionId) -> Handled {
        let Some(live) = self.sessions.get_mut(&session) else {
            return Err(no_session(req, &session));
        };
        if !live.watchers.insert(client) {
            // the app matches this refusal's text ("already attached to SESSION"), so a
            // refused auto-attach of its own session makes no failed row; keep it as is
            tracing::warn!(
                "attach of client {client} to {session} (req {}) refused: already attached",
                req.as_deref().unwrap_or("-")
            );
            return Err(Outbound::error(
                req,
                Some(&session),
                format!("already attached to {session}"),
            ));
        }
        if live.viewing.is_some() {
            tracing::info!(
                "viewer {session}: client {client} attached, {} watching",
                live.watchers.len()
            );
        }
        self.catch_up(client, req, &session);
        Ok(())
    }

    /// `attached`, then the session's catch-up, to a watcher of it
    fn catch_up(&mut self, client: ClientId, req: Option<String>, session: &str) {
        let Some(live) = self.sessions.get_mut(session) else {
            return;
        };
        self.clients.send(
            client,
            Outbound::Attached {
                req,
                session: session.into(),
                kind: live.kind.clone(),
                location: live.location.clone(),
            },
        );
        let mut catchup = live.runtime.attached(client);
        if let Some(shells) = live.shells.as_mut() {
            catchup.to_watcher.extend(shells.catch_up(client));
        }
        for payload in catchup.to_watcher {
            self.clients.send(
                client,
                Outbound::Event {
                    session: session.into(),
                    payload,
                },
            );
        }
        for line in catchup.to_instance {
            live.instance.send(line);
        }
    }

    fn detach(&mut self, client: ClientId, req: Option<String>, session: SessionId) -> Handled {
        let Some(live) = self.sessions.get_mut(&session) else {
            return Err(no_session(req, &session));
        };
        let Some(told) = live.leave(client) else {
            return Err(not_attached(req, &session));
        };
        self.tell(&session, told);
        let live = &self.sessions[&session];
        if live.viewing.is_some() {
            tracing::info!(
                "viewer {session}: client {client} detached, {} watching",
                live.watchers.len()
            );
        }
        // a viewer, an editor, a standing agent or a kept-awake one stays:
        // only a `stop`, an exit, an idle end or the harness stopping closes it
        let last = live.watchers.is_empty() && !live.outlives_watchers();
        live.log_runs_on(&session, client);
        self.clients.send(
            client,
            Outbound::Detached {
                req,
                session: session.clone(),
            },
        );
        if last {
            self.end(&session, EndReason::LastWatcherLeft);
        } else {
            self.refresh(&session);
        }
        Ok(())
    }

    fn stop(&mut self, client: ClientId, req: Option<String>, session: SessionId) -> Handled {
        if !self.sessions.contains_key(&session) {
            return Err(no_session(req, &session));
        }
        // 093430: names who asked, so a viewer's `ended (Stopped)` line has a cause
        tracing::info!("{session}: stop asked by client {client}");
        self.clients.send(
            client,
            Outbound::Stopped {
                req,
                session: session.clone(),
            },
        );
        self.end(&session, EndReason::Stopped);
        Ok(())
    }

    /// the one request with no reply unless it is refused
    fn input(
        &mut self,
        client: ClientId,
        req: Option<String>,
        session: SessionId,
        payload: &Value,
    ) -> Handled {
        let Some(live) = self.sessions.get_mut(&session) else {
            return Err(no_session(req, &session));
        };
        if !live.watchers.contains(&client) {
            return Err(not_attached(req, &session));
        }
        if live.kind == terminal::KIND
            && payload.get("type").and_then(Value::as_str) == Some("input")
        {
            // a terminal's keys reach a login shell on the host (item 204959)
            self.local_only(client, &req, "type into a terminal")?;
        }
        let live = self.sessions.get_mut(&session).expect("just found");
        if live.kind == resume::KIND {
            live.runtime
                .input(client, payload)
                .map_err(|message| Outbound::error(req, Some(&session), message))?;
            self.resume_request(payload);
            return Ok(());
        }
        if live.kind == audit::KIND
            && payload.get("type").and_then(Value::as_str) == Some("audit-notified")
        {
            // the hub knows the sessions, asks and mail a report names
            self.audit_notified(client, &session, payload);
            return Ok(());
        }
        if live.kind == audit::KIND
            && payload.get("type").and_then(Value::as_str) == Some("audit-nano")
        {
            // the hub knows whether its sender is remote
            self.audit_nano(client, &session, payload);
            return Ok(());
        }
        // shells first
        if let Some(handled) = self.shells_input(client, req.clone(), &session, payload) {
            return handled;
        }
        // The human's `/red-alert` line is the hub's, whoever it was typed to (090533)
        if live_is_agent(self.sessions.get(&session))
            && payload.get("type").and_then(Value::as_str) == Some("line")
            && payload.get("origin").is_none()
            && payload
                .get("text")
                .and_then(Value::as_str)
                .is_some_and(|text| self.red_alert_take(client, text))
        {
            return Ok(());
        }
        let live = self.sessions.get_mut(&session).expect("just found");
        if live.viewing.is_some() && agent::is_agent_input(payload) {
            return Err(Outbound::error(
                req,
                Some(&session),
                "a file's view runs no agent: send it to its agent's session",
            ));
        }
        self.pause_interrupted(&session, payload);
        self.mail_interrupted(&session, payload);
        let live = self.sessions.get_mut(&session).expect("just found");
        if let (Some(down), None) = (&live.down, &live.viewing) {
            return Err(Outbound::error(req, Some(&session), down.refusal()));
        }
        let asked = Self::audit_asked(live.runtime.as_ref());
        let forward = live
            .runtime
            .input(client, payload)
            .map_err(|message| Outbound::error(req, Some(&session), message))?;
        if payload.get("type").and_then(Value::as_str) == Some("line") {
            live.watcher_line = true;
            live.typed_at = Some((self.pacing.clock)());
        }
        let delivers = live.kind == mover::KIND
            && payload.get("type").and_then(Value::as_str) == Some("collect-deliver");
        let gate = forward.resolved.as_ref().map(|(gate, _)| gate.clone());
        if gate.is_some() {
            self.answering(client, &session);
        }
        self.forward(&session, forward);
        // The human's line answering the agent's `prompt` gate lifts its stop
        // (the phone's message intent); a refused reply returned above
        if gate.as_deref() == Some("prompt")
            && payload.get("type").and_then(Value::as_str) == Some("line")
        {
            self.stop_typed(&session, client, "The human typed a line to it");
        }
        self.audit_answered(&session, client, asked, gate.as_deref(), payload);
        if delivers {
            // the mail that waits unhandled is nudged now (000032)
            self.mail_deliver_asked();
        }
        Ok(())
    }

    /// lines for a session's watchers
    fn tell(&mut self, session: &str, deliveries: Vec<Delivery>) {
        let Some(live) = self.sessions.get(session) else {
            return;
        };
        for delivery in deliveries {
            let out = Outbound::Event {
                session: session.into(),
                payload: delivery.payload,
            };
            self.clients.send_route(&live.watchers, &delivery.to, &out);
        }
    }

    /// what an input became: the line to the instance, the gate it resolved,
    /// and lines for watchers
    fn forward(&mut self, session: &str, forward: Forward) {
        let now = (self.pacing.clock)();
        let Some(live) = self.sessions.get_mut(session) else {
            return;
        };
        if let Some(line) = forward.line {
            live.last_line = Some((line_source(&line, live.watcher_line), now));
            live.instance.send(line);
        }
        if let Some((gate, to)) = forward.resolved {
            let out = Outbound::GateResolved {
                session: session.into(),
                gate,
            };
            self.clients.send_route(&live.watchers, &to, &out);
        }
        for delivery in forward.deliveries {
            let out = Outbound::Event {
                session: session.into(),
                payload: delivery.payload,
            };
            self.clients.send_route(&live.watchers, &delivery.to, &out);
        }
        self.refresh(session);
    }

    /// a core reported the account's usage figures: kept, and told to every
    /// client, unless they are another account's (`hub::accounts`) or the
    /// held set of that source is newer
    fn usage_arrived(&mut self, payload: &Value) {
        let Ok(figures) = serde_json::from_value::<UsageLimits>(payload.clone()) else {
            return;
        };
        self.account_watch(Instant::now());
        if !self.account_current(&figures.source, figures.account.as_deref()) {
            return;
        }
        let held = self.usage.get(&figures.source);
        if held.is_some_and(|held| !figures.supersedes(held)) {
            return;
        }
        self.usage.insert(figures.source.clone(), figures.clone());
        self.clients
            .send_all(&Outbound::UsageLimits(Box::new(figures)));
        self.figures_update();
        self.quota_check();
        self.pacing_switch_check();
        self.pacing_compute();
        self.pacing_grant();
    }

    /// a core reported the account's extra-usage spend (mitp
    /// `docs/usage-limits.md`, "The extra-usage spend"): kept, and told to
    /// every client, unless it is another account's (`hub::accounts`) or the
    /// held one of that source is newer (a tie goes to the later arrival);
    /// never recorded
    fn spend_arrived(&mut self, payload: &Value) {
        let Ok(spend) = serde_json::from_value::<UsageSpend>(payload.clone()) else {
            return;
        };
        self.account_watch(Instant::now());
        if !self.account_current(&spend.source, spend.account.as_deref()) {
            return;
        }
        let held = self.spend.get(&spend.source);
        if held.is_some_and(|held| !spend.supersedes(held)) {
            return;
        }
        self.spend.insert(spend.source.clone(), spend.clone());
        self.clients
            .send_all(&Outbound::UsageSpend(Box::new(spend)));
        self.figures_update();
        self.pacing_compute();
        self.pacing_grant();
    }

    fn output(&mut self, session: &str, line: &str) {
        let Some(live) = self.sessions.get_mut(session) else {
            return;
        };
        if line.trim().is_empty() {
            return;
        }
        let Ok(payload) = serde_json::from_str::<Value>(line) else {
            // stdout carries protocol only; anything else is shown, not relayed
            let out = Outbound::Diagnostic {
                session: session.into(),
                text: line.into(),
            };
            return self.clients.send_each(&live.watchers, &out);
        };
        if let Some(viewing) = live.viewing.as_mut() {
            let kind = payload.get("type").and_then(Value::as_str).unwrap_or("?");
            let seq = payload.get("seq").map_or_else(|| "-".into(), ToString::to_string);
            viewing.relayed.frames += 1;
            viewing.relayed.total += 1;
            viewing.relayed.last_seq.clone_from(&seq);
            tracing::debug!("viewer {session}: frame {kind} seq {seq}");
        }
        let live_is_agent = live.kind == agent::KIND;
        if live_is_agent && self.settings.mail_prompts {
            self.mail_watch(session, &payload);
        }
        if live_is_agent && payload.get("type").and_then(Value::as_str) == Some("cwd-changed") {
            if let Some(live) = self.sessions.get_mut(session) {
                live.folder_told = true;
            }
        }
        // what its processes fence, before its shells start (`hub::fencing`)
        if live_is_agent && payload.get("type").and_then(Value::as_str) == Some("hello") {
            self.fenced_hello(session, &payload);
        }
        if live_is_agent && self.shells_take(session, &payload) {
            return;
        }
        // agents starting agents: the harness answers; no client sees it
        if live_is_agent && self.agents_take(session, &payload) {
            return;
        }
        // a MICA's `set-pacing`: the harness answers; no client sees it
        if live_is_agent && self.pacing_take(session, &payload) {
            return;
        }
        // a MICA's `stop-after-turn` or `carry-on`: the harness answers
        if live_is_agent && self.stops_take(session, &payload) {
            return;
        }
        // a MICA's `prompt-schedule` or `prompt-cancel`: the harness answers
        if live_is_agent && self.schedules_take(session, &payload) {
            return;
        }
        // a MICA's `mcp-token-wanted`, `mcp-login` or `mcp-logout`: to the
        // stdio client alone, never relayed (`hub::mcp_tokens`)
        if live_is_agent && self.mcp_take(session, &payload) {
            return;
        }
        // a MICA that takes a place is given it as it says hello
        if live_is_agent {
            self.place_hello(session, &payload);
            self.run_hello(session, &payload);
            self.stop_pending_hello(session, &payload);
            self.command_hello(session, &payload);
            self.mail_hello(session, &payload);
        }
        // a rename asked of the agent: the harness answers its requester
        if live_is_agent && self.renames_take(session, &payload) {
            return;
        }
        // its `hello` says whether it compacts before a cold event; its answer to that is
        // the harness's (a client's request is acted on, never an agent's line)
        if live_is_agent && self.cold_take(session, &payload) {
            return;
        }
        // a MICA's switch of other agents: the harness answers it
        if live_is_agent && self.emergency_take(session, &payload) {
            return;
        }
        // a MICA's command for other agents: the harness answers it; only an
        // agent's own session gets here, so the asker is always the session
        if live_is_agent && self.command_take(session, &payload) {
            return;
        }
        // a MICA's agent line, or a request it may not make: answered here
        if live_is_agent && self.agent_lines_take(session, &payload) {
            return;
        }
        // a `worker` line from a MICA before v7.15.0: only shells are
        // workers now, so it is dropped
        if live_is_agent && payload.get("type").and_then(Value::as_str) == Some("worker") {
            return;
        }
        let event = payload.get("type").and_then(Value::as_str);
        // the agent's meta, for its summary: never relayed
        if live_is_agent && event == Some("meta-changed") {
            return self.meta_changed(session, &payload);
        }
        // an attached agent's frame for its file's editor: never relayed
        if live_is_agent && event == Some("view-input") {
            return self.view_input(session, &payload);
        }
        // an attached agent moved its file: the views follow
        if live_is_agent && event == Some("file-moved") {
            return self.moved_itself(session, &payload);
        }
        if live_is_agent && event == Some("conversation-changed") {
            // the agent's package exists now: the worker scans for it (214230)
            macroharness_spaces::conversations::wake_rescanner();
        }
        let renamed = (live_is_agent && event == Some("conversation-changed"))
            .then(|| self.rename_seen(session, &payload))
            .flatten();
        if live_is_agent {
            self.output_seen(session, &payload);
        }
        let Some(live) = self.sessions.get_mut(session) else {
            return;
        };
        // a MICA's new hello after a `/restart`: it knows no editor yet
        let reexecuted = event == Some("hello") && live.runtime.restarting();
        let outcome = live.runtime.output(payload.clone());
        // an editor's frames for the conversation: its file's agents'
        let mut frames = Vec::new();
        for delivery in outcome.deliveries {
            if live.kind == editor::KIND && delivery.to.includes(CONVERSATION) {
                frames.push(delivery.payload.clone());
            }
            let out = Outbound::Event {
                session: session.into(),
                payload: delivery.payload,
            };
            self.clients.send_route(&live.watchers, &delivery.to, &out);
        }
        for line in outcome.to_instance {
            live.instance.send(line);
        }
        if !frames.is_empty() {
            self.view_events(session, &frames);
        }
        if reexecuted {
            // the new MICA is told the open editors afresh
            if let Some(live) = self.sessions.get_mut(session) {
                live.editors.clear();
            }
            self.tell_editors();
            self.editor_known(session);
        }
        if let Some([location, stamp, old, new]) = renamed {
            self.convo_renamed(&location, &stamp, &old, &new);
        }
        self.mail_output(session, &payload);
        if event == Some("editor-saved") {
            self.editor_saved(session, &payload);
        }
        if live_is_agent && event == Some("usage-limits") {
            self.usage_arrived(&payload);
        }
        if live_is_agent && event == Some("usage-spend") {
            self.spend_arrived(&payload);
        }
        if live_is_agent && event == Some("limit") {
            self.limit_seen(session, &payload);
        }
        if live_is_agent && event == Some("open-file-viewer") {
            self.open_file(session, viewer::KIND, &payload);
        }
        if live_is_agent && event == Some("open-file-editor") {
            self.open_file(session, editor::KIND, &payload);
        }
        if live_is_agent && event == Some("conversation-deleted") {
            // MICA's last line: it exits now, and its session goes with it;
            // its mail is routed again, with the conversation gone from disk
            self.end(session, EndReason::ConversationDeleted);
            if self.settings.mail_prompts {
                self.reroute();
            }
            return;
        }
        if live_is_agent && event == Some("restart-requested") {
            // a stop the agent was given beats its own restart: its exit ends
            // the session Stopped, as the stop said
            let stopping = self
                .sessions
                .get(session)
                .and_then(|live| live.down.as_ref())
                .is_some_and(|down| down.then == Then::Stop);
            if stopping {
                return;
            }
            // MICA's last line: it exits now, and the harness relaunches it
            // once it has gone (`agent_exited`), so its toolbox has stopped
            // its shells before the new one starts them (122005); killed
            // after the stop timeout. `mid_turn` absent is false
            let mid_turn = payload
                .get("mid_turn")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let timeout = self.settings.stop_timeout;
            if let Some(live) = self.sessions.get_mut(session) {
                // a restart the human asked for already stands
                if live.down.is_none() {
                    let mut down = Down::new(Then::Restart, timeout);
                    down.asked = Some(mid_turn);
                    live.down = Some(down);
                }
            }
            self.refresh(session);
            return;
        }
        if live_is_agent && event == Some("switch-requested") {
            // MICA's last line: it exits now, and the agent it names starts
            // in its place (`hub::switching`)
            return self.switch_requested(session, &payload);
        }
        if live_is_agent {
            self.agent_output(session);
        }
        self.pause_output(session, &payload);
        self.stop_seen(session);
        self.stop_pending_sync(session);
        self.submit_if_idle(session);
        self.refresh(session);
        self.pacing_seen(session);
    }

    /// an agent's MICA asked to restart (`restart-requested`) and is exiting:
    /// a new agent session starts on the same conversation, in the same
    /// folder, with the same watchers, and the old one ends as `restarting`,
    /// naming it; without one (it didn't start), the old one just ends
    ///
    /// `exited`: the old MICA's exit when it is already seen (a front end's
    /// `restart-agent` waits for it, so the two never hold the conversation
    /// at once), with its code; `session-ended` follows `session-ending` at
    /// once then
    ///
    /// A restart MICA asked for mid-turn (`mid_turn`, MICA's own word)
    /// counts as a cut, and the new session gets
    /// the carry-on line, unless it is in a crash loop; the human's own
    /// restart from a front end is neither; either way, the lines he
    /// queued for the old one go to the new one
    fn restart(&mut self, session: &str, exited: Option<Option<i32>>, mid_turn: bool) {
        let place = self.moved_place(session);
        self.restart_to(session, exited, mid_turn, place);
    }

    /// `restart`, in `place` (a location and a cwd from its root) when the
    /// agent's package moved there (`hub::moving`), else where it was
    fn restart_to(
        &mut self,
        session: &str,
        exited: Option<Option<i32>>,
        mid_turn: bool,
        place: Option<(String, String)>,
    ) {
        let Some(old) = self.sessions.get(session) else {
            return;
        };
        let from = starting::microspace_of(old);
        let (location, cwd) = match place {
            Some((location, cwd)) => (location, Some(cwd)),
            None => (old.location.clone(), old.cwd.clone()),
        };
        let watchers = old.watchers.clone();
        let by_mail = old.by_mail;
        let held_task = old.held_task.clone();
        let mut held_note = old.held_note.clone();
        let cut = mid_turn;
        let book_stamp = resuming::stamp_of(old);
        let stamp = old
            .runtime
            .summary()
            .and_then(|summary| summary["conversation"].as_str().map(str::to_owned))
            .or_else(|| old.conversation.clone());
        let mut payload = serde_json::Map::new();
        if let Some(stamp) = &stamp {
            payload.insert("conversation".into(), stamp.as_str().into());
        }
        if let Some(cwd) = &cwd {
            payload.insert("cwd".into(), cwd.as_str().into());
        }
        // a stop goes with an agent that moved, before its lines can go
        if let Some(stamp) = self.stamp_of(session) {
            self.stop_moved(&from, &location, &stamp);
        }
        let started = self.spawn_session(None, agent::KIND, &location, &Value::Object(payload));
        let Ok(Spawned::New { session: new, .. }) = started else {
            self.end_with(session, EndReason::Restarting, None, exited);
            return;
        };
        if cut {
            let carry_on = book_stamp
                .as_deref()
                .is_none_or(|stamp| self.restart_cut(&location, stamp));
            if !carry_on {
                // a crash loop: not even the last session's unsent carry-on
                held_note.take_if(|note| note == resuming::CARRY_ON);
            } else if held_note.is_none() {
                held_note = Some(resuming::CARRY_ON.to_owned());
            }
        }
        // The human's lines and the reminders' runs go on with the new session (a run left behind
        // would never fire again: 005252)
        let (carried, runs) = self
            .sessions
            .get_mut(session)
            .map(|old| (old.queue.take(Source::Watcher), old.queue.take(Source::Schedule)))
            .unwrap_or_default();
        let live = self.sessions.get_mut(&new).expect("just spawned");
        live.watchers = watchers.clone();
        live.by_mail = by_mail;
        live.held_task = held_task;
        live.held_note = held_note;
        live.conversation = stamp;
        live.restarted = true;
        for entry in carried {
            live.queue
                .push_line(Source::Watcher, entry.client, &entry.text, entry.rest);
        }
        for entry in runs {
            if let Some(reminder) = &entry.schedule {
                live.queue.push_schedule(reminder, &entry.text);
                let note = format!("reminder: {reminder} carried from {session} to {new}");
                macroharness_sessions::trace::note(&new, &note);
            } else if let Some(reminder) = &entry.call {
                live.queue.replace_call_result(reminder, &entry.text);
                let note = format!("reminder: {reminder}'s call result carried from {session} to {new}");
                macroharness_sessions::trace::note(&new, &note);
            }
        }
        // a start not yet up goes on with the new session
        self.starting_moved(session, &new);
        self.emergency_moved(session, &new);
        self.command_moved(session, &new);
        self.move_carried(session, &new);
        self.audit_restarted(session, &new);
        self.remember();
        self.announce_started(&new);
        self.end_with(session, EndReason::Restarting, Some(new.clone()), exited);
        for client in watchers {
            self.catch_up(client, None, &new);
        }
        if self.settings.mail_prompts {
            self.reroute();
        }
    }

    /// tell every client the session's summary, if it changed: now, or once
    /// the interval since the last is up (the latest, then)
    fn refresh(&mut self, session: &str) {
        let interval = self.settings.summary_interval;
        let Some(live) = self.sessions.get(session) else {
            return;
        };
        let current = self.summary_of(session, live);
        // an ask beginning or ending is told to the phones at once, never
        // held back with the summary
        self.track_ask(session, current.as_ref());
        let live = self.sessions.get_mut(session).expect("just found");
        if current == live.summary.summary {
            live.summary.due = None;
            return;
        }
        let now = Instant::now();
        if let Some(at) = live.summary.at.filter(|&at| now < at + interval) {
            live.summary.due = Some(at + interval);
            return;
        }
        // a star or a move changes the tree, read again; mail, a shell or a
        // terminal's `cwd` changes it from what the hub holds; a turn
        // starting, or an agent's `cwd`, does not (153920)
        let change = nav::nav_change(
            live.kind == agent::KIND,
            live.summary.summary.as_ref(),
            current.as_ref(),
        );
        live.summary = Told {
            summary: current.clone(),
            at: Some(now),
            due: None,
        };
        if let Some(summary) = current {
            self.clients.send_all(&Outbound::SessionUpdated {
                session: session.into(),
                summary,
            });
        }
        match change {
            nav::NavChange::Read => self.nav_follow(),
            nav::NavChange::Shown => self.nav_shown(),
            nav::NavChange::None => {}
        }
    }

    /// the session ends for everyone: told now, its instance ended behind
    fn end(&mut self, session: &str, reason: EndReason) {
        self.end_by(session, reason, None);
    }

    /// `end`, naming the session that takes its place (a restart)
    fn end_by(&mut self, session: &str, reason: EndReason, replaced_by: Option<SessionId>) {
        self.end_with(session, reason, replaced_by, None);
    }

    /// `end_by`, for an instance whose exit has been seen (`exited`, with its
    /// code): there is nothing to close or wait for, and `session-ended`
    /// goes out straight after `session-ending`
    fn end_with(
        &mut self,
        session: &str,
        reason: EndReason,
        replaced_by: Option<SessionId>,
        exited: Option<Option<i32>>,
    ) {
        self.audit_ending(session, reason, exited);
        self.move_dropped(session);
        self.placed.remove(session);
        let Some(mut live) = self.sessions.remove(session) else {
            return;
        };
        let key = live.key.clone();
        if let Some(viewing) = &live.viewing {
            tracing::info!(
                "viewer {session}: ended ({reason:?}), {} frames relayed, last seq {}, {} watching",
                viewing.relayed.total,
                viewing.relayed.last_seq,
                live.watchers.len()
            );
            let (kind, file) = (viewing.kind, viewing.file.clone());
            let talked = !self.agents_on(&viewing.microspace, &viewing.path).is_empty();
            self.note_closing(&key, kind, &file, talked);
        }
        let conversation = Self::agent_stamp(&live).map(|stamp| (live.location.clone(), stamp));
        self.scratch_agent_closing(&key, &live, reason);
        self.book_gone(&live, reason, exited.flatten());
        self.stop_gone(&live, reason);
        self.ends_gone(session, &live, reason);
        self.mail_session_gone(session, &live, reason);
        self.schedules_session_gone(&live, reason);
        self.renames_gone(session);
        self.cold_gone(session);
        self.emergency_gone(session, &live, exited.is_some());
        self.command_gone(session);
        self.place_session_gone(session);
        self.run_session_gone(session);
        self.stop_pending_gone(session);
        self.mcp_session_gone(session);
        self.pacing_gone(session);
        if exited.is_none() {
            let wait = self.stop_wait(&live, reason);
            let winding = Self::at_work(&live);
            for line in live.runtime.closing() {
                live.instance.send(line);
            }
            live.instance.close();
            self.ending.insert(
                live.key,
                Ending {
                    instance: live.instance,
                    reason,
                    kill_at: Instant::now() + wait,
                    killed: false,
                    winding,
                    session: Some(session.into()),
                    replaced_by: replaced_by.clone(),
                    conversation,
                },
            );
        }
        // a viewer or editor closed is forgotten; one the harness stops
        // with is kept
        if reason != EndReason::Shutdown {
            self.remember();
            self.tell_editors();
        }
        self.clients.send_all(&Outbound::SessionEnding {
            session: session.into(),
            reason,
            replaced_by: replaced_by.clone(),
        });
        self.nav_follow();
        // the phones' badges, but not as the harness stops: the phone tidies
        // its notifications as it opens
        self.limits_gone(session, reason == EndReason::Shutdown);
        if reason != EndReason::Shutdown {
            self.ask_ended(session);
        } else if let Some(asking) = self.asks.remove(session) {
            // its trail is closed all the same: the next harness asks anew,
            // under a key of its own
            self.audit_ask_ended(session, &asking);
        }
        if let Some(code) = exited {
            self.clients.send_all(&Outbound::SessionEnded {
                session: session.into(),
                reason,
                code,
                replaced_by,
            });
            self.convo_gone(&key);
            self.adopt_gone(&key);
            self.note_gone(&key);
            self.scratch_agent_gone(&key);
        }
        // mail held while it exited goes again, now its end is told
        if reason != EndReason::Shutdown {
            self.mail_released(session);
        }
        // the archive a stopped agent's end was waiting for
        self.archive_after_session(session, reason, exited.is_some());
    }

    /// an instance has exited, its process group with it (`key`, as it was
    /// spawned): its session is gone, whether it was ending or exited by
    /// itself
    fn exited(&mut self, key: String, code: Option<i32>) {
        let tail = self.tails.take(&key);
        // a process, or an agent's MICA, no longer fences (`hub::fencing`)
        self.fencing.forget(&key);
        self.tell_fenced();
        if let Some(ending) = self.ending.remove(&key) {
            let why = session_log::reason_name(ending.reason);
            tracing::info!("{}", session_log::ended_line(&key, &why, code));
            self.emergency_exited(&key);
            if let Some(session) = ending.session {
                self.clients.send_all(&Outbound::SessionEnded {
                    session,
                    reason: ending.reason,
                    code,
                    replaced_by: ending.replaced_by,
                });
            }
            self.convo_gone(&key);
            self.adopt_gone(&key);
            self.note_gone(&key);
            self.scratch_agent_gone(&key);
            // its row's status: no longer ending
            self.nav_follow();
            return;
        }
        let Some(session) = self.part_of(&key) else {
            return;
        };
        let live = &self.sessions[&session];
        if live.down.is_some() && live.viewing.is_none() {
            // a front end's stop or restart: the old MICA is gone, its
            // session ends or a new one takes its place
            let line = session_log::ended_line(&key, "taken down by a front end", code);
            tracing::info!("{line}");
            return self.agent_exited(&session, code);
        }
        match session_log::crash_line(&key, &live.kind, &live.location, code, &tail) {
            Some(line) => tracing::error!("{line}"),
            None => tracing::info!("{}", session_log::ended_line(&key, "by itself", code)),
        }
        // an agent started for another, gone before it was up: the start failed
        self.starting_failed(&session, code);
        self.resume_failed(&session, code);
        self.audit_ending(&session, EndReason::Exited, Some(code));
        self.placed.remove(&session);
        let live = self.sessions.remove(&session).expect("just found");
        self.book_gone(&live, EndReason::Exited, code);
        self.ends_exited(&session, &live, code);
        self.mail_session_gone(&session, &live, EndReason::Exited);
        self.schedules_session_gone(&live, EndReason::Exited);
        self.renames_gone(&session);
        self.cold_gone(&session);
        self.emergency_gone(&session, &live, true);
        self.command_gone(&session);
        self.place_session_gone(&session);
        self.run_session_gone(&session);
        self.stop_pending_gone(&session);
        self.mcp_session_gone(&session);
        self.pacing_gone(&session);
        self.remember();
        self.tell_editors();
        self.limits_gone(&session, false);
        self.ask_ended(&session);
        self.clients.send_all(&Outbound::SessionEnded {
            session,
            reason: EndReason::Exited,
            code,
            replaced_by: None,
        });
        self.nav_follow();
    }

    /// the session whose own instance (an agent's MICA, a terminal's
    /// shell, a viewer's or an editor's process) `key` names now (`None`:
    /// one that is ending, or gone)
    fn part_of(&self, key: &str) -> Option<SessionId> {
        let session = key.split('+').next()?;
        let live = self.sessions.get(session)?;
        (live.key == key).then(|| session.into())
    }

    /// how long a session's instance has to exit after its input closes: at
    /// a shutdown, an agent that is not idle gets the longer shutdown wait, to
    /// wind its turn down and close its record
    fn stop_wait(&self, live: &Session, reason: EndReason) -> Duration {
        if reason == EndReason::Shutdown && Self::at_work(live) {
            self.settings
                .stop_timeout
                .max(self.settings.shutdown_timeout)
        } else {
            self.settings.stop_timeout
        }
    }

    /// an agent with a turn running, or stopped at a gate in one
    fn at_work(live: &Session) -> bool {
        live.runtime
            .summary()
            .and_then(|summary| summary["state"].as_str().map(str::to_owned))
            .is_some_and(|state| matches!(state.as_str(), "working" | "approval" | "waiting"))
    }

    /// an instance that is replaced or stopped: its input closes, and it is
    /// killed if it outlasts the stop timeout; its exit announces nothing
    fn retire(&mut self, key: String, mut instance: Box<dyn Instance>, reason: EndReason) {
        instance.close();
        self.ending.insert(
            key,
            Ending {
                instance,
                reason,
                kill_at: Instant::now() + self.settings.stop_timeout,
                killed: false,
                winding: false,
                session: None,
                replaced_by: None,
                conversation: None,
            },
        );
    }

    /// a client gone: it detaches from every session it watched
    fn drop_client(&mut self, client: ClientId) {
        self.unfocus(client);
        self.place_client_gone(client);
        self.levels_drop(client);
        if self.clients.0.remove(&client).is_none() {
            return;
        }
        tracing::info!("client {client} gone");
        let watched: Vec<(SessionId, Vec<Delivery>)> = self
            .sessions
            .iter_mut()
            .filter_map(|(id, live)| live.leave(client).map(|told| (id.clone(), told)))
            .collect();
        for (session, told) in watched {
            self.tell(&session, told);
            let live = &self.sessions[&session];
            if live.watchers.is_empty() && !live.outlives_watchers() {
                self.end(&session, EndReason::LastWatcherLeft);
            } else {
                live.log_runs_on(&session, client);
                self.refresh(&session);
            }
        }
    }

    /// past `max_lost` lost clients, the ones lost longest go now, not at
    /// the end of their grace: each holds its sessions, and over the
    /// network its log
    fn hold_lost_within_bound(&mut self) {
        let mut lost: Vec<(Instant, ClientId)> = self
            .clients
            .0
            .iter()
            .filter_map(|(&id, entry)| entry.lost_since.map(|since| (since, id)))
            .collect();
        let Some(excess) = lost.len().checked_sub(self.settings.max_lost) else {
            return;
        };
        lost.sort_unstable();
        for (_, client) in lost.into_iter().take(excess) {
            self.drop_client(client);
        }
    }

    /// clients past their grace period go; instances past their stop timeout are killed
    fn reap(&mut self, now: Instant) {
        let grace = self.settings.grace;
        let gone: Vec<ClientId> = self
            .clients
            .0
            .iter()
            .filter(|(_, entry)| entry.lost_since.is_some_and(|since| now >= since + grace))
            .map(|(&id, _)| id)
            .collect();
        // timed, so a slow `reap` names its child (065150: the pass's steps
        // that were not timed hid the cost)
        self.timed("drop_lost_clients", |hub| {
            for client in gone {
                hub.drop_client(client);
            }
        });
        self.timed("kill_ending", |hub| {
            for ending in hub
                .ending
                .values_mut()
                .filter(|ending| !ending.killed && now >= ending.kill_at)
            {
                ending.instance.kill();
                ending.killed = true;
            }
        });
        self.timed("kill_overdue_agents", |hub| hub.kill_overdue_agents(now));
        // the other harnesses' records, read again (`hub::fencing`)
        self.timed("fencing_poll", |hub| {
            hub.fencing.poll(now);
            hub.tell_fenced();
        });
        if self.listing.next.is_some_and(|at| now >= at) {
            self.listing.next = None;
            let items = self.timed("relist_walk", |hub| hub.microspaces());
            self.relisted(items, false);
            // from the walk's end, not `now` (taken before it): a slow walk
            // still leaves the hub a whole `relist` before the next (063938)
            self.schedule_listing(Instant::now());
        }
        self.timed("summary_due", |hub| {
            let due: Vec<SessionId> = hub
                .sessions
                .iter()
                .filter(|(_, live)| live.summary.due.is_some_and(|due| now >= due))
                .map(|(id, _)| id.clone())
                .collect();
            for session in due {
                hub.refresh(&session);
            }
        });
        if self.lock_check.is_some_and(|at| now >= at) {
            self.timed("recheck_locks", |hub| hub.recheck_locks());
        }
        self.timed("mail_wake", |hub| hub.mail_wake(now));
        self.timed("mail_watchdog", |hub| hub.mail_watchdog(now));
        self.timed("mail_stalled", |hub| hub.mail_stalled(now));
        self.timed("runtimes_due", |hub| hub.runtimes_due(now));
        self.timed("viewers_summary", |hub| hub.viewers_summary(now));
        if self.follow_at.is_some_and(|at| now >= at) {
            self.follow_at = None;
            let grace = self.settings.vanish_grace;
            self.timed("follow_files", |hub| hub.follow_files(now, grace));
        }
        if self.follow_at.is_none() && !self.settings.follow.is_zero() {
            self.follow_at = Some(now + self.settings.follow);
        }
        self.timed("starting_due", |hub| hub.starting_due(now));
        self.timed("book_sync", |hub| hub.book_sync());
        self.timed("run_sync", |hub| hub.run_sync());
        self.timed("account_watch", |hub| hub.account_watch(now));
        // before the queue: a change of the hold pumps it
        self.timed("thermal_tick", |hub| hub.thermal_tick(now));
        self.timed("keepawake_tick", |hub| hub.keepawake_tick(now));
        self.timed("resume_tick", |hub| hub.resume_tick(now));
        self.timed("pacing_tick", |hub| hub.pacing_tick(now));
        self.timed("red_alert_tick", |hub| hub.red_alert_tick(now));
        self.timed("stops_tick", |hub| hub.stops_tick(now));
        self.timed("alive_tick", |hub| hub.alive_tick(now));
        self.timed("ticks_due", |hub| hub.ticks_due(now));
        self.timed("reminders_due", |hub| hub.reminders_due(now));
        if self.sweeping.at.is_some_and(|at| now >= at) {
            self.timed("sweep_tmp", |hub| hub.sweep_tmp(now));
        }
        self.timed("auto_archive_due", |hub| hub.auto_archive_due(now));
        self.timed("schedules_tick", |hub| hub.schedules_tick());
        self.timed("cap_tick", |hub| hub.cap_tick(now));
    }

    /// every `relist` (none when zero), with a client or not, the agent cap
    /// and the mail wait are read from the config again, so an edit takes
    /// effect without a relaunch; a config that doesn't load keeps the last
    fn cap_tick(&mut self, now: Instant) {
        if self.settings.relist.is_zero() {
            return;
        }
        let Some(at) = self.cap_check else {
            self.cap_check = Some(now + self.settings.relist);
            return;
        };
        if now < at {
            return;
        }
        self.cap_check = Some(now + self.settings.relist);
        let root = (!self.settings.anonymous).then_some(self.settings.root.as_path());
        let Ok(config) = macroharness_spaces::config::load_for(&self.settings.user_config, root)
        else {
            return;
        };
        let cap = config
            .agents_per_microspace
            .unwrap_or(macroharness_spaces::agents::DEFAULT_CAP);
        if cap != self.settings.agent_cap {
            tracing::info!("the agent cap is now {cap}");
            self.settings.agent_cap = cap;
        }
        let keep = config.keep_awake.unwrap_or(true);
        if keep != self.settings.keep_awake {
            tracing::info!("keep-awake is now {}", if keep { "on" } else { "off" });
            self.settings.keep_awake = keep;
        }
        if self.settings.mail_settle_from(&config) {
            let timing = &self.settings.mail_timing;
            tracing::info!(
                "the mail wait is now {:?}, low at most {:?}, by address {:?}",
                timing.settle,
                timing.low_max,
                timing.settle_by
            );
        }
    }

    /// the earliest deadline of all
    fn next_deadline(&self) -> Option<Instant> {
        self.all_deadlines().min()
    }

    fn all_deadlines(&self) -> impl Iterator<Item = Instant> + '_ {
        let grace = self.settings.grace;
        let lost = self
            .clients
            .0
            .values()
            .filter_map(move |entry| entry.lost_since.map(|since| since + grace));
        let kills = self
            .ending
            .values()
            .filter(|ending| !ending.killed)
            .map(|ending| ending.kill_at);
        let downs = self
            .sessions
            .values()
            .filter_map(|live| live.down.as_ref())
            .filter(|down| !down.killed)
            .map(|down| down.kill_at);
        let summaries = self.sessions.values().filter_map(|live| live.summary.due);
        let viewers = self
            .sessions
            .values()
            .filter_map(|live| live.viewing.as_ref().map(|viewing| viewing.relayed.due));
        // a queued mail nudge's stall line (`mail_stalled`, 145316); only a session it
        // would log for, so a past deadline can't spin the loop
        let stalls = self
            .sessions
            .values()
            .filter(|live| self.mail_stall_pending(live))
            .filter_map(|live| live.mail_queued_at.map(|at| at + mail::MAIL_STALLED));
        lost.chain(kills)
            .chain(stalls)
            .chain(viewers)
            .chain(downs)
            .chain(summaries)
            .chain(self.lock_check)
            .chain(self.cap_check)
            .chain(self.fencing.due())
            .chain(self.cold_deadline())
            .chain(self.mail.nudges.values().filter_map(|nudge| nudge.wake))
            .chain(self.mail.stale_wake(&self.settings.mail_timing))
            .chain(self.mail.urgent_wake())
            .chain(self.red_alert_due())
            .chain(self.listing.next)
            .chain(self.follow_at)
            .chain(self.nav.due)
            .chain(self.watch.due)
            .chain(self.sweeping.at)
            .chain(self.auto_archive.deadline())
            .chain(self.starting_deadline())
            .chain(self.account_deadline())
            .chain(self.resume_deadline())
            .chain(self.pacing.deadline())
            .chain(self.thermal.deadline())
            .chain(self.keepawake_deadline())
            .chain(self.stops_deadline())
            .chain(self.alive_deadline())
            .chain(self.idle_deadline())
            .chain(self.notifying.deadline())
            .chain(self.surfacing.deadline())
            .chain(self.place.deadline())
            .chain(self.ticks.deadline())
            .chain(self.reminders_deadline())
            .chain(self.schedules_deadline())
            .chain(
                self.sessions
                    .values()
                    .filter_map(|live| live.runtime.deadline()),
            )
    }

    /// each viewer's or editor's summary line, every ten minutes (070947)
    fn viewers_summary(&mut self, now: Instant) {
        for (session, live) in &mut self.sessions {
            let Some(viewing) = live.viewing.as_mut() else {
                continue;
            };
            if now < viewing.relayed.due {
                continue;
            }
            tracing::info!(
                "viewer {session}: {} frames relayed in the last {} s, last seq {}, {} watching",
                viewing.relayed.frames,
                VIEWER_SUMMARY.as_secs(),
                viewing.relayed.last_seq,
                live.watchers.len()
            );
            viewing.relayed.frames = 0;
            viewing.relayed.due = now + VIEWER_SUMMARY;
        }
    }

    /// what the clock makes due in each session's runtime (an agent's gate,
    /// given to a watcher whose replay is late)
    fn runtimes_due(&mut self, now: Instant) {
        let due: Vec<(SessionId, Vec<Delivery>)> = self
            .sessions
            .iter_mut()
            .map(|(id, live)| (id.clone(), live.runtime.due(now)))
            .filter(|(_, deliveries)| !deliveries.is_empty())
            .collect();
        for (session, deliveries) in due {
            self.tell(&session, deliveries);
            self.refresh(&session);
        }
    }

    /// every session ends; returns once every instance has exited, killing
    /// what outlasts the stop timeout
    fn shut_down(&mut self) {
        // (an idle deadline long past would keep the waits below at zero)
        self.idle_since = None;
        // the declared processes stop beside the sessions
        self.processes_stopping();
        // and the call reminders' runs: due again at the next start
        self.schedules_stopping();
        // the `audit-notified` reports dropped this minute are counted now
        self.notified_tick(Instant::now() + Duration::from_secs(60));
        // and the refusals gathering, and the crashes held
        self.surfacing_tick(Instant::now() + self.settings.gather);
        // (the book and the queue stay as the relaunch finds them, but for
        // the late stops the quit itself made)
        self.undo_late_stops(Instant::now());
        self.resuming.frozen = true;
        if let Some(network) = self.network.as_mut() {
            network.unshare();
        }
        self.remove_port_file();
        // (a quit detaches every pane before it closes the input: an agent
        // at work that was ended that way has the longer wait too)
        let longer = Instant::now()
            + self
                .settings
                .stop_timeout
                .max(self.settings.shutdown_timeout);
        for ending in self.ending.values_mut() {
            if ending.winding && !ending.killed && ending.kill_at < longer {
                ending.kill_at = longer;
            }
        }
        // the quit note to each agent at work, and `quit_at`, which freezes
        // the run file's `live` before the sessions end
        self.run_quit();
        let sessions: Vec<SessionId> = self.sessions.keys().cloned().collect();
        for session in sessions {
            self.end(&session, EndReason::Shutdown);
        }
        // a killed process is gone at once, but its exit still has to be read
        let give_up = Instant::now()
            + self
                .settings
                .stop_timeout
                .max(self.settings.shutdown_timeout)
            + Duration::from_secs(5);
        while !self.ending.is_empty() {
            let now = Instant::now();
            if now >= give_up {
                break;
            }
            let wait = self
                .next_deadline()
                .unwrap_or(give_up)
                .min(give_up)
                .saturating_duration_since(now);
            match self.next_message(wait) {
                Ok(HubMsg::Exited { session, code }) => self.exited(session, code),
                Ok(_) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            self.reap(Instant::now());
        }
        // one still here was given up on (its kill refused): it gets no
        // `session-ended`, which would claim it gone; the harness exiting
        // is the last word on it
        // (and the declared processes are gone, their stops audited)
        self.processes_stop();
        // the audit entries of the ends above are written before the exit
        if self.audit.is_on() && !self.audit.flush(Duration::from_secs(2)) {
            tracing::error!("the audit log's last entries may not be written");
        }
    }
}

/// a request handled (its replies sent), or the error to send back
type Handled = Result<(), Outbound>;

/// what `spawn_session` made
enum Spawned {
    New {
        session: SessionId,
        location: String,
        /// lines for the starter, after `started`
        greeting: Vec<Delivery>,
    },
    /// the session running already (the mover, a file's viewer or editor)
    Running(SessionId),
}

/// where a line sent to MICA came from, for the log: the harness's own
/// lines (a command another agent sent: `command`, it names `by`; a task;
/// else `harness`), a watcher's, or what the queue sends otherwise (mail, a
/// schedule); a request that is not a line is named by its type
pub(crate) fn line_source(line: &str, watcher_line: bool) -> String {
    let Ok(value) = serde_json::from_str::<Value>(line) else {
        return "unknown".to_owned();
    };
    let kind = value.get("type").and_then(Value::as_str).unwrap_or("unknown");
    if kind != "line" {
        return kind.to_owned();
    }
    match value.get("origin").and_then(Value::as_str) {
        Some(microprotocol::ui_events::ORIGIN_AGENT) => "task".to_owned(),
        Some(microprotocol::ui_events::ORIGIN_HARNESS) if value.get("by").is_some() => {
            "command".to_owned()
        }
        Some(microprotocol::ui_events::ORIGIN_HARNESS) => "harness".to_owned(),
        _ if watcher_line => "watcher".to_owned(),
        _ => "mail or schedule".to_owned(),
    }
}

fn no_session(req: Option<String>, session: &str) -> Outbound {
    Outbound::error(req, Some(session), format!("no session {session}"))
}

fn not_attached(req: Option<String>, session: &str) -> Outbound {
    Outbound::error(req, Some(session), format!("not attached to {session}"))
}

mod account_figures;
mod accounts;
mod adopt;
mod agent_lines;
mod archive;
mod archive_line;
mod attaching;
mod auditing;
mod auto_archive;
mod browse;
mod cold;
mod command;
mod counts;
mod delete;
mod emergency;
mod ends;
mod fencing;
mod files;
mod first_mail;
mod idle;
mod idle_end;
mod keepawake;
mod lifetime;
mod limits;
mod mail;
mod make;
mod mcp_tokens;
mod migrating;
mod following;
mod moving;
mod levels;
mod link_rows;
mod nano;
mod nav;
mod notified;
mod pacing;
mod red_alert;
mod pause;
mod priority;
mod place;
mod processes;
mod push;
mod reminder_runs;
mod rename;
mod repairing;
mod restart;
mod resuming;
pub use keepawake::Battery;
pub use resuming::Gauge;
mod run_notes;
mod schedules;
mod scratch;
mod scratch_agents;
mod session_log;
mod shells;
mod shells_import;
mod slow;
mod starting;
mod status;
mod stop_pending;
mod stopping;
mod surfacing;
mod sweep;
mod switching;
#[cfg(test)]
mod tests;
mod thermal;
mod ticks;
mod watch;
