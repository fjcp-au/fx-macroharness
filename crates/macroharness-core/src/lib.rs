//! fx-macroharness's hub: the process behind each fx-macroscope window, running its sessions and
//! serving them to every watcher.
//!
//! The hub (`hub`: the session registry, its watchers and the fan-out, on one thread) is this
//! crate's own code. Everything it is built from lives in a crate below it, and is named by its
//! own crate's path (the crates and their dependencies are in docs/crate-boundaries.md):
//!
//! - `macroharness-process`: instances as processes, each in its own process group, and `pty` (a
//!   terminal's shell as an instance, on a PTY)
//! - `macroharness-push`: phone notifications through APNs (the tokens, the key, the sender)
//! - `macroharness-wire`: `wire` (the harness's own protocol, docs/protocol.md), `kind` (what a
//!   session kind gives the hub) and `host` (the Mac it runs on, as `hello` names it)
//! - `macroharness-terminal`: `terminal` (a shell on a PTY, and its emulator) and `shells` (a
//!   folder session's shells: the agent's toolbox's, relayed over the shell link, and the
//!   human's `$` lines in them)
//! - `macroharness-sessions`: `agent` (MICA), `mover` (`fx-macromail run`), `audit` (the audit trail, served with no process), `viewer` (a file, read
//!   by the toolbox's open-file-viewer process) and `editor` (a file's text, held by the toolbox's
//!   open-file-editor process; the writer's role)
//! - `macroharness-spaces`: `config` (the macrospace config, config v2, and its layers), `sweep`,
//!   `microspaces` (finding them under the root), `make` (making a folder a microspace),
//!   `scratch` (the list, moving one out, the Trash), `conversations` (as MICA leaves them on
//!   disk), `files` (file conversations: each one's `about`, the microspace's `files.toml`),
//!   `browse` and `convo_delete`
//! - `macroharness-prompts`: `idle` (the on-idle queue, lines for an agent's next `prompt`) and
//!   `mail` (mail prompting's state and rules: routing, the marks)
//!
//! `net` (sharing over HTTP) and `stdio` (the link to macroscope) sit above the hub, in
//! `macroharness-links`.

pub mod check_data;
pub mod hub;
pub mod wall_instant;
