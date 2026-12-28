# Headless shared harness: design

A harness that runs on a far Mac with no macroscope window, stays up when a link drops, and serves the HTTP client protocol on loopback, so macs reaches it over an `ssh -L` tunnel. It is the far half of remote editing (and remote agents, terminals and viewers) as arch chose it: [remote-editing-findings.md](remote-editing-findings.md), "Decision".

- **Status:** steps 1 to 3 (`--listen`, `--status` and `--stop`; `--detach`; `--idle-exit`) released in 1.109.0, and this document is their reference (written 2026-11-19 against maha v1.108.0 and approved by arch the same day; what they do is also in protocol.md, "Headless"); the macroscope steps are not built, and what is still marked "Proposed" below (the stdio harness's notice, the `headless` feature) is not built either; since 1.152.0 the files are in `$(user-state)/macroharness/headless/` rather than `macroharness/` itself, so a sandbox can deny the token's directory alone (protocol.md, "Headless", has the files)
- **Where step 1 differs from what the design proposed:** the key's hash is FNV-1a (64-bit; no sha2 in the workspace); `started` is Unix seconds (no date library); the foreground `--listen` also prints the state line on stdout, for whoever started it; the signals are `sigaction` handlers feeding a pipe, not `sigwait` (so no blocked mask reaches the programs it starts); a stdio harness is refused (exit 3), not warned; there is no `Settings.listen`
- **Where steps 2 and 3 differ:** `--detach` starts the child with stdout null, not the log, so the token (in the state line it prints) is never logged; only stderr goes to the log; the child is started with `setsid` in `pre_exec`, not `fork`; a child that exits 3 (a second `--detach` won the race) is answered with that holder's line; `--idle-exit` counts as work any client in the hub's client map (so a lost client, within its grace), an agent session mid-turn and a terminal with a command running
- **Marked as such:** what I read in code is stated flat; what I propose is under "Proposed" or says so; what I infer is marked "inferred"
- **Scope:** the far Mac only; macOS, because mito's editor and viewer need it (kqueue, `sandbox-exec`)


## What exists today, and what is in the way

- **The lifetime is stdin's:** `stdio::serve` makes the one client of the hub from stdin and stdout and calls `shutdown()` when stdin closes or stdout breaks; `hub.run()` then ends every session. No headless entry exists
- **The listener is a stdio client's to switch on:** `share {port?, token}` binds `[::]:PORT` (else `0.0.0.0`), every interface, on a token macs chose and keeps in the Keychain; `unshare` turns it off. The harness keeps nothing on disk
- **The listener serves a full client:** a remote client starts, attaches, detaches, stops and sends input for every kind (agent, audit, mover, resume, terminal, viewer, editor), under the same rules as a local one; the stream carries a numbered resume log (4 MiB) and a 15 s keep-alive, and a dropped stream is a silent drop kept for `--watcher-grace` (default two hours)
- **Only four requests are local-only** (`local_only` in the hub): `share`, `unshare`, `add-folder` and `remove-folder`; and the last two are refused anyway by a harness that has a macrospace. So a headless harness for a macrospace root loses no request a remote client could want
- **What stays up with no client:** an agent session ends when its last watcher leaves (a drop counts after the grace); a viewer or editor session stays open with no watcher, and the next harness opens each again at its start; a mail-started agent session runs until stopped. So a drop shorter than the grace costs nothing, and a harness that outlives its clients keeps these
- **What is missing:** a way to start the harness with the listener on and no stdio client; a loopback-only bind; a token the harness makes; a place to say where it listens; a single-instance rule; a way to stop it, and a way for it to end when no one needs it


## Starting it

One flag turns the headless mode on, in the existing style of the command line (flags, like `--check-data`, which is also a mode); no subcommands.

| Flag                  | Meaning                                                                                                                                              |
| --------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------- |
| `--listen`            | serve headless: no stdin and stdout protocol, the HTTP listener on loopback; in the foreground, logging to stderr; exits on SIGTERM or SIGINT        |
| `--port N`            | with `--listen`: the loopback port (default: a free one the system picks, written to the state file)                                                 |
| `--detach`            | with `--listen`: if none runs for this macrospace root, start one in the background and return; either way, print its state line (below) and exit 0  |
| `--idle-exit SECONDS` | with `--listen`: exit after this long with nothing to serve (default 1800; 0: never); config key `idle-exit` in `[macroharness]`                     |
| `--status`            | print the state line of the harness running for the root (exit 0), or exit 1 when none runs                                                          |
| `--stop`              | stop the harness running for the root, and wait for it to be gone (exit 0 when it is, or when none ran; 1 when it would not stop within the timeout) |

- **Everything else is as today:** `--root`, `--mica`, `--toolbox`, `--shell`, `--watcher-grace`, `--stop-timeout`, `--tmp-sweep`, the config files and the data check at the start all apply; a `--listen` harness reads the same `macrospace.toml` chain
- **No `--anonymous` in the first step:** `add-folder` and `remove-folder` are local-only, so a headless anonymous harness would have a fixed folder list (its `--folder`s). Decided: leave it out until someone needs it; the far macrospace is the use case
- **The state line** is one JSON line, the same text the state file holds (below), printed by `--detach` and `--status` on stdout, and nothing else on stdout

**Daemonising: the harness does it itself, once, with `--detach`; no `nohup`, no launchd needed.**

- **Why not left to `nohup`:** an `ssh host fx-macroharness --listen &` has to keep ssh's stdio open or lose the process to the end of the session, and the client must then poll for the state. `--detach` makes the one `ssh` call that starts it also the one that finds it
- **How:** `--detach` takes the single-instance lock (below); if it is held, it prints the state line of the holder and exits 0. If not, it re-executes itself with `--listen` (minus `--detach`) in a new session (`setsid`, through `libc`, which the workspace already uses), with stdin from `/dev/null` and stdout and stderr to the log, then waits (up to about ten seconds) for the child's state file to appear with the child's pid, and prints it. If the child exits first, `--detach` prints its last log lines on stderr and exits 1. No `fork` in a threaded process
- **launchd stays an option, not a need:** a plist running `fx-macroharness --listen --idle-exit 0` in the foreground works as is (launchd's `KeepAlive` would restart an idling-out harness, hence `0`); documented, not built
- **Every launcher drains stderr, or sends it to a file or `/dev/null`:** the harness writes each log line to stderr too, in the thread that logs, so a pipe nobody reads stalls it once full (065052)
- **The log:** `$(user-state)/macroharness/<key>.log`, appended; a harness that starts with a log over 1 MiB starts a new one (one old copy kept, `.log.1`). No rotation while running in the first step

**How an `ssh host ...` call starts one or finds one running:**

- `ssh -T host 'fx-macroharness --listen --detach --root /path/to/macrospace'`: idempotent; the same call does for the first start and for every reconnect, and prints the state line either way
- **PATH on the far Mac:** a non-interactive ssh command has the system PATH, not the user's; macs's existing remote launch wraps the command in `"$SHELL" -l -i -c`, and the same wrapper is proposed here (macs's part, below)
- **The flags a client may pass** are the harness's own; the client passes only `--root` (and `--idle-exit` if it wants another)


## Discovery

**A state file, read over ssh or printed by `--detach`; the client reads the one line and needs nothing else.**

- **Where:** `$(user-state)/macroharness/<key>.json` (`locations::state_dir()` is `~/.local/state/fx-agents/`), where `<key>` is the first 16 hex digits of the SHA-256 of the macrospace root's canonical path (a readable `root` is inside). Beside it: `<key>.lock` and `<key>.log`
- **Permissions:** the directory `0700`, the files `0600`, set at creation and checked (and fixed, or refused with a message) at each start; the file is written to a temp file in the directory and renamed, so a reader never sees half of it
- **Contents:** `{"format":"fx-macroharness-listen","version":1,"pid":4242,"port":51234,"token":"<64 hex digits>","root":"/path","started":"2026-11-19T09:00:00+11:00","harness":"1.108.0","protocol":1,"host":{"id":"...","name":"..."}}`; a field is added, never changed, and a reader skips what it does not know (as the wire's own rule)
- **When it is written:** after the listener is bound, before the harness serves anything else, and removed on a clean exit; a state file with no lock held on it is stale (a crash) and is ignored and overwritten, never trusted
- **`host`:** the same value as `hello.host`, so a client can name the Mac before it connects (inferred as useful: macs groups windows by Mac)
- **A client that needs the line again** (after a link drop, for instance) runs `ssh host 'fx-macroharness --status --root ...'`, or just `--listen --detach` again, which starts a new one if the old one idled out. The second is the one to use: it never fails for "not running"


## Binding, and the token

- **Loopback only:** the headless listener binds `127.0.0.1` (not `[::]`, not `0.0.0.0`; IPv6 `::1` as well is optional, and sshd's forward connects to the name it is given, so the client uses `127.0.0.1` explicitly). `Network::share` today takes a port and a token and binds every interface; it gains a bind choice (all, or loopback), and `share` from a stdio client keeps binding all, as the phone's pairing needs
- **A headless hub makes its own listener:** with no stdio client to send `share`, the entry code calls the `Network` directly before `hub.run()` (a `Hub` method, or a `Settings` field `listen: Option<Listen>` the hub acts on at the start); the four local-only requests are then simply never sent by anyone, since every client is remote
- **The token is made by the harness:** 32 bytes from the OS (`getentropy`, or `/dev/urandom`), as 64 hex digits, new at each start; it is in the state file (`0600`) and goes to the client only over ssh
- **Reuse of the phone's auth:** the same code and the same wire rule: `Authorization: Bearer TOKEN`, compared in constant time, `401` without it; the listener's `State.token` is the same field. What is not reused is the phone's token itself: macs chose that one, keeps it in the Keychain, and shares it with a phone; the far harness's token is its own, so a lost phone does not open the far Mac, and a far harness's token is never in macs's Keychain (it holds it in memory for the window's life)
- **No rotation while running:** the token lives as long as the harness; `--stop` then `--listen --detach` makes a new one. A client that must change it, stops the harness (which drops every client, as `unshare` does)
- **TLS:** none; the hop is loopback on the far Mac and the tunnel's own ssh encryption, so the phone's "TLS is for later" is not in the way here


## Lifetime

- **Starts:** by `--listen` (foreground), or `--listen --detach`
- **Ends** when any of these happens:
  - **SIGTERM or SIGINT:** the harness shuts down as stdin closing does: every session ends (`EndReason::Shutdown`), the listener closes, the state file is removed, the lock is released; `--stop` sends SIGTERM to the pid in the state file (after checking the lock is held by that pid) and waits for the lock to go, up to `--stop-timeout` plus a few seconds, then reports (it never sends SIGKILL; the human decides)
  - **Idle:** with no client and nothing running for `--idle-exit` seconds, it shuts down the same way
  - **A fatal error:** the listener fails, or the state directory can't be written at the start: it exits non-zero with the message on stderr (and in the log)
- **Idle means** (checked by the hub, on the timer it already has for the grace):
  - no client, connected or lost within its grace (`--watcher-grace`, two hours by default: a link that dropped keeps the harness up for it); and
  - no agent session mid-turn, and no terminal session with a command running (`running`); a viewer or editor session open with no watcher does not count, since the next harness opens each again; the mover and the audit sessions do not count
  - the idle timer starts at the last moment either was true
  - **Deliberate:** an idle harness ends its mail-started agent sessions too, and no mail is prompted while no harness runs. That is the trade for not holding a far Mac's memory for ever; `--idle-exit 0` keeps it up
- **Stopping from the client:** `ssh host 'fx-macroharness --stop --root ...'`. There is no `shutdown` request on the wire: a remote client can't stop a harness that other clients use, and the one who can reach ssh can send SIGTERM anyway. Inferred: if macs wants "stop the far harness" in its UI, it runs `--stop` over ssh
- **Signals are new code:** the harness has no signal handling today; `libc` is in the workspace, so a small thread over `sigwait` (or `sigaction` setting a flag a thread watches) calls `HubHandle::shutdown()`; the choice is the step's

**Two of them:**

- **The same macrospace root:** the lock is `flock(LOCK_EX | LOCK_NB)` on `<key>.lock`, held for the harness's life and released by the system when it dies (so a stale state file is harmless and a recycled pid can't fool it). A second `--listen` in the foreground exits 3 naming the holder's pid and port; a second `--listen --detach` prints the holder's state line and exits 0
- **Different roots:** independent harnesses, each with its own port and token; one tunnel (or one ssh with several `-L`s) per harness is the client's to decide
- **A stdio harness for the same root** (a macroscope window on the far Mac itself): not stopped by the lock, since a stdio harness doesn't take it. Both would write `.macrospace/harness.local.json` (inferred: last writer wins, so remembered files and phone devices could be lost) and both would watch the same mail. A conversation can't be run twice (the `mica.lock` is MICA's); two harnesses can nonetheless start different ones. Proposed: the stdio harness also tries the lock and, when a headless harness holds it, says so in a notice on `hello` (a field, `"also":"headless"`) and carries on; deciding to refuse is arch's. Marked as an open question below


## What a headless harness exposes that the stdio client has, and doesn't

- **Same as the phone's remote client:** everything but the four local-only requests; no change to the wire, and `hello` is the same (`kinds`, `root`, `host`, `features`)
- **Gone, and not missed, for a macrospace harness:** `share` and `unshare` (the listener is the harness's own, set by flags), `add-folder` and `remove-folder` (refused by a macrospace harness anyway)
- **The remote client has more power than its transport suggests:** a remote client can start a terminal session, which is a login shell as the far Mac's user, and an editor session on any file of the macrospace (the harness refuses a path outside the root, inferred from its location checks, not re-read here). So the token is as strong as an ssh login for the macrospace's user: it is secret, `0600`, in memory in macs, and never logged. The log records requests by type, never by body
- **Loopback is reachable by every local user of the far Mac:** another user's process can connect to the port; it gets `401` without the token, and the token is in a file only the user can read. A far Mac with other users and an untrusted one among them is the case for the next step's Unix socket (see "Later")
- **Phone notifications:** the harness's APNs push needs `$(user-config)/secrets/apns/apns.toml`, which a far Mac usually hasn't; with no config the push is off (inferred from `macroharness_push::default_config`, not run). A far harness that does have one would push for its own sessions, which is a feature, not a problem


## What macs needs from it

A short list, to brief macs later (arch sends it when macs's current draft is done):

- **Start or find:** run `/usr/bin/ssh -T HOST` with the existing login-shell wrapper and `fx-macroharness --listen --detach --root PATH`; read one JSON line from stdout (`port`, `token`, `root`, `host`, `harness`); a non-zero exit with stderr text is the error to show
- **The tunnel:** `ssh -N -L 127.0.0.1:LOCALPORT:127.0.0.1:FARPORT` with `ExitOnForwardFailure=yes`, `ServerAliveInterval=30` and `ServerAliveCountMax=4` (as the existing launch has), `BatchMode=yes`; macs picks a free local port. One supervised ssh process, restarted with a back-off when it dies
- **A channel over HTTP:** the same lines a stdio window gets, over the remote protocol (`GET /v1/stream`, `POST /v1/request?client=ID`, the bearer token) against `127.0.0.1:LOCALPORT`; isoscope's client (scopekit) has it, so the first question is whether scopekit's can be reused
- **Reconnecting:** on a tunnel or stream drop: restart the tunnel, run `--listen --detach` again (it prints the same port and token if the harness lives, or new ones if it idled out), and `GET /v1/stream?client=ID&received=N` with the lines it has had; a `resumed:false` answer means a new client: it asks for `sessions` again and re-attaches as for a fresh window
- **The far path:** a far window's `hello.root` is a path on the far Mac, not a local `URL`; the editor, viewer and terminal entry points (`openEditor`, `canOpenEditor`, `location(of:)` in macs today) must take a far-root-relative location, since they require a local `URL` now. This is most of macs's work and is in the findings, "What is missing"
- **The harness's `host`** from `hello` and the state line groups far windows by Mac
- **Not needed:** no mitp type (see below); no change to the wire's request set


## Steps

**Maha first, then macs; each step ships on its own.**

1. **Maha: the listener on loopback, in the foreground.** `Network::share` gains a bind choice; `Settings.listen`; `--listen` and `--port`; the harness's own token; the state file, the lock, the state dir's permissions; SIGTERM and SIGINT to `shutdown()`; `--status` and `--stop`; the log. Tests: a headless hub with a `FakeNetwork` (bind choice, no stdio client), the lock (a second instance), the state file's permissions and staleness, the token's length and use, `--stop` against a real harness over a Unix socket pair as the net tests do
2. **Maha: `--detach`.** Re-exec in a new session, wait for the state, print it; the log's trimming. Tests: a detached harness started and found again by a second call, one that fails to start
3. **Maha: `--idle-exit`.** The hub's idle check over clients, grace, turns and running terminals, and the timer; the config key. Tests with short timers and fake sessions, as the grace tests do
4. **Maha: the docs, with each step:** `docs/protocol.md` ("Running it" flags table, "Over the network": the headless listener), `docs/technical-design.md` (the entry code, net, the state dir), the README; this document is now the reference, and keeps "Proposed" only on what is not built
5. **Macs:** the start-or-find call, the tunnel supervisor, the HTTP channel (reuse scopekit's if it serves), reconnect and resume, the far-path entry points for editors, viewers and terminals; a UI to open a far macrospace, which was retired in v1.29.0 and is macs's and arch's to design
6. **Macs, later: the far harness's stop** in the UI, over `--stop`

- **A mitp type: none is needed.** The headless harness speaks maha's protocol, not MicroProtocol's; `hello` already carries `host`, `root` and `features`. Proposed, optional, additive (`features` is maha's own): a `headless` entry in `hello.features`, so a client can tell a far harness from a window's; not required by any step above


## Later

- **A Unix socket for the far side:** `ssh -L LOCALPORT:/path/to/<key>.sock` (OpenSSH forwards to a remote Unix socket), the socket `0600` in the `0700` state dir. No loopback port a second user can reach, and the token a second lock on the door. The net code already serves any `Connection` (the tests use Unix socket pairs), so the listener is a second `bind`; macs's tunnel line changes, nothing else
- **Linux far hosts:** blocked on mito's editor and viewer (macOS only), not on this harness; the headless mode itself has nothing Mac-specific except the state dir's default (`~/.local/state/fx-agents/`, which is fine on Linux)
- **launchd and a login-time start:** a documented plist, if someone wants the far harness always up
- **Rotating the token** while running, and a second token (one per client, so one can be revoked)


## Decided by arch, 2026-11-19

- **The idle default:** 1800 s
- **A stdio harness on a root a headless one holds:** refused, naming the holder (its pid and port from the state)
- **The first step's scope:** step 1 ships alone, at "test and release"
- **`--anonymous` headless:** out of scope
- **The Unix socket:** later
