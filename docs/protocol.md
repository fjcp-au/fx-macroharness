# The macro harness protocol, version 1

How a client talks to fx-macroharness: fx-macroscope over the harness's standard input and output; fx-isoscope over HTTP when the window is shared, with the same messages ([Over the network](#over-the-network)). The serde types are `crates/macroharness-core/src/wire.rs`. The design behind it is the suite's design repo's macro-harness-design.md.

**Words:** an **agent** is a conversation and what runs it, one thing, **active** or **inactive**, a **folder agent** or a **file agent** (an **editor agent** or a **viewer agent**); its **conversation** is its memory, the saved dialogue (the suite's design repo's concept, "Words"). The wire keeps its own, older names: the **session** is its unit, one active spell of an agent (an `agent` session is an active agent, on a folder or on a file; a `viewer` or `editor` session is a view of a file, with no agent of its own) or of a mover or a terminal; and the frames, fields and kinds (`session-started`, `conversations`, `delete-conversation`) are unchanged. This document says "session" where it quotes it, and "agent" where it describes the concept.

**The human's marker:** where a `starter`, `by` or `--by` names the human, the value is mitp's `agents::STARTER_FELIX`, written `STARTER_FELIX` or `<STARTER_FELIX>` below.


## The channel

- **One JSON object per line, both ways,** UTF-8, `\n`-terminated; every object carries a kebab-case `type`
- **stdout carries protocol lines and nothing else;** the first line is always `hello`
- **stderr is free text** for humans: a usage error, a note; never protocol
- **The pipe is the lifecycle link:** when the harness's stdin closes (the window closed, the app quit or crashed), or its stdout can't be written, it stops at once: every session ends, every instance is ended (and killed if it outlasts the stop timeout), then it exits 0. Nothing is left running, and there is no grace period here
- **Exit codes:** `0` when it stops, `2` for a usage error (nothing on stdout)


## Running it

```sh
fx-macroharness [--root DIR | --anonymous [--folder DIR]...] [--mica PROGRAM] [--macromail PROGRAM] [--shell PROGRAM] [--toolbox PROGRAM] [--watcher-grace SECONDS] [--stop-timeout SECONDS] [--apns-config FILE] [--tmp-sweep MODE] [--resume MODE] [--no-shells]
```

| Flag              | Default                                 | What it sets                                                                                                                                |
| ----------------- | --------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------- |
| `--root`          | the current directory                   | the macrospace root: every location is a folder within it                                                                                   |
| `--anonymous`     | off                                     | no macrospace: the microspaces are the listed folders; no mover, no mail ([Anonymous](#anonymous-no-macrospace))                            |
| `--folder`        | none                                    | with `--anonymous`, a folder listed from the start (repeatable; a relative one is from the current directory)                               |
| `--mica`          | `fx-microharness`, on `PATH`            | MICA's program, for agent sessions                                                                                                          |
| `--macromail`     | `fx-macromail`, on `PATH`               | the macromail mover's program, for the mover session                                                                                        |
| `--shell`         | `$SHELL`, else `/bin/zsh`               | the shell terminal sessions run, as a login shell                                                                                           |
| `--toolbox`       | `fx-microtoolbox`, on `PATH`            | the toolbox's program, for viewer and editor sessions (`--open-file-viewer`, `--open-file-editor`)                                          |
| `--watcher-grace` | 7200                                    | how long a silently dropped client keeps its sessions (two hours)                                                                           |
| `--stop-timeout`  | 2                                       | how long an ended session's instance has to exit before its process group is killed                                                         |
| `--apns-config`   | `$(user-config)/secrets/apns/apns.toml` | APNs's settings, for phone notifications ([Phone notifications](#phone-notifications))                                                      |
| `--tmp-sweep`     | `dry-run`                               | what the sweeps of the microspaces' `tmp/` folders do: `off`, `dry-run` (log what would go) or `delete` ([The tmp sweeps](#the-tmp-sweeps)) |
| `--resume`        | `[macroharness] resume`, else `auto`    | for this run only, over every file, never written: `auto`, `ask` or `off` ([The resume session](#the-resume-session))                       |
| `--no-shells`     | off                                     | for tests only: agent sessions get no shells ([Folder sessions: shells](#folder-sessions-shells))                                           |

`--version` and `--help` print and exit 0.

### Headless: no window, no stdin

Since 1.109.0; the design is in `headless-harness-design.md`.

```sh
fx-macroharness --listen [--detach] [--port N] [--idle-exit SECONDS] [--root DIR] [the flags above]
fx-macroharness --status | --stop [--root DIR]
```

| Flag                  | What it does                                                                                                                                                                |
| --------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `--listen`            | serves in the foreground with no stdin and no client of its own: [the HTTP protocol](#over-the-network) on 127.0.0.1 alone, until SIGTERM or SIGINT; not with `--anonymous` |
| `--port N`            | the port `--listen` takes (default: any free one; the state says which)                                                                                                     |
| `--detach`            | with `--listen`: starts the harness in the background and prints its state line, or, when one runs for the root already, prints that one's line and starts nothing; exits 0 |
| `--idle-exit SECONDS` | with `--listen`: the harness ends by itself after this long with nothing to serve; 0 means never (default 1800; config: `idle-exit`)                                        |
| `--status`            | prints the state line of the headless harness for the root, and exits 0; exits 1 when none runs                                                                             |
| `--stop`              | sends it SIGTERM and waits for it to end (the stop-timeout and ten seconds), and exits 0; exits 1 when none runs; never SIGKILL                                             |

- **The token** is the harness's own: 32 bytes from the system's entropy, as 64 hex digits, new at each start; `share` and `unshare` over the wire still work, and replace it
- **The state line** is one JSON object, printed on stdout when the listener is up, kept in the state file and printed by `--status`: `format` (`fx-macroharness-listen`), `version` (of the state; a field is only added), `pid`, `port`, `token`, `root`, `started` (Unix seconds), `harness` (its version), `protocol` and, when known, `host` (`{id, name}`)
- **The files** are in `$(user-state)/macroharness/headless/` (mode `0700`; since 1.152.0), a directory that holds nothing else, so a sandbox rule can deny it without denying the harness's shared files in `$(user-state)/macroharness/`: `<key>.json`, the state line with the token (mode `0600`, written whole, then renamed into place, and removed on a clean end), `<key>.lock`, and a detached harness's `<key>.log`; `<key>` is the root's last name, a dash and a 16-digit FNV-1a hash of its whole path
- **An older harness:** one that 1.151.0 or before started keeps its `<key>.json` and `<key>.lock` in `$(user-state)/macroharness/` itself; `--status`, `--stop`, `--detach` and the stdio harness look there too when the headless directory has none, and a new `--listen` refuses a root it holds; until every such harness has stopped (`--stop`), its token stays in `$(user-state)/macroharness/<key>.json`, outside `headless/`, so a deny on `headless/` doesn't cover it, and the guarantee of who may send `pacing-set` holds only once every such harness has stopped
- **The lock:** the harness holds an exclusive `flock` on `<key>.lock` from before it listens until it ends, and the system drops it when the process dies, however; so a state file with no lock held is stale, and `--status` reports none
- **Detach:** `--detach` starts this program again, with the same arguments but not `--detach`, in a session of its own (`setsid`) with no stdin, no stdout (the state line has the token, so it is not logged) and its stderr appended to `<key>.log` beside the state file; it waits up to ten seconds for the state file to name the new process, and prints that state line. A harness that ends first is an error (exit 1) showing the log's last lines since this start; one that exits 3 because a second `--detach` won the race is answered with that harness's line. A harness that has not written its state in time is an error too, and is left running (run `--detach` again to find it). A log over 1 MiB at a start is moved to `<key>.log.1` (one old copy) and a new one begun
- **Idle exit:** something to serve is any client of the harness (connected, or lost within its grace), an agent session mid-turn (its summary's `state` is `working`) or a terminal session with a command running; viewers, editors, the mover and the audit trail don't count. When there is none for `--idle-exit` seconds, the harness ends as for SIGTERM, exit 0, state removed. A stdio harness never idles out: its end is its stdin's
- **One per root:** a second `--listen`, and an ordinary stdio harness, for a root a headless one holds, exits 3 with nothing on stdout, and a message on stderr naming the holder's pid and port
- **Exit codes:** 0 after a clean stop; 1 for a failure, and for `--status` and `--stop` finding none; 2 for a bad command line, a config or data it won't read; 3 for a root held


## The config

What no flag sets comes from the macrospace config (config v2: the suite's design `config-v2-design.md`); a flag beats the config, and the config beats the defaults.

- **The files, broadest first,** the narrower winning key by key: `$(user-config)/macrospace.toml`, `$(user-config)/macrospace.local.toml`, then the macrospace's `.macrospace/config.toml` and `.macrospace/config.local.toml` (an anonymous harness reads the user's two alone); `$(user-config)` is `~/.config/fx-agents/` (`$XDG_CONFIG_HOME/fx-agents/` when set); a missing file is skipped
- **Each file starts by saying what it is:** `format = "fx-macrospace-config"` and `version = 2`. A file without them, or with another version, stops the harness before its `hello`: it exits 2, naming the file and what is wrong
- **The harness's keys** are in `[macroharness]`; an unknown one stops it too. Other programs' keys and sections are theirs, and left alone
- **Another of macroscope's is passed on:** `[macroscope.agent-colors]`, each agent's start stamp to a palette name, as written and never checked, goes to every client as `hello`'s `agent_colors`; the files' tables are merged key by key, the narrower file winning, and a value that is not a string is left out
  - **And its default:** `[macroscope] agent-color-default`, as written, goes to every client as `hello`'s `agent_color_default`; a narrower file wins, and a value that is not a string reads as unset
- **One of macroscope's is passed on:** `[macroscope] color`, as written and never checked, goes to every client as `hello`'s `color`; read at start like the rest, so a change reaches the clients when the harness starts again

| Key                                      | Flag              | Levels | What it sets                                                                                                                                                                                                                                                                                                                                                                                 |
| ---------------------------------------- | ----------------- | ------ | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `exclude` (top level)                    | none              | every  | the walk's patterns ([Listing microspaces](#listing-microspaces))                                                                                                                                                                                                                                                                                                                            |
| `[macroharness] watcher-grace`           | `--watcher-grace` | every  | seconds a silently dropped client keeps its place                                                                                                                                                                                                                                                                                                                                            |
| `[macroharness] stop-timeout`            | `--stop-timeout`  | every  | seconds an ended instance has to exit                                                                                                                                                                                                                                                                                                                                                        |
| `[macroharness] idle-exit`               | `--idle-exit`     | every  | seconds a headless harness waits with nothing to serve before it ends; 0 means never (default 1800)                                                                                                                                                                                                                                                                                          |
| `[macroharness] tmp-sweep`               | `--tmp-sweep`     | every  | `off`, `dry-run` or `delete`: what the tmp sweeps do ([The tmp sweeps](#the-tmp-sweeps))                                                                                                                                                                                                                                                                                                     |
| `[macroharness] auto-archive`            | none              | every  | `true` (default) or `false`: whether the timer archives the agents that ended ([The automatic archive](#the-automatic-archive))                                                                                                                                                                                                                                                              |
| `[macroharness] archive-after-minutes`   | none              | every  | minutes after an agent ended before the timer archives it (default 60)                                                                                                                                                                                                                                                                                                                       |
| `[macroharness] end-idle-after-minutes`  | none              | every  | minutes an agent another agent started sits idle before the harness ends it; 0 never (default 60; `auto-archive = false` turns it off too) ([The idle end](#the-idle-end))                                                                                                                                                                                                                   |
| `[macroharness] archive-keep-days`       | none              | every  | days an archived agent is kept before the daily sweep deletes it (default 30); 0 never sweeps                                                                                                                                                                                                                                                                                                |
| `[macroharness] agents-per-microspace`   | none              | every  | the most agents a microspace has active when an agent starts one, a whole number, 1 or more (default 99; [Agents starting agents](#agents-starting-agents)); read again every relist (10 seconds), so an edit takes effect without a relaunch, and a file that doesn't load keeps the last value                                                                                             |
| `[macroharness] keep-awake`              | none              | every  | `on` (default) or `off`: stop the Mac sleeping while agents work, wait for approval or an answer, have lines queued, are set to Stay Awake, or have a reminder due within 10 minutes; released after 5 quiet minutes, and below 20% battery off mains power; read again every relist (10 seconds); not the agent's Stay Awake                                                                |
| `[macroharness] mail-wait`               | none              | every  | seconds the oldest new normal mail waits before an agent's nudge, so one nudge gathers a burst (default 3; [Mail prompting](#mail-prompting)); read again every relist (10 seconds), like `agents-per-microspace`                                                                                                                                                                            |
| `[macroharness] mail-wait-low`           | none              | every  | accepted and ignored: low mail has no quiet wait now (075434); read again every relist                                                                                                                                                                                                                                                                                                       |
| `[macroharness] mail-wait-low-max`       | none              | every  | the ceiling: the most seconds the oldest new low mail waits, to be nudged or to start an inactive agent (default 900); read again every relist                                                                                                                                                                                                                                               |
| `[macroharness.mail-wait-for]`           | none              | every  | `"CODE/NAME" = seconds`: an agent's own wait, for its normal and low mail alike (e.g. `"arch/leadarch" = 600`); the files layer address by address; read again every relist                                                                                                                                                                                                                  |
| `[macroharness] resume`                  | `--resume`        | every  | `auto` (default), `ask` or `off`: whether a start resumes the work the last harness left ([The resume session](#the-resume-session))                                                                                                                                                                                                                                                         |
| `[macroharness] timed-approval-category` | none              | every  | `true` or `false` (default): an approval's alert that can open the five-minute pass (no read pass, not a `chrome-*` or `set-pacing:` command, nor a toolbox line's `{tool} --- ...`) goes in the `approval-timed` category, adding Approve for 5 Minutes ([Answering from the notification](#answering-from-the-notification)); turn it on only once the phones' app registers that category |
| `[macroharness] apns-config`             | `--apns-config`   | every  | APNs's settings file: absolute, or from `~/` or a user root (`$(user)`, `$(home)`, `$(user-config)`, `$(user-state)`, `$(user-cache)`)                                                                                                                                                                                                                                                       |

- **Never from a secrets folder:** the harness refuses, unread, an `apns.toml` or a `.p8` under a microspace's or a macrospace's `secrets/` (`/**/.microspace/secrets/`, `/**/.macrospace/secrets/`, in any case, as written or with its links followed); pushes are then off, said on stderr and by `--check-data`

```toml
format  = "fx-macrospace-config"
version = 2

[macroharness]
watcher-grace = 7200
apns-config   = "$(user-config)/secrets/apns/apns.toml"
tmp-sweep     = "dry-run"
```

**`[pacing]`:** the pacer's section ([Pacing to the quota](#pacing-to-the-quota)), read from the same four files, the narrowest winning key by key; an unknown key, or a value out of range, stops the harness as the rest do:

- **`policy`:** `off` (shipped), `finish`, `economy` or `maximum`; the default until a `pacing-set` chooses another
- **`max_slots`:** the most agents in a turn at once, 1 or more (default 8)
- **`reserve`:** the share of each window kept back, 0 to under 1 (default 0.10)
- **`credit_per_day`:** the most extra usage (credit) a day may spend, 0 or more; 0 (the default) sets no cap; with a cap, a rejected window runs on extra usage only while the day's spend is known and under it
- **`api_slots`:** the slots when no subscription figure is known (an API provider's), 1 or more (default 4)
- **`coordinator`:** a microspace's mail code; its `comms` agent, or its mail recipient, is privileged (unset: none is)
- **`accounts`:** the Claude accounts the pacer may switch between, preferred first, e.g. `["anthropic2", "anthropic1"]` (`anthropic1`, `anthropic` or `default` for the base account, one account: mitp's `claude_accounts::stored`); each an account's name, none twice; a name the accounts record lacks is logged and skipped; fewer than two: no switching (unset: none); see [Switching accounts](#switching-accounts)


## The tmp sweeps

The harness sweeps each microspace's `tmp/` (fx-microharness's `microharness-convos`), because it knows the live sessions.

- **What goes:** a conversation's `tmp/<stamp>/` that nothing has touched for 7 days and that no session holds, and a loose top-level `tmp/` entry that old; only `.gitkeep` and `.gitignore` are spared by name (build folders such as `target` are not: what a repo cares about does not belong in `tmp/`), and so is anything a session holds
- **When:** as the harness starts, then daily, over every microspace it serves (one with a `.microspace/`; a plain folder's `tmp/` is never touched)
- **The mode:** `tmp-sweep` is `dry-run` unless set: each path and its size are logged at info (`tmp sweep: would remove <path> (3.4 KB)`) and nothing is deleted; `delete` removes and logs the same lines (`removed`) at debug; `off` sweeps nothing
- **The record:** each sweep's lines in the harness's log (`$(user-state)/logs/fx-macroharness/`), with the target `tmp-sweep`:
  - a first line with the mode, a last line when it finished
  - every path that would be removed (with its size), at info; every path removed, at debug
  - each path that couldn't be removed, at debug, and one warning per microspace that counts them and names the first (`tmp sweep failed in <dir>: can't remove N paths, the first <path>: <why>`)
  - a summary per microspace: the count and total, what was kept, how many failed, at info; present even when nothing was old
  - the old `$(user-state)/macroharness-tmp-sweep.log` is moved into the log's folder once
- **Links:** no link in `tmp/` is followed; a `tmp/` that is itself a link (even to a folder of the same microspace) is refused and said, with where it leads (`can't remove <path>: <path> is a link to <target>: not followed`), and nothing in it is made or removed; a link inside it is unlinked, its target left alone, and said in the log (`tmp sweep: a link was unlinked, its target left alone: <path> led to <target>`; `links unlinked N` in the summary); paths and targets are escaped


## The idle end

The first step of the automatic archive's look: it ends an agent that sat idle, so its slot is free and mail starts it again (the suite's design repo's 105853 design).

- **When:** at each look (every 10 minutes of awake time), before the archive's own checks; off with `end-idle-after-minutes = 0`, `auto-archive = false` or an anonymous harness
- **Which agents:** a session whose `starter` names an agent (never `STARTER_FELIX`, none or not yet read), not kept awake (`stay_awake`), not starred and not the mail recipient
- **The clock:** the wall clock less the `changed` of the agent's book entry, which is `idle` or `paused`; a Mac's sleep counts, a relaunch keeps it, and a clock set back ends nothing
- **Refused** (logged once per agent and reason as `idle end: <location>: <stamp>: not ended: <why>`):
  - mid-turn, at a question or at an approval
  - limited (the resume queue owns it)
  - coming down, being put to sleep or with lines queued
  - a shell command running
  - mail routed to it, kept mail included
  - a reminder pending, or about to resume
  - being archived, moved, renamed or deleted
- **How it ends:** MICA's input closes (killed past `stop-timeout`), as for an archive; the session ends `idle`
- **What it leaves:** no stop mark or stop time, so mail, also mail created before the end, starts the agent again; no `ended` mark, so only the retire sweep archives it; no book entry, so a relaunch doesn't resume it
- **Audit and log:** an `agent` entry `ended`, `reason` `idle`, `idle_minutes`; and `idle end: <location>: <stamp>: ended after <N> minutes idle`


## The automatic archive

The harness archives the agents that ended, and deletes the ones archived long ago, through MICA's commands (the suite's design `2026-12-02-archive-done-agents-design.md`).

- **The timer:** every 10 minutes, in every microspace it serves, it archives each agent that ended (`end-agent`) at least `archive-after-minutes` ago, with `by` `auto` (`fx-microharness --archive-agent ID --by auto --json`)
- **Left alone:** an agent already archived, one a session runs or another harness holds, a starred one, a copy, one with mail waiting for it, and one with a stop mark
- **One at a time:** the agents due wait in a queue; each is checked again as its turn comes, and its archive ends before the next starts
- **Mail waiting** is mail routed to the agent that it has not handled; it keeps the agent
- **Kept mail** (mail the agent read and kept in its inbox) doesn't keep it:
  - addressed to the agent, or to no one: moved to its microbox's `archive/` first (`fx-macromail archive --force`), then the agent is archived
  - the move is a `harness` audit entry, `what` `kept-mail`, its `detail` naming the agent and the ids (`<location>: <id>: kept mail: archived <ids>`), and a line on stderr (`auto archive: ` and the same text)
  - a message it can't move keeps the agent, and the entry says why (`ok` false); so does a move that takes over 30 seconds (killed)
  - mail that comes for the agent while its kept mail moves keeps it too (`auto archive: <location>: <id>: mail came during the move, kept` on stderr)
  - kept mail addressed to another agent keeps the agent: it is never moved
- **Known limit:** the kept marks live in the harness's memory alone; after a restart, kept mail counts as waiting again until the agent reads it
- **The log:** each archive is a line on stderr (`auto archive: <location>: <id> archived to <path>`), and so is each refusal (`auto archive: <location>: <message>`), except MICA's `locked`: the agent just started
- **Clients aren't told:** an archive by the timer sends no `conversations`; the list shows it at the next listing (a cleared mail recipient still sends `microspaces-changed`)
- **The sweep:** as the harness starts, then daily, `fx-microharness --sweep-archive DAYS --json` in each microspace, one at a time, with `archive-keep-days`; each agent deleted, and each it couldn't delete, is a line on stderr (`archive sweep: <dir>: deleted <agent>`, `archive sweep: <dir>: can't delete <agent>: <message>`)
- **Off:** `auto-archive = false` stops the timer; `archive-keep-days = 0` stops the sweep


## Versioning

`hello`'s `protocol` is an integer, bumped only for a breaking change. Changes are additive: new message types, new optional fields, new session kinds. So a client skips an unknown `type`, ignores an unknown field, and treats a missing optional field as absent. A client refuses a `hello` whose `protocol` it does not know.


## The model

- **Session:** the way to reach one instance of something (an agent session, an active folder agent, reaches one MICA); it has an **id** (harness-assigned, `s1`, `s2`, ..., never reused within one harness's life), a **kind** and a **location**
- **Location:** a folder within the macrospace, relative to the root in fx-microprotocol's working-directory form: `.` for the root, otherwise `/`-separated with no `.` or `..` parts. A start may give any spelling that stays inside the root (`./ms/`); the harness answers with the canonical one (`ms`). An anonymous harness has no root: a location is a listed folder's absolute path ([Anonymous](#anonymous-no-macrospace))
- **Client:** one connection to the harness: macroscope over stdio (the local client), or a remote client over HTTP, each isoscope
- **Watcher:** a client attached to a session; a session has one or more, and every one both watches and contributes. A client may watch many sessions, each once
- **Kind:** what the session reaches. Every kind is listed, started, attached, detached and stopped the same way; its own traffic rides in `payload`, which the harness relays untouched. The set of kinds is open: a new kind is a new `kind` value, never a new verb. This build starts `agent`, `audit` (when it keeps an audit log), `mover`, `resume`, `terminal`, `viewer` and `editor`; the `reports` kind is gone since 1.135.0 (the audit trail took it over), and a `start` of it is refused as an unknown kind


## Requests (client to harness)

Every request may carry `req`, a string of the client's own, echoed on its reply so the two can be matched. Every request gets exactly one reply, to the requester alone, except `input`, which gets none unless it is refused.

| Request                                                                                           | Reply                        | Meaning                                                                                                                                                                                                                                                                                             |
| ------------------------------------------------------------------------------------------------- | ---------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `{"type":"list"}`                                                                                 | `sessions`                   | every session, of every kind                                                                                                                                                                                                                                                                        |
| `{"type":"start","kind":"agent","location":"ms","payload":{...}}`                                 | `started`                    | a new session; the requester is its first watcher (a `mover`, `resume` or `audit` session already running, or a file's `viewer` or `editor`, is joined instead: `attached`)                                                                                                                         |
| `{"type":"attach","session":"s1"}`                                                                | `attached`                   | become one of its watchers; a client watching it already is refused (`already attached to s1`), and the hub logs the refusal at warn                                                                                                                                                                |
| `{"type":"detach","session":"s1"}`                                                                | `detached`                   | stop watching it; the last watcher leaving ends it (never a `viewer`, an `editor`, or a standing or kept-awake agent)                                                                                                                                                                                                                |
| `{"type":"stop","session":"s1"}`                                                                  | `stopped`                    | end it for every watcher; any client may stop any session                                                                                                                                                                                                                                           |
| `{"type":"input","session":"s1","payload":...}`                                                   | none (an `error` if refused) | the kind's own input, from a watcher                                                                                                                                                                                                                                                                |
| `{"type":"queue","session":"s1","text":"...", ...}`                                               | `queued`                     | a watcher's line, with its other fields, for an agent's next `prompt` ([The on-idle queue](#the-on-idle-queue))                                                                                                                                                                                     |
| `{"type":"unqueue","session":"s1","id":"q2"}`                                                     | `unqueued`                   | take back a watcher's queued line                                                                                                                                                                                                                                                                   |
| `{"type":"label","session":"s3","paused":true}`                                                   | `labelled`                   | any client: set or clear a terminal's paused label ([Pausing](#pausing))                                                                                                                                                                                                                            |
| `{"type":"pause","session":"s1"}`                                                                 | `pausing`                    | any client: pause an agent session idle at its prompt, by the harness's own blank Enters ([Pausing](#pausing))                                                                                                                                                                                      |
| `{"type":"unpause","session":"s1"}`                                                               | `unpaused`                   | any client: wake an agent paused at its prompt, or stop a pause still going ([Pausing](#pausing))                                                                                                                                                                                                   |
| `{"type":"restart-agent","session":"s5"}`                                                         | `agent-restarting`           | any client: restart an agent session's agent, whatever it is doing ([Restarting and stopping an agent session's agent](#restarting-and-stopping-an-agent-sessions-agent)); a view is refused                                                                                                        |
| `{"type":"stop-agent","session":"s5"}`                                                            | `agent-stopping`             | any client: stop an agent session's agent, whatever it is doing; the session ends once MICA exits; a view is refused                                                                                                                                                                                |
| `{"type":"ping"}`                                                                                 | `pong`                       | liveness                                                                                                                                                                                                                                                                                            |
| `{"type":"watch-output-ticks"}`                                                                   | `watching-output-ticks`      | any client: be sent `output-ticks` from now on ([Output ticks](#output-ticks))                                                                                                                                                                                                                      |
| `{"type":"mcp-token","key":"https://docs.example/mcp","authorization":"Bearer ...","state":"ok"}` | none                         | the stdio client only: an MCP server's token, for the agents that asked ([MCP sign-ins](#mcp-sign-ins))                                                                                                                                                                                             |
| `{"type":"microspaces"}`                                                                          | `microspaces`                | every microspace in the macrospace ([Listing microspaces](#listing-microspaces))                                                                                                                                                                                                                    |
| `{"type":"make-microspace","location":"some/folder","address":"code"}`                            | `microspace-made`            | any client: make a folder a microspace, with its microbox ([Making a microspace](#making-a-microspace))                                                                                                                                                                                             |
| `{"type":"list-folders","location":"some"}`                                                       | `folders`                    | any client: a folder's subfolders, each marked whether `make-microspace` would take it ([Browsing for a folder](#browsing-for-a-folder))                                                                                                                                                            |
| `{"type":"scratch-new","name":"Trip plans"}`                                                      | `scratch-made`               | any client: make a scratch microspace and start its agent ([Scratch microspaces](#scratch-microspaces))                                                                                                                                                                                             |
| `{"type":"scratch-note-new"}`                                                                     | `scratch-note-made`          | any client: make a scratch note and open its editor ([Scratch notes](#scratch-notes))                                                                                                                                                                                                               |
| `{"type":"conversations","location":"ms"}`                                                        | `conversations`              | a microspace's conversations, or with no `location` every microspace's ([Listing conversations](#listing-conversations))                                                                                                                                                                            |
| `{"type":"delete-conversation","location":"ms","conversation":"..."}`                             | `conversation-removed`       | any client: delete a conversation, running or not ([Deleting a conversation](#deleting-a-conversation))                                                                                                                                                                                             |
| `{"type":"rescan","location":"ms"}`                                                               | `rescanned`                  | any client: scan a microspace for agent packages again, then its `conversations` ([Rescanning for agent packages](#rescanning-for-agent-packages))                                                                                                                                                  |
| `{"type":"new-agent-from-copy","location":"ms","path":"docs/tabs.agent"}`                         | `new-agent-made`             | any client: give a copied package a new identity ([A new agent from a copy](#a-new-agent-from-a-copy))                                                                                                                                                                                              |
| `{"type":"attach-agent","location":"ms","agent":"...","path":"docs/notes.md"}`                    | `agent-attached`             | any client: make an agent a file's agent ([Attaching an agent to a file](#attaching-an-agent-to-a-file))                                                                                                                                                                                            |
| `{"type":"detach-agent","location":"ms","agent":"..."}`                                           | `agent-detached`             | any client: make a file's agent a folder agent ([Attaching an agent to a file](#attaching-an-agent-to-a-file))                                                                                                                                                                                      |
| `{"type":"rename-conversation","location":"ms","conversation":"...","name":"Code Reviewer"}`      | `conversation-renamed`       | any client: rename a conversation, running or not ([Renaming a conversation](#renaming-a-conversation))                                                                                                                                                                                             |
| `{"type":"archive-conversation","location":"ms","conversation":"..."}`                            | `conversation-archived`      | any client: archive an inactive agent ([Archiving an agent](#archiving-an-agent))                                                                                                                                                                                                                   |
| `{"type":"list-dir","microspace":"ms","path":"docs"}`                                             | `dir-listing`                | any client: a folder's entries, within the macrospace ([Browsing](#browsing-folders-and-conversations))                                                                                                                                                                                             |
| `{"type":"conversation-history","conversation":"...","limit":50}`                                 | `history-page`               | any client: a page of a conversation, newest first, paged back by `before` ([Browsing](#browsing-folders-and-conversations))                                                                                                                                                                        |
| `{"type":"nominate","location":"ms","conversation":"..."}`                                        | `nominated`                  | make a conversation the microspace's mail recipient, until another is nominated ([Mail prompting](#mail-prompting))                                                                                                                                                                                 |
| `{"type":"relink","conversation":"...","location":"ms","path":"a.md"}`                            | `relinked`                   | link an orphaned file conversation, or a folder's, to a file of its microspace ([File sessions](#file-sessions))                                                                                                                                                                                    |
| `{"type":"repair","conversation":"...","location":"ms"}`                                          | `relinked`                   | find an orphan's file, or a folder conversation's folder, again and pair it ([Re-pairing](#re-pairing-a-moved-file-or-folder))                                                                                                                                                                      |
| `{"type":"share","port":8123,"token":"..."}`                                                      | `shared`                     | the local client only: turn the network listener on ([Over the network](#over-the-network))                                                                                                                                                                                                         |
| `{"type":"place","device":"d1","device_name":"iPhone","place":{...}}`                             | `place-set`                  | a remote client: the place its device reports, or `null` when it stops sharing ([Place](#place))                                                                                                                                                                                                    |
| `{"type":"place-source","device":"d1"}`                                                           | `place-source`               | the local client only: set the device whose place is taken, or clear it (`null`) ([Place](#place))                                                                                                                                                                                                  |
| `{"type":"unshare"}`                                                                              | `unshared`                   | the local client only: turn it off, dropping every remote client                                                                                                                                                                                                                                    |
| `{"type":"add-folder","path":"/home/user/notes"}`                                               | `folder-added`               | an anonymous harness's local client only: list a folder ([Anonymous](#anonymous-no-macrospace))                                                                                                                                                                                                     |
| `{"type":"remove-folder","location":"/home/user/notes"}`                                        | `folder-removed`             | an anonymous harness's local client only: take a folder off the list, once no session runs there                                                                                                                                                                                                    |
| `{"type":"push-register","token":"...","environment":"sandbox","features":["ended-alert"]}`       | `push-registered`            | a phone's APNs device token, and the optional pushes it takes: push to it from now on ([Phone notifications](#phone-notifications))                                                                                                                                                                 |
| `{"type":"push-unregister","token":"..."}`                                                        | `push-unregistered`          | the phone forgets this harness: push to it no more                                                                                                                                                                                                                                                  |
| `{"type":"focus","session":"s1"}`                                                                 | `focused`                    | the session this client has on screen now; with no `session`, none                                                                                                                                                                                                                                  |
| `{"type":"decide","session":"s1","ask":"...","decision":"approve"}`                               | `decided`                    | any client, attached or not: approve, deny, approve for five minutes, or (where offered) take the read pass of an agent's approval by its ask's id, as a push carries it; with `choice`, pick one of the approval's `choices` ([Answering from the notification](#answering-from-the-notification)) |
| `{"type":"dismiss","session":"s1","ask":"..."}`                                                   | `dismissed`                  | any client: a notification of the session's open ask was dismissed; the others go too ([Dismissing](#dismissing))                                                                                                                                                                                   |
| `{"type":"pacing-set","policy":"economy"}`                                                        | none                         | any client: change the pacing (a policy, an override with `for`, or `back`); strict, no `req`, answered by the new `pacing` to every client ([Pacing to the quota](#pacing-to-the-quota))                                                                                                           |
| `{"type":"emergency-on","all":true}`                                                              | none                         | any client (the human's): move agents to their microspace's emergency provider; `all` or `agents`, as MICA's request              ([The emergency provider](#the-emergency-provider))                                                                                                                   |
| `{"type":"emergency-off","agents":["tabs"]}`                                                      | none                         | any client: move them back to their Claude pins ([The emergency provider](#the-emergency-provider))                                                                                                                                                                                                 |
| `{"type":"stop-after-turn","agent":"ms/tabs"}`                                                    | none                         | any client (the human's): stop the agent when its turn ends, by `STARTER_FELIX`; no answer, the summaries show it ([Stopping an agent after its turn](#stopping-an-agent-after-its-turn))                                                                                                                       |
| `{"type":"carry-on","agent":"ms/tabs"}`                                                           | none                         | any client: lift the agent's stop, whoever set it ([Stopping an agent after its turn](#stopping-an-agent-after-its-turn))                                                                                                                                                                           |
| `{"type":"reminder-cancel","microspace":"ms","stamp":"...","id":"r1"}`                            | `scheduled-prompts`          | any client (mitp 8.11.0): cancel an agent's reminder; answered by the microspace's listing, to every client ([Reminders](#reminders))                                                                                                                                                               |

A line that is not JSON, or not a request, gets an `error` (with its `req` and `session` when it had them).


## Replies (harness to the requester)

```json
{"type":"sessions","req":"r1","sessions":[{"session":"s1","kind":"agent","location":"ms","watchers":2,"pid":4242,"summary":{"state":"waiting","activity":"question","title":"tabs"}}]}
{"type":"started","req":"r2","session":"s1","kind":"agent","location":"ms","pid":4242}
{"type":"attached","req":"r3","session":"s1","kind":"agent","location":"ms"}
{"type":"detached","req":"r4","session":"s1"}
{"type":"stopped","req":"r5","session":"s1"}
{"type":"pong","req":"r6"}
{"type":"watching-output-ticks","req":"r35"}
{"type":"queued","req":"r11","session":"s1","id":"q2"}
{"type":"unqueued","req":"r12","session":"s1","id":"q2"}
{"type":"labelled","req":"r19","session":"s3","paused":true}
{"type":"pausing","req":"r20","session":"s1"}
{"type":"agent-restarting","req":"r28","session":"s5","was":"awake"}
{"type":"agent-stopping","req":"r29","session":"s5","was":"awake"}
{"type":"shared","req":"r8","port":8123}
{"type":"unshared","req":"r9"}
{"type":"nominated","req":"r13","location":"ms","conversation":"2026-11-05-100000+1100-tabs"}
{"type":"conversation-renamed","req":"r30","location":"ms","conversation":"2026-11-05-100000+1100-tabs","renamed":"2026-11-05-100000+1100-code-reviewer","stamp":"2026-11-05-100000+1100"}
{"type":"conversation-archived","req":"r36","location":"ms","conversation":"tabs.agent","archived":"z_archive/tabs.agent","mail_recipient_cleared":false}
{"type":"relinked","req":"r24","conversation":"2026-11-13-100000+1100","location":"ms","path":"docs/notes.md"}
{"type":"microspaces","req":"r10","items":[{"location":".","name":"fx-agents"},{"location":"fx-microharness","name":"fx-microharness","recipient":"2026-11-07-152536+1100","nominated":true}]}
{"type":"microspace-made","req":"r21","location":"some/folder","address":"folder"}
{"type":"folders","req":"r22","location":"some","folders":[{"name":"folder","location":"some/folder","eligible":true},{"name":"ms","location":"some/ms","eligible":false,"reason":"some/ms is a microspace already"}]}
{"type":"dir-listing","req":"r25","microspace":"ms","path":"docs","entries":[{"name":"notes.md","kind":"file","size":512,"modified":"2026-11-14T06:10:00+11:00"}]}
{"type":"history-page","req":"r26","conversation":"2026-11-14-060509+1100-proxy","entries":[],"before":"h1:2026-11-14T060509Z:seg:41","more":true}
{"type":"browse-refused","req":"r27","reason":"outside","message":"out resolves outside the macrospace"}
{"type":"folder-added","req":"r14","location":"/home/user/notes"}
{"type":"folder-removed","req":"r15","location":"/home/user/notes"}
{"type":"push-registered","req":"r16"}
{"type":"push-unregistered","req":"r17"}
{"type":"focused","req":"r18","session":"s1"}
{"type":"decided","req":"r23","session":"s1","ask":"1794481363814","decision":"approve"}
{"type":"dismissed","req":"r31","session":"s1","ask":"1794481363814"}
{"type":"unpaused","req":"r32","session":"s1"}
{"type":"place-set","req":"r33"}
{"type":"place-source","req":"r34","device":"d1"}
{"type":"error","req":"r7","session":"s9","message":"no session s9"}
```

- `error`'s `message` is for a human; `req` and `session` are present when known
- `error`'s `reason`, when present, is a machine-readable cause (a refused `relink`'s or `repair`'s, kebab-case: `file-has-conversation`, `outside-microspace`, `not-a-file`, `held-elsewhere`, `already-a-file-conversation`, `replace-not-for-folder`, `not-found` for a `relink`; `not-found`, `not-an-orphan`, `held-elsewhere`, `no-match`, `proposed`, `several-matches`, `search-limit` for a `repair`; an `attach-agent`'s or `detach-agent`'s are in [Attaching an agent to a file](#attaching-an-agent-to-a-file)); absent otherwise
- `error`'s `file_agent`: with `file-has-agent` only, the stamp of the agent the file has
- `pid`, on `started` and in `sessions`: the instance's process id, for diagnostics; it leads its own process group (absent for an instance that isn't a process)
- `summary`, in `sessions`: what the session is doing, as its kind sums it up ([Summaries](#summaries)); absent for a kind that gives none
- An `attached` is followed at once by the kind's catch-up for the new watcher, as `event` lines to it alone (below)


## Broadcasts (harness to clients)

**To every client,** so every tree of sessions stays current:

```json
{"type":"hello","protocol":1,"version":"1.0.0","kinds":["agent","audit","mover","resume","terminal","viewer","editor"],"root":"/home/user/dev/fx-agents","client":1,"host":{"id":"3f9c1e0a5b7d2468","name":"My MacBook Air"}}
{"type":"session-started","session":"s1","kind":"agent","location":"ms","summary":{}}
{"type":"session-updated","session":"s1","summary":{"state":"approval","activity":"working","gate":"approve"}}
{"type":"session-ending","session":"s1","reason":"stopped"}
{"type":"session-ended","session":"s1","reason":"stopped","code":0}
{"type":"mail-waiting","microspace":"ms","conversation":"2026-11-07-152536+1100-tabs","count":2,"reason":"held-elsewhere"}
{"type":"mail-cleared","microspace":"ms","conversation":"2026-11-07-152536+1100-tabs"}
{"type":"usage-limits","source":"claude-subscription","observed_at":1794398400,"status":"allowed"}
{"type":"usage-spend","source":"claude-subscription","fetched_at":1794390000,"enabled":true,"used":{"amount_minor":541,"currency":"USD","exponent":2}}
{"type":"microspaces-changed","items":[{"location":"/home/user/notes","name":"notes","plain":true}]}
{"type":"show-window","session":"s45"}
```

- `features` (optional, on `hello`): the optional requests this harness takes, so a client can fall back on an older one: `restart-folder-agent` and `stop-folder-agent` for any agent session's, on a folder or a file ([Restarting and stopping an agent session's agent](#restarting-and-stopping-an-agent-sessions-agent)), and `restart-agent` and `stop-agent`, the same requests' older names (a file agent's before the one-kind-of-agent design, still named since a feature is never removed), `rename-conversation` ([Renaming a conversation](#renaming-a-conversation)), `archive-conversation` ([Archiving an agent](#archiving-an-agent)), `unpause` ([Pausing](#pausing)), `dismiss` ([Dismissing](#dismissing)), `agent-packages` (it lists agent packages and takes `rescan`: [Rescanning for agent packages](#rescanning-for-agent-packages)), `new-agent-from-copy` ([A new agent from a copy](#a-new-agent-from-a-copy)), `attach-agent` (with `detach-agent`: [Attaching an agent to a file](#attaching-an-agent-to-a-file)). Each is named for the request it offers; absent, or a name missing, means the harness does not take it. A feature is added, never removed, and `protocol` stays as it is
- `hello` is the first line to each client, sent once; `root` is the macrospace root, absolute (absent in an anonymous harness, which says `"anonymous":true` instead); `client` is this client's own id, as a terminal's summary names its `controller`
- `features`, on `hello`, gains `place` (mitp 6.14.0): this harness takes `place` reports ([Place](#place))
- `features`, on `hello`, gains `agent-stop` (mitp 7.1.0): this harness takes `stop-after-turn` and `carry-on` ([Stopping an agent after its turn](#stopping-an-agent-after-its-turn)); an agent's `harness` line lists it too
- `features`, on `hello`, gains `output-ticks`: this harness takes `watch-output-ticks` ([Output ticks](#output-ticks))
- `features`, on `hello`, gains `nav-tree`: this harness sends `nav-root` and `nav-microspace` ([Navigation tree](#navigation-tree))
- `features`, on `hello`, gains `nav-levels`: this harness takes `nav-open`, `nav-close` and `nav-hidden`, and sends `nav-level` ([Levels](#levels))
- `features`, on `hello`, gains `resume-go-all` (mitp 8.32.0): `resume-go` takes `"all":true`, a bare go that also starts every held entry whatever it was held for (`cap` and `locked` still refuse)
- `features`, on `hello`, gains `prepare-cold` (mitp 8.35.0): this harness takes `prepare-cold` ([Compacting before a cold event](#compacting-before-a-cold-event))
- `features`, on `hello`, gains `reminders` (mitp 8.11.0): this harness lists the agents' reminders and takes `reminder-cancel` ([Reminders](#reminders))
- `features`, on `hello`, gains `reminder-calls`: this harness runs a reminder's `call` and lists `call`, `timeout`, `last_exit` and `running` ([A reminder that runs a call](#a-reminder-that-runs-a-call))
- `features`, on `hello`, gains `mcp-token` (mitp 8.11.0): this harness takes `mcp-token` and sends the MCP sign-in lines to the stdio client ([MCP sign-ins](#mcp-sign-ins))
- `features`, on `hello`, gains `processes`: this harness runs the microspaces' declared processes and sends `processes` ([Declared processes](#declared-processes))
- **Not to every client,** the place's events ([Place](#place)): `{"type":"place-changed","place":{...},"why":null}` to the local client and the source's clients; `{"type":"place-offered","device":"d1","device_name":"iPhone"}` to the local client
- `host`, on `hello` (optional, to local and remote clients alike): the Mac the harness runs on, so a client can group windows by Mac however it reaches them (a LAN name or a Tailscale one)
- `agent_colors`, on `hello` (optional, to local and remote clients alike): the agents' pinned colours
  - an object of an agent's start stamp (the leading date-time of its folder name) to a palette name
  - the macrospace config's `[macroscope.agent-colors]`, as written: the client makes sense of it, and ignores a name it doesn't know
  - absent when none are pinned, in an anonymous harness, and from an older harness
  - sent at connect only
  - not a feature: absent means no pins
  - a value of `none` pins the agent to no colour
- `agent_color_default`, on `hello` (optional, to local and remote clients alike): the colour of an agent with no pin
  - the macrospace config's `[macroscope] agent-color-default` string as written: `none` (no colour) or `auto` (the hash); the client makes sense of it
  - absent when unset (read as `auto`), in an anonymous harness, and from an older harness
  - sent at connect only
  - not a feature
- `color`, on `hello` (optional, to local and remote clients alike): the window's colour, the macrospace config's `[macroscope] color` string as written (a palette or system name, `none`, `#RRGGBB` or `#RRGGBBAA`: the client makes sense of it, and ignores one it doesn't know); absent when unset, in an anonymous harness, and from an older harness. Sent at connect only: the harness does not watch the config
  - `id`: stable for the Mac across launches, reboots and networks, and the same for every harness on it: FNV-1a (64-bit) of the hardware UUID (`IOPlatformUUID`, upper case), as 16 lower-case hex digits; the raw UUID is never sent
  - `name`: the Mac's computer name, for display (`scutil --get ComputerName`, as System Settings › General › Sharing shows it)
  - each is read once at start-up; one that can't be read is left out, and `host` too when neither can
- `session-started` follows the starter's `started` reply, with the session's first `summary`
- `session-updated`: the session's `summary` changed ([Summaries](#summaries)); it replaces the last one whole
- `session-ending`: the session has ended, and its instance is on its way out (saving, then exiting, or killed after the stop timeout). From here the session is gone from `list` and takes no requests; an agent's on-idle queue goes with it, unsent. Not sent when the instance exited by itself. For an agent session going down for a `stop-agent` or a `restart-agent`, it comes once MICA has exited or been killed, with `session-ended` straight after; until then the session is in `list`
- `session-ended`: the session is fully gone: its instance has exited and its whole process group has been killed. Anything it wrote is on disk, so a new session may resume its conversation at once. `code` is the instance's exit code (absent: killed by a signal)
- An instance the harness could not kill (the signal refused) is never seen to exit, so its session gets `session-ending` and no `session-ended`
- `reason`, on both:
  - `stopped`: a client sent `stop` (the requester's `stopped` reply comes first)
  - `exited`: the instance exited by itself (`session-ended` alone)
  - `last-watcher-left`: its last watcher detached, or was dropped after the grace period. It never ends a viewer, an editor, a standing agent or a kept-awake one (175802)
  - `shutdown`: the harness is stopping
  - `conversation-deleted`: MICA deleted the agent session's current conversation, and exits; nothing restarts it, and a client drops the session rather than showing it ended ([Agent sessions](#agent-sessions))
  - `restarting`: MICA asked to be restarted (`restart-requested`) and exits; the harness relaunches it, and `session-ending` and `session-ended` carry `replaced_by`, the new session ([Agent sessions](#agent-sessions))
  - `switching`: MICA switched to another agent (`switch-requested`) and exits; the harness starts that agent in a new session, and `session-ending` and `session-ended` carry `replaced_by`, the new session (absent if it could not start) ([Agent sessions](#agent-sessions))
  - `idle`: the harness ended an agent another agent started, after it sat idle for `end-idle-after-minutes` ([The idle end](#the-idle-end)); a client treats it as an end the harness made, and mail starts the agent again
- `microspaces-changed`: the list of microspaces changed (on disk, an anonymous harness's folders, or a microbox's mail recipient); `items` is the whole new list, as `microspaces` gives it ([Listing microspaces](#listing-microspaces))
- `show-window` (112416): an agent asked to see a viewer alone in a new window (`open-file-viewer` with `window`, [Agent sessions](#agent-sessions)); `session` is the viewer's
  - it follows the viewer's `session-started` when the viewer is new, and comes alone when the file is open already
  - it is live only: a client that connects later never gets it
  - a remote client's resume resends it, like any line it missed ([Over the network](#over-the-network))
- `mail-waiting`: mail waits for an agent that the harness can't prompt ([Mail prompting](#mail-prompting)); `mail-cleared`: that mail no longer waits (posted, or gone). A new client gets every `mail-waiting` standing, right after `hello`. A client back with a catch-up (`caught_up` `replay`, [Over the network](#over-the-network)) gets them again, after its sessions' catch-ups: it may have missed a `mail-cleared`, so it drops the marks it had when it reads that `caught_up`
- `usage-limits` (no `session`): the account's usage figures, exactly MicroProtocol's `usage-limits` event (fx-microprotocol's usage-limits.md, "Account-wide"), for a client that watches no session too:
  - the harness keeps the latest of each `source` from any agent session's MICA, the one that `UsageLimits::supersedes` the held (the greater `observed_at`; a tie goes to the later arrival), so an older set from a slower session replaces nothing
  - a new client gets each held set right after the `mail-waiting`s; a newer set goes to every client when it arrives
  - nothing is sent until some MICA has reported figures
  - the session's own `event` carries the line as before
  - **one Claude account** (mitp 6.12.0): a `claude-subscription` set is kept and sent only when its `account` (absent: `default`) is the active one in `$(user-state)/claude-accounts.json`, so a MICA still on the old account until its next turn is not heard; when `active` changes, the held set is dropped and the new account's last one on file (`usage-limits.json` or `usage-limits-<name>.json`) goes to every client, or nothing until a MICA reports; a client still shows the old figures until then
- `usage-spend` (no `session`, mitp 6.9.0): the account's spend, exactly MicroProtocol's `usage-spend` event (the same usage-limits.md), kept and sent as `usage-limits` is: the latest of each `source`, the one that `UsageSpend::supersedes` the held (the greater or equal `fetched_at`, so a tie goes to the later arrival); each held one to a new client right after the `usage-limits`, and a newer one to every client when it arrives; only the active Claude account's, as for `usage-limits` (on a switch, from `usage-spend.json` or `usage-spend-<name>.json`)
- `pacing` (no `session`, mitp 6.16.0): the pacer's state, exactly MicroProtocol's `pacing` (fx-microprotocol's pacing.md): the policy and any override, the speed, the slots and each window's; a last value, sent to every client when it changes and to a new client right after the `usage-spend`s ([Pacing to the quota](#pacing-to-the-quota))
- `claude-accounts` (no `session`, mitp `emergency_provider::ClaudeAccounts`): every Claude account's newest figures and spend, and the emergency providers named; a last value, sent when it changes and to a new client right after the `pacing` ([The emergency provider](#the-emergency-provider))
- `scheduled-prompts` (no `session`, mitp 7.18.0): `{"type":"scheduled-prompts","microspace":"ms","prompts":[...]}`, a microspace's whole list of reminders; sent when it changes, and to a new client right after the `claude-accounts`, one per microspace that holds any ([Reminders](#reminders))
- `nav-root` and `nav-microspace` (no `session`), once `hello` names `nav-tree`: the sidebar's rows, as maha builds them; to a new client right after the `scheduled-prompts`, then what differs, at most once a second ([Navigation tree](#navigation-tree))
- `nav-level` (no `session`), once `hello` names `nav-levels`: one open row's children, to each client that has it open ([Levels](#levels))
- `processes` (no `session`), once `hello` names `processes`: every declared process, whole; sent on each change, and to a new client right after the tree, when any is declared ([Declared processes](#declared-processes))

**To a session's watchers,** its own traffic:

```json
{"type":"event","session":"s1","payload":{"type":"title","activity":"idle"}}
{"type":"diagnostic","session":"s1","text":"[a line of MICA's stderr]"}
{"type":"gate-resolved","session":"s1","gate":"approve"}
```

- `event`: one line from the instance, exactly as it sent it
- `diagnostic`: free text from the instance: a line of its stderr, or a stdout line that isn't JSON
  - a viewer's or an editor's stderr line is a log line at the harness's level (`FX_LOG_LEVEL`)
  - only its warning, error and critical lines, and any line that isn't a log line, reach the watchers; the rest go to the harness's log
- `gate-resolved`: a watcher answered the gate (below); every watcher, the answerer too, closes it


## A session's life

- **Start:** the harness launches the instance at the location; the starter watches from its first line
- **Attach:** a client joins a running session; it gets `attached`, then the kind's catch-up, then live traffic
- **Detach:** one watcher leaves; the session carries on for the others; when the last one leaves, the session ends at once. A `viewer` or an `editor` is the exception: it stays open with no watcher at all, until it is stopped ([Viewer sessions](#viewer-sessions), [Editor sessions](#editor-sessions))
- **Stop:** ends the session for everyone, at once
- **A silent drop:** a client whose transport drops without a goodbye (the phone suspended, the network lost) keeps its sessions for the grace period (`--watcher-grace`, two hours: long enough for a phone asleep between glances, so a notification's tap gets only what it missed). At most four lost clients are held at once: when another is lost, the one lost longest counts as gone at once, so clients that never come back hold only so much (each one's resume log is bounded too). Coming back within the period brings it back: over HTTP, by reopening its stream, which resends what it missed if it says how much it had and the harness still has the rest ([Over the network](#over-the-network)), else gives it `attached` (with no `req`) and the catch-up for each session it watches, as if it had just attached. After the period it counts as gone, and detaches from everything. Over stdio there is no silent drop: stdin closing stops the harness. A clean goodbye detaches at once
- **The instance ending** ends the session (`exited`), and the session ending ends the instance: `session-ending` goes out, its input is closed, and if it hasn't exited within the stop timeout its whole process group is killed. Once it has exited (and whatever it left in its process group has been killed with it), `session-ended` goes out. The same rules hold for every kind


## Summaries

Each session carries a `summary`: a small object saying what it is doing, enough for a list of sessions (a phone's) without attaching to each. It comes in `sessions`, on `session-started`, and in a `session-updated` to every client whenever it changes.

- **Coalesced:** at most one `session-updated` per session a second; a change within the second waits for its end, and only the latest summary goes then (a change and its undoing within the second send nothing)
- **Whole:** each one replaces the last; a field that is absent is unknown or doesn't apply
- **Open:** a client ignores a field it doesn't know, and a kind may add fields
- **Clipped:** an agent's free text is cut for a row of a list, so one huge or many-line value can't swell it: `title`, `activity`, `provider`, `progress.label` and `pending.command` have each run of whitespace (newlines too) made one space and are cut to 200 characters, the last `…`; a key or a path is never rewritten, only left out (unknown) when too long to be real: `conversation` over 200 characters, `cwd` over 1024 (macOS's `PATH_MAX`); `shells[].command.text` is already a command's first line, cut to 120. The session's own `event` lines are whole: a client shows the full text (an approval's command, say) from those

**Every kind's:** `on-screen`, `true` while some client has the session in focus ([Phone notifications](#phone-notifications)); absent otherwise.

**An agent's:**

| Field                   | Meaning                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                              |
| ----------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `state`                 | `working` (a turn in progress), `paused` (MICA is away), `idle` (at its prompt), `limited` (at its prompt, stopped by a usage limit), `waiting` (on an answer to MICA's question) or `approval` (on an approval); absent while MICA starts up                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| `status`                | the agent's one state, mitp's `agents::AgentStatus` token (fx-microprotocol's docs/agent-status.md), worked out by maha from this summary's other fields (`agent_ending`, `state`, `step`, `stop`, `tool`, `mail`, `limit.kind`, `held`) by the table of the suite's design `2026-12-01-agent-states-design.md`; a restart's new session (a `restart-agent`'s, or MICA's `/restart`) says `restarting`, not `starting`, until MICA's first `state`; always present                                                                                                                                                                                                                                                                                                                                                |
| `limit`                 | while `limited`, the limit: `{kind, resets_at?, topup?}` (fx-microprotocol's `limits::LimitSummary`: `kind` `window`, `credit`, `cap` or `other`; `resets_at` epoch seconds; `topup` `true` when topping up lifts it sooner); absent otherwise                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       |
| `tool`                  | `true` while a tool call is open and `state` is `working` (an open approval or question decides `state` first); absent otherwise; a call opens at its `tool-banner` and closes at the `tool-result` with the same `call` (several may be open); every open call closes at the `prompt` gate and at a `hello`; the apps wait a second before showing it (design: the suite's design `2026-11-30-working-indicator-model-or-tool-design.md`); `open_call` goes with it, naming the oldest open call: `tool` (its name, lower-case letters, digits and hyphens), `call` (its id, for the transcript row) and `more` (how many other calls are open, left out when none); a call whose banner has no valid name or an id too long is not named but counts in `more`; none named, no `open_call` (114831, mitp 8.43.0) |
| `activity`              | MICA's last `title.activity` (`working`, `idle`, `away`, `question`, `approval`)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                     |
| `step`                  | MICA's last `title.step`, what it does beyond its activity (mitp 7.15.0: `compacting`, which makes `status` `compacting` while `state` is `working`); absent when MICA gives none, or one too long to be real                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| `gate`                  | the gate open now, unanswered (`prompt`, `approve`, `reply`, `shell`)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                |
| `title`                 | the conversation's id, its short name (`conversation-changed.id`)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                    |
| `conversation`          | the conversation's stamp (`conversation-changed.stamp`); before MICA's first, the one the harness started it on (a restart's, a resume's, mail's), so a client finds the agent's row from `session-started` on and makes no nameless one for a `/restart`'s replacement, which it is told of before the `session-ending` that names it                                                                                                                                                                                                                                                                                                                                                                                                                                                                               |
| `provider`              | the provider's name (`provider-changed.name`)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| `tier`                  | the tier the agent's model resolved from, as MICA last told it (`provider-changed.tier`, fx-microprotocol's docs/model-tiers.md); before MICA's first `provider-changed`, its `meta.json`'s pin (left out when over 200 characters); absent when it has none, and when MICA's `provider-changed` carries none (an older MICA)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| `provider_display_name` | the provider's name for people, as MICA last told it (`provider-changed.display_name`, mitp 7.17.0); absent when MICA sends none (an older MICA) or one over 200 characters                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                          |
| `model`                 | the model MICA runs, as it last told it (`provider-changed.model`, mitp 7.17.0); absent when MICA sends none (an older MICA) or one over 200 characters                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                              |
| `account`               | the name of the account MICA runs under, as it last told it (`provider-changed.account`, mitp 6.17.0, fx-microprotocol's docs/claude-accounts.md): a name only, never an email, path or token; untrusted text, so it is kept only when it is a valid account name (`claude_accounts::is_valid_name`: lower-case ASCII letters, digits and hyphens, not starting with a hyphen, at most 32 bytes) and otherwise left out, never cleaned up and shown; absent when the last `provider-changed` carries none (an older MICA, or a provider with no accounts) or an invalid one                                                                                                                                                                                                                                          |
| `usage_limits`          | whether the provider reports the account's usage, as the last `provider-changed` said (`provider-changed.usage_limits`): `true` for the subscription, `false` for an API key; absent when it says nothing (an older MICA) or not a bool; the pacer reads it (absent counts as the subscription); maha's own, not in mitp's `SummaryFields`, so clients may ignore it                                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| `cwd`                   | MICA's working directory, as MICA reports it (`cwd-changed.cwd`); until MICA's first `cwd-changed`, the start payload's `cwd`, normalised, so a new agent started in a subfolder shows there at once (never after it, even when MICA's is left out for being over 1024 characters)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                   |
| `home`                  | the agent's home, where its working directory returns (`cwd-changed.home`, fx-microprotocol's docs/agent-home.md); until MICA tells one (an older MICA never does), the start payload's `home`, normalised, when the agent was started with one and MICA has sent no `cwd-changed`, else its `meta.json`'s `home` (left out when over 1024 characters), else the root `.`; present for a folder agent started with a `home` from its first summary, and for any folder agent once its conversation is known (from MICA's first `conversation-changed`)                                                                                                                                                                                                                                                               |
| `package`               | the agent's package, its path from the microspace root (`docs/engineer.agent`), read from disk with its starter and role once its conversation is known: a resume's, a restart's or mail's from its `session-started`, before any output. A new agent's, before then, is the package its start's `name` makes: `<home>/<slug>.agent` (`engineer.agent` with no `home`), so its row has its name at once. The one on disk wins once it has a package; a start that fails, or whose package is not listed yet, keeps the made one, and a few later outputs read it again (items 113131, 150942). Absent for an agent in the old store                                                                                                                                                                                                                                                                                   |
| `progress`              | the agent's own progress, `{done, total?, label?, at}`, as MICA last sent it (`agent-progress.progress`, passed on undecoded: fx-microprotocol's docs/agent-progress.md); absent while none, and once cleared                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| `pending`               | `{command, ask, choices?, default?}` while an approval is open and unanswered (`command`, what MICA asks to run; `ask`, the gate's id, as `approve` and `decide` take it; `choices`, the gate's choices, each `{id, label}`, and `default`, the default choice's id, when MICA's `approve` line offered them, as `decide`'s `choice` takes them); absent once it is answered, and after a MICA restart                                                                                                                                                                                                                                                                                                                                                                                                               |
| `output_at`             | the time of MICA's last output line, RFC 3339 in the Mac's local offset, truncated to the minute (`2026-11-20T13:05:00+11:00`: the seconds are always `00`, so a working agent doesn't change its summary every interval); a history replay (`history-begin`, `history`, `history-done`) doesn't count; absent before MICA's first line                                                                                                                                                                                                                                                                                                                                                                                                                                                                              |
| `mail`                  | how many macromail messages wait for this session's conversation, or were posted to it ([Mail prompting](#mail-prompting)); absent when none                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                         |
| `queued`                | the lines waiting for its next `prompt` gates ([The on-idle queue](#the-on-idle-queue)); absent when none                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                            |
| `stop`                  | the agent's stop mark, mitp's `agents::Stop`: `{state, by, at}`, `state` `pending` (stops after its current tool call) or `stopped`; absent when it has none ([Stopping an agent after its turn](#stopping-an-agent-after-its-turn))                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                          |
| `held`                  | `pace` while a harness line waits for the pacer's slot ([Pacing to the quota](#pacing-to-the-quota)), or while a window-limited agent's resume try waits for one (its `status` then `paused-by-pacer`, not `paused-till-reset`); absent otherwise                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                    |
| `pausing`               | `true` while a `pause` is going ([Pausing](#pausing)); absent otherwise                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                              |
| `can_unpause`           | `true` while it is `paused` and its MICA takes `unpause` (its `hello` `features` names it); absent otherwise ([Pausing](#pausing))                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                   |
| `dismissed`             | the id of its open ask (as `decide` and `dismiss` take it), once a device dismissed that ask's notification; absent otherwise, and once the ask ends or another replaces it ([Dismissing](#dismissing))                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                              |
| `starter`               | who started the agent: another agent's address (`CODE/NAME`, its current name) or `STARTER_FELIX`; from its `meta.json`, absent for an agent that predates it                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                |
| `role`                  | what the agent is for, any role name (`code-reviewer`, `designer`; the old `coding`, `design`, `review`, `other`), from its `meta.json`; absent when it has none                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                     |
| `starred`               | `true` while the agent is starred (its own `/star`; `/unstar` takes it off): from its conversation's `meta.json`, read again at once on a `conversation-changed` (a switch), and then as MICA's `meta-changed` says ([Starred agents](#starred-agents)); absent otherwise, never `false`                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                             |
| `stay_awake`            | `true` while the agent stays awake (its own `/stay-awake`; `/allow-sleep` clears it), as MICA's `meta-changed` says; absent otherwise, never `false` ([Pausing](#pausing))                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                           |
| `standing`              | `true` when its microspace's `[agents] standing` names the agent's conversation, as read at each `conversation-changed`; absent otherwise, never `false` (081024: a window close leaves it running, as a kept-awake one)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                             |
| `can_stay_awake`        | `true` when its MICA's `hello` `features` names `stay-awake`; absent otherwise ([Pausing](#pausing))                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| `shells`                | its open shells, in order, each `{name, sandboxed, busy}`, with `label` when the agent named it, and `command`, `queued` and `uncollected` when it holds commands ([Folder sessions: shells](#folder-sessions-shells)); `[]` before the first starts                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                 |

- An unanswered gate decides first: `approve` is `approval`, `reply` (MICA's question) is `waiting`, whatever the `activity` (MICA's title stays `working` while it asks). `session-updated` goes when such a gate opens and when it is answered
- A usage limit comes next: MICA's last `limit` event (fx-microprotocol's limits.md) set, and MICA at its prompt (`idle`), is `limited`; the event is also relayed to watchers as a last value, so a joiner gets it, and its bare form (no `limit`) lifts it
- Otherwise `state` reads `activity`: `working` is `working`, `away` is `paused`, `idle` is `idle`, `question` is `waiting`, `approval` is `approval`; an activity newer than this harness is `working`
- Before MICA's first `title`, the open gate says it: `prompt` is `idle`, `shell` is `working`. With no gate open either, MICA is starting up and nothing is known yet, so `state` is absent (a client shows the session as starting)
- A session going down lists its `agent_ending` and `status` (`exiting`, `restarting`); `session-ending` marks its leaving the list

**A terminal's:** `rows` and `cols`, its size; `controller`, the id of the client in control of the size (`null`: no one; compare `hello.client`); `paused`, its paused label, `true` or `false` ([Pausing](#pausing)); `running`, `true` while the shell runs a command (from its OSC 133;B to the next prompt's OSC 7, as macroscope's ZDOTDIR shim sends them; always `false` for a shell that sends neither); and `cwd`, the shell's working directory as an absolute path, when the shell reports it (OSC 7, `ESC ] 7 ; file://HOST/PATH`, as zsh and bash on macOS send on each prompt).

**The mover's:** `held`, how many messages it holds now; `dismissed`, `held`, once a device dismissed its notification, until it holds none ([Dismissing](#dismissing)).

**A viewer's:** `path`, its file, relative to its microspace's root; `microspace`, that microspace's location; and `state`, the process's last `viewer-state` (`ok`, `missing`, `refused`, `too-large`, or whatever it says), absent until its first.

**An editor's:** `path` and `microspace`, as a viewer's; `state`, the process's last `editor-state` (`ok`, `merging`, `save-failed`, `read-only`, or whatever it says), absent until its first; and `unsaved`, `true` while edits wait to be saved (the text's revision is past the file's), absent otherwise.

**No agent fields on a view:** a viewer or an editor runs no agent, so its summary has no `conversation`, `agent`, `agent_summary`, `agent_ending`, `starts_with` or `starred` (they were the file agent's, before the one-kind-of-agent design). An agent on a file is an agent session, with an agent session's summary ([File sessions](#file-sessions)).


## Listing microspaces

`{"type":"microspaces"}` gets `microspaces`, whose `items` are every microspace in the macrospace, each with its `location` (as a session's) and `name` (its folder's name), and its mail recipient (below), in walk order. The folders on the way to them are their locations' parent paths: a tree of folders and microspaces needs nothing more. The harness walks the root afresh for each request, as the suite's design repo's macrospace design says ("The walk"), so the list is the one FXMacroscope's sidebar and fx-macromail find:

- from the root, in name order (code-point order), never following a symlink (a `.microspace` that is a symlink doesn't count either)
- it skips every directory whose name matches one of the config's `exclude` patterns ([The config](#the-config): the macrospace's files over the user's; fnmatch, case-sensitive); with no `exclude` in any file, or a file that won't read: `".*"`, `"__*"`, `"node_modules"` and `"target"`
- a microspace is a directory that directly holds a `.microspace/` directory; the walk doesn't go inside one, so a microspace holds no other
- the root is never one, and there is no depth limit

An anonymous harness walks nothing: its `items` are the listed folders, in order of location ([Anonymous](#anonymous-no-macrospace)).

**Scratch microspaces come last,** in every harness, anonymous or not: each with `"scratch":true` and its `location` its absolute path ([Scratch microspaces](#scratch-microspaces)).

**The mail recipient:** from the mover session's latest `microboxes` report, matched to the microspace by its microbox's `path`, so a client needs no mover session of its own to show it ([Mail prompting](#mail-prompting)):

- `recipient`: the conversation the microbox's mail goes to, as its stamp (`2026-11-07-152536+1100`, which a rename doesn't change); match it to a `conversations` item's `stamp`
- `nominated`: `true` when the human nominated it, `false` when it follows the conversation he last used; given with `recipient`, and only then
- both are absent when the microspace has no microbox, its microbox has no recipient, or no mover has reported yet; an anonymous harness runs no mover, so its items never have them

**Kept current:** the harness lists the microspaces again every 10 seconds while clients are connected, and after each `microspaces` reply; when the list differs from the one the clients were last told, every client gets `microspaces-changed` with the whole new list (the requester too, after its reply). A mover report that changes a `recipient` or `nominated` sends it at once, with no walk. So a client asks `microspaces` once, after `hello`, and then follows `microspaces-changed`. In an anonymous harness this also tells of a folder gaining or losing its `.microspace/` (`plain`), besides `add-folder` and `remove-folder`.


## Making a microspace

`{"type":"make-microspace","location":"some/folder","address":"code"}`, from any client, makes an existing folder of the macrospace a microspace with its microbox, so it has an agent and mail. `address` is optional; `microspace-made` names the one used:

```json
{"type":"make-microspace","req":"r21","location":"some/folder"}
{"type":"microspace-made","req":"r21","location":"some/folder","address":"folder"}
{"type":"microspaces-changed","items":[...]}
```

**Checked first**, so nothing runs if anything would fail; a refusal is an `error` whose `message` the client can show as it is:

- `location` is a folder within the macrospace, as a session's (relative to the root), and exists
- it is a folder: neither it nor any folder on the way to it is a symlink or a file
- it isn't the macrospace root, and isn't excluded (the root's `exclude` patterns, as [the walk](#listing-microspaces) uses), nor within an excluded folder: it would never be listed
- it isn't within a microspace, and holds none: a microspace holds no other
- it isn't a microspace already
- the address is letters and digits only, after lowercasing; with none given, it is the folder's name, lowercased, letters and digits only (`Code Base` gives `codebase`); a name with no letters or digits needs one given
- the address is free: not one of `fx-macromail addresses`
- no make is under way for the folder, or for a folder within it or holding it

**Then, in the folder**, off the harness's main thread:

1. `fx-microharness --init microspace`: the `.microspace/`
2. `fx-macromail init --microbox . --address CODE`: the microbox, its `.microspace/mail/`
3. the mover session, if running, walks again (`{"type":"restart"}`), so mail to the new address is found at once
4. the requester gets `microspace-made`, then every client gets `microspaces-changed` with the new list

**When a step fails**, the requester gets an `error` with the step's own message. If the `.microspace/` was made but the microbox wasn't, the message says so, and every client gets `microspaces-changed` (the folder is a microspace now). A folder with a `.microspace/` but no `.microspace/mail/` is half made: `make-microspace` on it again runs step 2 alone. A microspace has mail when its `.microspace/mail/` is a folder (fx-macromail 2); an old `.microbox/` is nothing to the checks.

An anonymous harness refuses `make-microspace`: it has no macrospace, and no mail.


### Browsing for a folder

A client that can't browse the Mac's disk (a phone) finds a folder to make a microspace with `list-folders`, from any client; FXMacroscope's folder picker needs none of it:

```json
{"type":"list-folders","req":"r22","location":"some"}
{"type":"folders","req":"r22","location":"some","folders":[{"name":"folder","location":"some/folder","eligible":true},{"name":"ms","location":"some/ms","eligible":false,"reason":"some/ms is a microspace already"}]}
```

- **`location`:** relative to the macrospace root, as a session's; absent, `""` or `"."` is the root. The reply gives it normalised (`.` for the root). It must be reachable as `make-microspace`'s folder must: within the macrospace, existing, no symlink or excluded folder on the way; else an `error` says why. A location inside a microspace, or a microspace itself, may be listed: every folder in it is then ineligible
- **`folders`:** its subfolders, in walk order (code-point order of names): only real folders, never a symlink, an excluded folder (the root's `exclude` patterns) or a dot-folder, whatever the patterns say. Each has its `name`, its `location` (to send back as the next `list-folders`'s or `make-microspace`'s), and `eligible`
- **`eligible`:** `make-microspace` would take it, by the same checks, but for the address (which the make settles: the folder's name may need one given). A half-made folder (a `.microspace/` but no `.microspace/mail/`) is eligible: making it finishes it
- **`reason`:** given when not eligible, the message `make-microspace` would refuse it with, for a human: a microspace already, inside one, holding one, a `.microspace` that isn't a folder
- **Browsing down:** an ineligible folder may still hold eligible ones (one holding a microspace, say), so a client lists any folder on request; only inside a microspace is everything ineligible
- Answered at once, in the harness's main thread: one folder's entries, and a walk below each that isn't a microspace, as `microspaces` walks. An anonymous harness refuses it, as it refuses `make-microspace`


## Browsing folders and conversations

Any client may read a folder's entries and a conversation's history, as fx-microprotocol's browse.md says; the types are its `browse` module's. Each answer goes to the requester alone, and a request it won't serve gets a `browse-refused` with a `reason` (`outside`, `not-found`, `not-a-folder`, `bad-path`, `bad-cursor` or `failed`) and a `message`.

**The bound:** the macrospace. In a "(no macrospace)" window the bound is the folders it lists; a scratch microspace is a bound too.

- **No link is followed below the base:** the path is walked a folder at a time, and a link on the way is `outside`, its message naming where it leads
- **A base the window doesn't serve** is `outside` too

**`list-dir`:** `microspace` is a location as elsewhere, `path` is relative to it (default `.`; an absolute path, or one climbing above the base, is `bad-path`).

- **Order:** folders and microspaces first, then files, each group by name, ignoring case
- **Dot files:** left out, unless `dot_files` is true
- **Entries:** `kind` is `folder`, `microspace` (a folder holding `.microspace`), `file` or `other`; a link is `other`, whatever it leads to; `size` is 0 for a folder; an entry the disk won't describe still lists, with `modified` empty and `size` 0

**`conversation-history`:** `conversation` is a conversation's name, or its stamp alone (so an inactive agent's history can be read before it starts), `microspace` the one that holds it.

- **No `microspace`:** every listed microspace is searched; one holder serves it, and two or more refuse with `not-found`, the message naming them
- **A page** is read as MICA's replay is: the current segment, the same tail rule (a page never starts on a tool call, an approval or a tool result), the same field cap (long text cut, `truncated` set) and no `native`. The caps are the microprotocol defaults, as the harness reads no MICA config
- **Paging:** the first page is the newest; `before` is an opaque cursor for the next older page, present only while `more` is true. A cursor of another conversation, or of a segment a compaction has since replaced, is `bad-cursor`
- **A conversation with no entries yet** is an empty page
- **The page's `conversation`:** an old agent folder's name, or (a package's record, in its `conversation/`) the name asked for; a cursor is tied to the stamp either way


## Scratch microspaces

Scratch agents belong to no project. They share **the one scratch microspace**, `scratch/` in the **scratch macrospace**, `$(user-state)/scratch/` (`~/.local/state/fx-agents/scratch/scratch/`), both made on first use, as MICA's `--scratch` makes them; each `scratch-new` is a new agent in it. The spec is fx-microprotocol's scratch.md (`microprotocol::scratch`, its templates). Older folders there, one per start (`2026-11-14-scratch-101500`, `2026-11-14-trip-plans`), are merged into `scratch/` at each harness start, then put in the Bin; one with an agent in use waits for the next start, and is listed till then as a scratch microspace of its own.

- **Served always,** beside the harness's own microspaces, and by an anonymous harness too: its rows come last in `microspaces` and `microspaces-changed`
- **A scratch row:** `"scratch":true`; `location`, the microspace's absolute path (as a session's there, and a `conversations` request's); `name`, its folder (`scratch` for the one scratch microspace, listed last of all)
- **No title:** a client shows a row by its `name` and lists its agents (`conversations` with its location)
- **Sessions there** start like any other, by that location (or a folder inside it); its agent is a microspace's, never `--anonymous`

```json
{"type":"scratch-new","req":"r30","name":"Trip plans"}
{"type":"microspaces-changed","items":[...]}
{"type":"scratch-made","req":"r30","location":"/home/user/.local/state/fx-agents/scratch/scratch","name":"scratch","session":"s7"}
{"type":"session-started","session":"s7","kind":"agent","location":"/home/user/.local/state/fx-agents/scratch/scratch"}
```

- **`scratch-new {name?}`:** finds the one scratch microspace, or makes it (`.microspace/` with its config and `AGENTS.md`, and `tmp/`; a missing file written again, none overwritten), then starts an agent session on it with a new conversation, named `name` (MICA's `--name`) when given, the requester its first watcher; `scratch-made` takes the place of `started`, its `location` and `name` the microspace's. A `name` an agent there has already (by its slug) is refused `exists`
- **The order:** every client gets `microspaces-changed` first, then the requester its answer, so the row it names is there
- **No move and no trashing:** no request moves or trashes a scratch microspace; the start's merge empties the older folders into `scratch/` and puts them in the Bin

**Refused** with `{"type":"scratch-refused","req":R,"reason":REASON,"message":TEXT}`, nothing changed but under `failed`:

| `reason`   | When                                                                                   |
| ---------- | -------------------------------------------------------------------------------------- |
| `bad-name` | a name that makes no folder name                                                       |
| `exists`   | `scratch-new`'s `name` is taken by an agent of the scratch microspace                  |
| `failed`   | a step failed on disk (the make, the agent's start); the `message` says how far it got |


### Scratch notes

A scratch note is a markdown file in the one scratch microspace's `notes/` (`~/.local/state/fx-agents/scratch/scratch/notes/`), named by the time it was made, local with its offset: `2026-11-27-104512+1100.md`, then `-2`, `-3` in the same second (mitp's `scratch::new_note`, with `create_new`, so two makers never share one). Its file agent is any file's.

```json
{"type":"scratch-note-new","req":"r31"}
{"type":"microspaces-changed","items":[...]}
{"type":"scratch-note-made","req":"r31","path":"/home/user/.local/state/fx-agents/scratch/scratch/notes/2026-11-27-104512+1100.md","location":"/home/user/.local/state/fx-agents/scratch/scratch","id":"s8"}
{"type":"session-started","session":"s8","kind":"editor","location":"/home/user/.local/state/fx-agents/scratch/scratch/notes","summary":{...}}
```

- **`scratch-note-new {}`:** makes the scratch macrospace and microspace if they are missing (mitp's `scratch::ensure_microspace`: a missing file written, none overwritten), then an empty note, then an editor session on it, the requester its first watcher (it is told it writes, as a `start`'s starter); `scratch-note-made {path, location, id}` takes the place of `started`: `path` the note (absolute), `location` the scratch microspace (absolute), `id` the editor session
- **Refused** with `scratch-refused`, reason `failed` and the harness's words (the disk full, the folder unwritable); a note whose editor didn't start is removed again
- **An empty note is deleted when its editor closes:** once the editor's process has exited (its last save in), if the note's name is one the harness makes (`YYYY-MM-DD-HHMMSS±HHMM.md`, or with `-N` before `.md`: an empty file put in `notes/` by hand, a `.gitkeep` or a note to fill later, is never deleted), its text is empty or only whitespace, it has no conversation (no agent runs on it, no agent's package is attached to it, running or not, and the old store's files index names none for it), and no other session of this harness has it open; deleted outright, not to the Trash: there is nothing to keep
- **And at the start:** the harness deletes the empty notes with no conversation that none of its editors has open (one left by a crash, by an editor whose process ended by itself, or by an editor the harness stopped with); a note changed within the last day is left, since every harness serves the scratch microspace and sweeps at its start, and another may have the note open; so such a leftover waits a day
- **Never swept by age:** a note with text, or with a conversation, stays, however old; tidying is asked of an agent
- **A scratch agent never typed in is archived:** a folder agent of the scratch microspace that no human ever typed in (no `last-human` in its meta), with no name, no star, not a copy, and started since MICA began recording `last-human` (2026-11-24), is archived (by `auto`, as MICA's `--archive-agent`) once its MICA exits; not when the harness shuts down or restarts, or the conversation was deleted
- **And at the start:** the same for one no session holds, quiet (last active, and its folder changed) for more than a day; a younger one may be another harness's, just started; no client is told, as for [the automatic archive](#the-automatic-archive)


## Listing conversations

`{"type":"conversations","location":"ms"}` gets `conversations`, whose `items` are that microspace's agents, each by its conversation (active or inactive), newest first; with no `location`, every microspace's (as `microspaces` finds them, in its order, each newest first). The harness reads the microspace's agent store (`.microspace/agents/`, else `.microspace/convos/`) and the agent packages (`<slug>.agent/` folders anywhere in it, fx-microprotocol's `docs/agent-packages.md`), through fx-microharness's conversation store. It scans the microspace for packages at its first listing (the open) and on `rescan` ([Rescanning for agent packages](#rescanning-for-agent-packages)), not on every listing: a later listing is that scan's agents, each one's meta and lock read afresh, scanned again only when the old store's folders changed or a package's folder is gone; its lookups by id, stamp or name use the scan too, and scan again when one finds nothing. A `location` that isn't a microspace is refused with an `error`. In an anonymous harness the `location` must be a listed folder; a plain folder's conversations are read from its anonymous state dir ([Anonymous](#anonymous-no-macrospace)).

```json
{"type":"conversations","req":"c1","items":[
  {"location":"ms","id":"2026-11-05-100000+1100-tabs","stamp":"2026-11-05-100000+1100","short":"tabs","slug":"tabs","last_active":1793833200,"last_human":1793832600,"active_elsewhere":false,"session":"s1"},
  {"location":"ms","id":"2026-11-03-100000+1100-held","stamp":"2026-11-03-100000+1100","short":"held","slug":"held","last_active":1793660400,"active_elsewhere":true},
  {"location":"ms","id":"2026-11-01-100000+1100","stamp":"2026-11-01-100000+1100","short":"100000","last_active":1793487600,"active_elsewhere":false,"starred":true}
]}
```

(one line on the wire)

- `id`: the conversation's directory name, `<stamp>[-<slug>]`, or a package's path from the microspace root (`docs/notes.md.agent`); `start` takes it (or its stamp) as `conversation`
- `stamp`: its identity, kept across renames; an agent's summary names its conversation by it
- `short`: the agent's display name, never the stamp's time (st-maha-1): its name, else a file agent's file (from the microspace root), else its package's folder name without `.agent`, else MICA's short ID (an old-store agent's `hhmmss`); `slug`: its name, absent when it has none
- `last_active`: when a session last worked on it, as epoch seconds (the meta's `last-active`, else its stamp); absent if none can be read
- `last_human`: when the human last spoke to it (his last message to the agent), as epoch seconds (the meta's `last-human`, written by MICA from 3.12); absent when he never has, or it won't read as a time
- `active_elsewhere`: a MICA outside this harness holds it (its lock is held by a process, probed and never taken); a conversation one of this harness's sessions runs is never active elsewhere, nor one whose stopped MICA is still exiting: an agent session going down for a `stop-agent` keeps its `session` until MICA exits; one ended by a `stop` lists with no `session` between `session-ending` and `session-ended`
- `session`: the session of this harness running it, if any (the agent is active here): an agent session's, for an agent on a folder or on a file
- `about`: a package's file agent's file, its name beside the package (`"notes.md"`); absent for a folder agent's package. An old-store file conversation's file is the object its `meta.json` has (`{"kind":"file","path":"docs/notes.md","file_id":{"device":16777232,"inode":4242},"orphaned":true}`; `orphaned` absent when false); absent for a folder's conversation. An orphan is shown and readable, but nothing starts on it until it is relinked ([File sessions](#file-sessions))
- `starred`: `true` when the agent is starred (its `meta.json`'s `starred`, read with the rest, via fx-microharness's conversation store); absent otherwise, never `false`
- `stay_awake`: `true` when the agent is kept awake (its own `/stay-awake`: its `meta.json`'s `stay-awake`, read with the rest), whether it is active or not; absent otherwise, never `false` (item 013528). An active agent's summary has its own `stay_awake`, from MICA's `meta-changed`
- `starts_with`: for an agent with no `session` here, what a start would run (fx-microprotocol's `agents::StartsWith`: `provider`, `model`, `tier`, `account`): MICA's own resolution (fx-microharness's `microharness-config`) of the microspace's config chain, read once per listing, and the conversation's pins in its `meta.json`; absent for a running agent, an old store's orphan (a lost agent has it, as any agent does), and when it can't be resolved (a config that won't load, a provider it doesn't bind, a `meta.json` that won't read), never the defaults in its place
- `package`: a package's folder, its path from the microspace root (`docs/engineer.agent`); absent for an agent in the old store
- `lost`: `true` for a package's file agent whose file is gone (no file of that name beside the package); absent otherwise
- `copy`: `true` for a package whose stamp another package has (a copy of the folder): since mitp 7.0.0 neither is the original, so both are `copy`, each reached by its `id` alone; absent otherwise
- `clash`: `true` for a folder agent that lost a name clash (an old-store agent keeps its name over a package's, else the earliest stamp keeps it): it lists with no `slug`, reached by its stamp; absent otherwise
- `placed`: when the migration (or a start) put the package somewhere other than where it would have gone, the note saying where and why (`$/tmp/x is not a place for an agent: $/tmp is generated; its package is in $/`), as phase 1 shows its notices; kept while the fallback is the agent's place (through its resumes), and absent otherwise or once the package is moved on purpose: a Reattach, or a move by hand that a rescan sees (fx-microprotocol's `ListingFields::placed`). The agent's summary carries it as well (`SummaryFields::placed`), while its session runs
- `emergency` and `emergency_provider`: as [the emergency provider](#the-emergency-provider) says
- `stop`: the agent's stop mark, running or not (mitp's `agents::Stop`, e.g. `{"state":"stopped","by":"<STARTER_FELIX>","at":"2026-11-30 01:00:00+11:00"}`)
  - absent when the agent has none, and from an older harness
  - an app reads a running agent's from its summary, so this is for an inactive row: Stopped, with Carry On ([Stopping an agent after its turn](#stopping-an-agent-after-its-turn))
  - marks are keyed by stamp, so copies (`copy`), which share one, show the same mark
- `status`: an inactive agent's one state (mitp's `agents::AgentStatus`); absent while a session of this harness runs it (its summary has it), and from an older harness
  - the first that holds wins: `active-elsewhere`; `failed` (its last session ended by itself with a code other than 0, or a signal); `stopped-has-mail` or `stopped` (its stop mark, with or without waiting mail); `exited` (its last session ended by itself with 0); else `inactive`
  - an end by Stop, a close or a shutdown is not recorded; a start clears it
  - the last end is kept in the state file (`harness.local.json`'s `ends`), so it outlives a relaunch
- `mail`: how many of its messages wait for it; absent when none, and from an older harness
- a package's `about` names its file from the microspace root (its `agent.json` names it beside the package), `orphaned` when the agent is `lost`
- a `copy` lists with no `session` and never `active_elsewhere`
- archived conversations (`z_archive/`) are never listed
- no broadcast tells of a change: a client asks again when it wants the list fresh (on showing it, and after a `session-ended`, or a `session-updated` whose `conversation` changed)


## Rescanning for agent packages

`{"type":"rescan","req":"r1","location":"ms"}` from any client scans the microspace again (after a move, a copy or a `git pull` it can't see) and answers `{"type":"rescanned","req":"r1","location":"ms","agents":5,"notices":1}`: `agents` counts its unarchived agents (the old store's and the packages, copies included), `notices` those that are `lost`, a `copy`, a name `clash` or `placed` elsewhere. A microspace's old store is migrated to packages (fx-microharness's conversation store, `Store::migrate`) the first time the harness lists it (a `conversations` with no `location` lists, and so migrates, every microspace, not only the open ones; an agent a live session holds stays until the next try), rescans it, starts or resumes an agent in it, before any agent there is resumed; each agent moved is audited (`agent`, `event` `moved`). It is always followed by the refreshed listing, a `conversations` with no `req`, of that microspace alone, as at an open. A `location` that isn't a microspace is refused with an `error`. A package moved, copied or added since the last scan shows only after a rescan; it is for a client's "Rescan" button, and the counts. `hello`'s `features` names `agent-packages` when the harness takes it.

- **An agent whose package moved:** a rescan of any microspace also checks every folder agent the harness runs, wherever its home, for a package no longer in its microspace
  - so a client may rescan only the destination
  - moved to another microspace: the agent restarts there, between turns, its `cwd` the folder now holding its package (`session-ending` and `session-ended` `restarting`, with `replaced_by`)
  - its name taken there: it yields to `<name>-2` (or the next free number) before the restart
  - a stop on it goes with it: it is still stopped there
  - a package copied, not moved, keeps its stamp: while one copy is still at home, the agent stays there
  - gone from the macrospace: the agent is stopped, between turns (`stopped`)
  - moved within the microspace: left to MICA, which follows its own package


## A new agent from a copy

`{"type":"new-agent-from-copy","req":"n1","location":"ms","path":"docs/tabs.agent"}` from any client gives a copy (a package with another's stamp, `copy` in the listing) a new identity, by MICA's `fx-microharness --new-agent-from-copy PATH`.

- **`path`:** the package's `id`, its path from the microspace root
- **The reply**, to the requester alone, then a `conversations` of that microspace with no `req`:

```json
{"type":"new-agent-made","req":"n1","location":"ms","path":"docs/tabs.agent","conversation":"2026-12-02-120000+1100"}
```

- **`conversation`:** the new stamp
- **Refused** as an `error` with a `reason`: `not-found` for a path that is not a package the microspace lists; `held-elsewhere` for one a session holds
- **MICA's other refusals:** an `error` with its text and no `reason`
- `hello`'s `features` offers it as `new-agent-from-copy`


## Attaching an agent to a file

`attach-agent` makes an agent a file's agent; `detach-agent` makes it a folder agent again (fx-microprotocol's `docs/agent-packages.md`). Both come from any client.

```json
{"type":"attach-agent","req":"a1","location":"ms","agent":"2026-11-05-100000+1100","path":"docs/notes.md"}
{"type":"agent-attached","req":"a1","location":"ms","agent":"2026-11-05-100000+1100","path":"docs/notes.md","package":"docs/notes.md.agent"}
{"type":"detach-agent","req":"d1","location":"ms","agent":"2026-11-05-100000+1100"}
{"type":"agent-detached","req":"d1","location":"ms","agent":"2026-11-05-100000+1100","package":"docs/untitled.agent"}
```

- **`agent`:** the agent's stamp; **`path`:** the file, from the microspace root
- **Attach:** the package is renamed `<file>.agent` beside the file
  - its `agent.json` `about` becomes the file's name; its `meta.json` gets the file's `file_id`, `file_hash` and `kind` (`editor` for a text file, else `viewer`)
  - the file it had before is left with no agent
  - the same file again is answered `agent-attached`, and nothing changes
- **Detach:** the package is renamed `untitled.agent` in its folder (`untitled-1.agent`, ... when that package or address is taken)
  - its name becomes that name too, so the agent answers to it
  - `about`, `file_id`, `file_hash` and `kind` are cleared
- **The reply** goes to the requester alone, then a `conversations` of that microspace with no `req`; `package` is the package's path after the rename
- **The frame names:** the replies are `agent-attached` and `agent-detached` (mitp 8.8.0 on), apart from the watch frames `attached` and `detached`
- **An agent running here, idle at its prompt** in an agent session: stopped (`gate-resolved` `prompt`), renamed once MICA exits, then resumed in the same session (`session-ending` and `session-ended` `restarting`), its `cwd` the package's new folder
- **Refused** as an `error` with a `reason`; a refusal changes nothing:

| `reason`             | when                                                                                                  |
| -------------------- | ----------------------------------------------------------------------------------------------------- |
| `not-found`          | no agent with that stamp in the microspace, or one still in the old store (`relink` it instead)       |
| `outside-microspace` | a path outside the microspace, through a link, or where MICA puts no file agent (inside `.git/`, say) |
| `not-a-file`         | a folder, the root, or no such file                                                                   |
| `file-has-agent`     | the file has another agent; `file_agent` is its stamp                                                 |
| `agent-busy`         | the agent is at work                                                                                  |
| `held-elsewhere`     | a MICA outside this harness holds the agent                                                           |
| `not-attached`       | a `detach-agent` for an agent with no file                                                            |

- `hello`'s `features` offers both as `attach-agent`


## Deleting a conversation

`{"type":"delete-conversation","req":"d1","location":"ms","conversation":"2026-11-05-100000+1100-tabs"}` from any client deletes that agent, which is to say its conversation; `conversation` is a directory name, a stamp, or a unique prefix of either (what `conversations` lists as `id` or `stamp`). A package (a migrated agent) answers to its `id` (its path from the microspace root, `tabs.agent`), its stamp or its slug, and goes whole; `conversation-removed` names it by its `id`. A copy (a package with another's stamp, `copy` in the listing) is deleted by its `id` at once: it has no session of its own, so a session on its stamp runs on.

- **Move to Bin:** MICA moves the agent to the Bin, so the Finder can put it back; off macOS it removes it
- **Inactive:** MICA's own `fx-microharness --delete-convo ID --json` runs in the microspace at once; the harness never removes a conversation's directory itself
- **Running here:** if this harness runs a session on it (an agent session on it), that session is stopped first (`session-ending` and `session-ended`, reason `stopped`, to every watcher), and the command runs only once MICA has exited and freed the conversation's lock
- **Held elsewhere:** a conversation another harness's MICA holds is refused, as an `error` saying it is open in a session another harness runs
- **MICA's failures:** the command runs off the hub's thread, so nothing waits on it, and one that runs past its timeout is killed and fails as `agent not moved to the Bin (timeout): ...`; not found, locked and I/O errors arrive as an `error` whose `message` says what MICA's command said (`agent not moved to the Bin (locked): ...`); so do a `conversation` that matches none or more than one, a `location` that is not a microspace, and a conversation already being moved (`ID is being moved to the Bin`)
- **Being archived:** refused, as `ID is being archived`
- **The reply** goes to the requester alone:

```json
{"type":"conversation-removed","req":"d1","location":"ms","conversation":"2026-11-05-100000+1100-tabs","bin":"/home/user/.Trash/2026-11-05-100000+1100-tabs","mail_recipient_cleared":false}
```

- `conversation`: the name of the directory moved to the Bin
- `bin`: where MICA put it in the Bin (MICA's own `bin`); absent when MICA removed it (off macOS, or a MICA before 3.67.0)
- `mail_recipient_cleared`: MICA also cleared the microspace's mail recipient because it named this conversation; the harness then sends `microspaces-changed` first, as the recipient mark changed
- a client lists conversations again after the reply; no broadcast tells the others (they list again as usual)
- the type is `conversation-removed`, not MICA's `conversation-deleted` (an event from a session's MICA, [Agent sessions](#agent-sessions))


## Renaming a conversation

`{"type":"rename-conversation","req":"n1","location":"ms","conversation":"2026-11-05-100000+1100-tabs","name":"Code Reviewer"}` from any client renames that agent: MICA moves its directory to the stamp plus the name's slug and records the name; the stamp, the files and the mail stay as they are. `conversation` is a directory name, a stamp, or a unique prefix of either, as for a deletion. A package is named in its files and stays where it is: its `id` is unchanged, so `conversation-renamed`'s `renamed` is its `id`, and only the audit records the new name. A copy is refused (`<id> is a copy (another agent has its stamp): make a new agent from it, or move it to the Bin`), since MICA renames by stamp, which another has too. `hello`'s `features` offers it as `rename-conversation`. The wire to MICA is microprotocol's rename-agent.md.

- **Running here** (an agent session on it): its own MICA renames it, sent `{"type":"rename-agent","req":"maha-1","name":"Code Reviewer"}` when its `hello` offers `rename-agent`; MICA's `agent-renamed` answer is the harness's, taken out of the stream (no watcher sees it), and becomes the reply below or an `error` with MICA's `detail`
- **An older MICA** (its `hello` offers no `rename-agent`) is refused: `this agent's MICA is too old to rename while active; stop it, then rename`
- **A file agent** running here is refused, as MICA refuses it: it is named by its file
- **Inactive:** MICA's own `fx-microharness --rename-agent STAMP NAME` runs in the microspace, off the hub's thread, and its exit is the answer: 0, renamed (standard output is the new directory name); 1, refused (standard error is the `error`'s message); 3, the conversation went live meanwhile: tried once more by its session here, if this harness now runs one, else an `error`; any other code is a refusal
- **Refused at once:** a `conversation` that matches none or more than one, a `location` that is not a microspace, a conversation being deleted, already being renamed or being archived (`ID is being archived`), one another harness holds, a session stopping or restarting, and one whose MICA has not said `hello` yet (`ID is starting; rename it once it is up`)
- **A session gone** with its rename unanswered: an `error`, `ID ended before its rename was answered`
- **The reply** goes to the requester alone:

```json
{"type":"conversation-renamed","req":"n1","location":"ms","conversation":"2026-11-05-100000+1100-tabs","renamed":"2026-11-05-100000+1100-code-reviewer","stamp":"2026-11-05-100000+1100"}
```

- `conversation`: the directory name before the rename; `renamed`: the new one; `stamp`: the conversation's stamp, which is unchanged
- `pending` (written only when true): MICA is mid-turn and renames at its next prompt; `renamed` is empty then, and the rename is seen by MICA's later `conversation-changed`
- **Every client sees a running agent's rename by itself:** MICA's `conversation-changed` (same stamp, new `id`) changes the summary's `title`, so every client's row updates, whoever asked (a `/rename-agent` typed in the transcript too); an inactive one's client lists conversations again after the reply
- **What the harness keeps per agent is keyed by the stamp:** the resume queue, `live.conversation`, the on-idle queue, the mail nominee, urgent mail and the audit entries; the mail marks, kept under the directory name, move to the new one (`mail-cleared` for the old, `mail-waiting` for the new), and the resume queue's entries take the new name
- **The audit log** gets one `agent` entry, `event` `renamed`, with `from` and `to` (the old and new directory names); the entries after it give the agent by its new name


## Archiving an agent

`{"type":"archive-conversation","req":"a1","location":"ms","conversation":"tabs.agent"}` from any client archives that agent: MICA moves it into a `z_archive/` folder beside where it was. The the suite's design repo design is Archiving done agents.

- **`conversation`:** what a deletion takes ([Deleting a conversation](#deleting-a-conversation)): an `id`, a stamp, or a unique prefix or slug
- **Inactive only:** MICA's own `fx-microharness --archive-agent ID --by <STARTER_FELIX> --json` runs in the microspace, off the hub's thread; the harness never moves an agent itself
- **`--by`:** `STARTER_FELIX` for this request (the app's menu); the harness's own timer passes `auto`
- **While it runs,** the agent is being archived: a `start`, a deletion, a rename or a second archive of it is refused (`ID is being archived`)
- **Refused at once,** as an `error`:
  - a `conversation` that matches none or more than one
  - a `location` that is not a microspace
  - one this harness runs: `ID is running here: stop it first`
  - one another harness holds
  - a copy (it shares its stamp with another)
  - one being deleted or renamed
- **MICA's failures** (not found, locked, I/O) arrive as an `error` saying what MICA's command said (`agent not archived (locked): ...`); one past its timeout is killed and fails as `agent not archived (timeout): ...`
- **The reply** goes to the requester alone:

```json
{"type":"conversation-archived","req":"a1","location":"ms","conversation":"tabs.agent","archived":"z_archive/tabs.agent","mail_recipient_cleared":false}
```

- `conversation`: the `id` the request resolved to; `archived`: where it went, from the microspace root
- `mail_recipient_cleared`: MICA cleared the microspace's mail recipient, which named this agent; `microspaces-changed` goes out first
- a client lists conversations again after the reply; archived agents are never listed
- `hello`'s `features` offers it as `archive-conversation`


## Anonymous: no macrospace

`fx-macroharness --anonymous` serves the microspaces that live outside every macrospace: macroscope's "(no macrospace)" window. There is no root and no walk; the microspaces are the folders macroscope lists, with `--folder` at the start and `add-folder` and `remove-folder` while it runs.

- **Location:** a listed folder's canonical absolute path (symlinks resolved, no `.` or `..` parts): `/home/user/notes`. A request may name a folder by any path that leads to it; the harness answers with the canonical one. Anything else, a relative location among them, is refused (`location "ms" is not a listed folder`)
- **`hello`:** `"anonymous":true`, no `root`, and no `mover` among the `kinds` (`agent`, `audit`, `resume`, `terminal`, `viewer`, `editor`); a client shows the tree's root as "(no macrospace)", with every folder directly under it
- **`microspaces`:** the listed folders, each with `location`, `name` (the folder's own name) and `"plain":true` when it has no `.microspace/` (a plain folder; absent otherwise)
- **`add-folder`** (`path`: absolute, an existing directory, and neither the home directory nor one holding it, `/` included, which MICA refuses to open anonymously) gets `folder-added` with the folder's `location`, and every client gets `microspaces-changed`. Listing a folder already listed gets `folder-added` and changes nothing
- **`remove-folder`** (`location`) gets `folder-removed`, and every client gets `microspaces-changed`. It is refused while any session runs there or in a folder within it (a viewer's or an editor's), naming them: stop them first
- **The same rule for `--folder`:** a folder that isn't a directory, or holds the home directory, is a usage error
- **Who:** both are the local client's alone (macroscope keeps the list), and refused by a harness with a macrospace
- **Viewers and editors:** a viewer's or an editor's file must be in a listed folder; the innermost one holding it is its microspace, and its location is the file's folder, as an absolute path (a folder that needn't be listed itself). None is remembered for the next harness ([Viewer sessions](#viewer-sessions), [Editor sessions](#editor-sessions))
- **Sessions:** agent and terminal sessions start in a listed folder, as in a macrospace; a terminal's `cwd` and an agent's are relative to the folder
- **Agents** run `fx-microharness --anonymous` in every folder (MICA 1.71.0 or later): a plain folder opens anonymously, a microspace as itself; starting and resuming are as in a macrospace
- **A plain folder's conversations** are where MICA keeps them: `$(user-state)/anonymous/<slug>/agents/` (else `convos/`), `$(user-state)` being `~/.local/state/fx-agents/` (`$XDG_STATE_HOME/fx-agents/` when set). The slug is the folder's absolute path without its leading `/`, each `/` turned to `-` and every other character outside `[A-Za-z0-9._-]` to `_`, cut to its last 200 characters, then `-` and the path's FNV-1a 64-bit hash (of its UTF-8 bytes) as 16 lower-case hex digits: `/home/user/My Notes` is `home-user-My_Notes-<hash>`. `conversations` lists them as a microspace's, with `location` the folder's
- **No mover, no mail:** a `mover` start is refused (`no mover without a macrospace`), and so is `nominate` (`no mail without a macrospace`); no agent is prompted about mail, and no `mail-waiting` is sent
- **Everything else is as in a macrospace:** summaries, conversations, the on-idle queue, sharing over the network (a remote client sees the same locations)

```json
{"type":"hello","protocol":1,"version":"1.0.0","kinds":["agent","audit","resume","terminal","viewer","editor"],"anonymous":true,"client":1}
{"type":"add-folder","req":"a1","path":"/home/user/notes"}
{"type":"folder-added","req":"a1","location":"/home/user/notes"}
{"type":"microspaces-changed","items":[{"location":"/home/user/Development/solo","name":"solo"},{"location":"/home/user/notes","name":"notes","plain":true}]}
{"type":"start","req":"s","kind":"agent","location":"/home/user/Development/solo"}
```


## Agent sessions

`kind` `agent`: one MICA (`fx-microharness`) speaking its JSONL protocol, for a microspace: the session's location is the microspace's root.

**Start:** the location must be a microspace (it has a `.microspace/`). The `payload` is optional:

```json
{"type":"start","kind":"agent","location":"fx-microharness","payload":{"conversation":"ui-split","cwd":"docs"}}
```

- `conversation`: MICA's conversation argument (a name, stamp prefix, slug or unique time); `-`, the default, starts a new one
- `name`, `provider`, `model`, `starter`, `role`: for a new conversation only (a resumed one keeps its own, in its `meta.json`), passed to MICA as `--name`, `--pin-provider`, `--pin-model`, `--starter` and `--role`; `name` is the conversation's name (so its `CODE/NAME` address), `provider` and `model` are pinned (a provider or model MICA can't resolve makes it exit, so the start fails), `starter` is the starting agent as `CODE/STAMP` (absent: the human), and `role` is any role name (mitp's `Role`, 135630). A front end's `start` needs none of them; an agent's `start-agent` ([Agents starting agents](#agents-starting-agents)) sets them
- `tier`: for a new conversation only, the tier it pins (`large`, `medium`, `small`, or a user's own), passed as `--tier` as given: the harness never checks or maps a tier name, so MICA alone resolves it to a model and migrates an older pin; a resumed conversation is passed no tier, and keeps the pin in its `meta.json`; with it, `provider` and `model` are dropped (MICA's `start-agent` sends the pair it resolves too, for an older harness), so the agent follows a later switch of the default provider. Passed only when given, so an older MICA is never sent it
- `file`: (mitp 8.9.0) for a new conversation only, a file to attach the new agent to, relative to the microspace's root (`./` and `..` normalised; the root itself, or a path out of the microspace, is refused: `file ".." is outside the microspace`); passed as `--file`, and MICA makes the agent's package beside the file ([File sessions](#file-sessions))
- `view`: (mitp 8.9.0) `editor` or `viewer`, the view the agent's file is meant for; passed as `--view`
  - **Both or neither:** MICA refuses `file` or `view` alone, so the harness refuses it first, before any spawn (`a file and a view go together`)
  - **A resumed conversation** is passed neither: it keeps the file it is attached to
- `home`: the agent's home, relative to the microspace's root, checked as `cwd` is (a directory inside the microspace; the error names `home`) and passed as `--home`; only when given
- `cwd`: the conversation's working directory to start in, relative to the microspace's root (`docs`, `crates/core`; default the root itself, or a resumed conversation's own). It must be a directory inside the microspace: an absolute path, one that climbs out with `..`, or a symlink that leads out is refused. MICA still runs at the microspace's root (it takes its launch directory as the root), and is given the directory as `--cwd` (MICA 1.70.0 or later); a resumed conversation moves there. The session's location stays the microspace's root
- Any other field is refused

**The `harness` line:** the first line the harness writes to every MICA, before anything else, is `{"type":"harness","features":["viewer","editor","conversation-deleted","restart-requested"],"version":"1.1.0"}` (fx-microprotocol's `ui_events::Request::Harness`): `version` is the harness's own, and `features` says what it can do for MICA: `viewer`, that it opens a viewer for an `open-file-viewer` event; `editor`, that it opens an editor for an `open-file-editor` event and sends the `editors` line; `conversation-deleted`, that it ends the session when MICA deletes its current conversation; `viewer-window`, that it takes `window` on `open-file-viewer` (112416); `restart-requested`, that it relaunches the session when MICA asks (for any agent session, on a folder or a file); `switch-requested`, that it starts the agent MICA switches to in a new session (any agent session's); `shells`, that it runs MICA's commands and the human's `$` lines in the session's shells ([Folder sessions: shells](#folder-sessions-shells)), named to a MICA that has them, any agent session's; `shell-labels`, always beside `shells`, that it keeps the shells' labels; `start-agent`, that it starts and lists agents for a MICA ([Agents starting agents](#agents-starting-agents)), offered to an agent session's MICA, in a harness with a macrospace (not an anonymous one). No client sends it, and none sees it.

- **`fenced_links`** (mitp 8.11.0): the path-only links every sandboxed process on the Mac fences, so the agent may follow them ([The fenced set](technical-design.md#the-fenced-set)); left out when there are none; a new `harness` line goes to each agent when the set changes
- **At launch too:** every agent launch carries the same line in the restart handoff, `--restart-from={"harness": "..."}`, as a restart does, so MICA knows the set before its first tool list; no new wire

**The `editors` line:** the files of MICA's microspace open in editors ([Editor sessions](#editor-sessions)), each relative to the microspace's root, sorted: `{"type":"editors","paths":["docs/design.md"]}` (fx-microprotocol's `ui_events::Request::Editors`). It comes after the `harness` line when an editor is open there as MICA starts, and again whenever that set changes (an editor opened or closed), with `"paths":[]` when the last one closes. A MICA that re-executes itself (`/restart`) is told the set again after its new `hello`. MICA's writing tools note on their result that a file is open in the human's editor; MICA answers nothing. No client sees it.

**`conversation-deleted`:** under a harness offering it, `/delete-convo` on MICA's current conversation deletes it, and MICA writes `{"type":"conversation-deleted","conversation":STAMP}` as its last line, then exits (fx-microprotocol's conversation-deleted.md). The event reaches the watchers like any other line; then the session ends at once, `session-ending` and `session-ended` both with the reason `conversation-deleted`. Nothing brings it back: the conversation is gone from disk, so mail is never routed to it nor starts a session for it; mail posted to the session (or to it as the microbox's recipient) is routed afresh, as for any conversation that no longer exists ([Mail prompting](#mail-prompting)).

**`restart-requested`:** under a harness offering it, `/restart` makes MICA save its conversation, release its lock and write `{"type":"restart-requested","reason":"..."}` (`reason` optional) as its last line, then exit 0 (fx-microprotocol's restart-requested.md). The harness relaunches the session:

- the event reaches the watchers like any other line
- a new agent session starts first, at the same location, on the same conversation (the stamp from its last `conversation-changed`, else the start's `conversation`) and the same `cwd`, and is announced by `session-started`
- the old session's watchers are attached to it at once: each gets an `attached` with no `req`, then the catch-up, as for an attach
- the old session ends with reason `restarting`: `session-ending` and `session-ended` both carry `"replaced_by":"<new session>"` (absent otherwise)
- if the relaunch cannot start, the old session ends `restarting` with no `replaced_by`, and its watchers are not moved
- mail posted to the old session is routed afresh, as the new session announces its conversation
- **The human's queued lines** (the `watcher` entries of the [on-idle queue](#the-on-idle-queue)) move to the new session, in order, and go at its first `prompt` as they would have; the `mail` entries are left to mail prompting, which posts afresh
- **Cut mid-turn:** when `restart-requested` says `"mid_turn":true` (absent is false), the new session is given `Carry on with what you were doing.` (a `line` with `origin: "harness"`) at its first `prompt`, after the human's queued lines. A mid-turn restart counts as a cut in the book of agents ([The resume session](#the-resume-session)): a second one before any turn ends gets no carry-on, so an agent that restarts itself in a loop is not kept going
- **The human's own Restart** (a front end's `restart-agent` on an agent session) is never a cut, whatever the agent was doing: no carry-on, no cut counted; his queued lines still move
- **A stop beats it:** a `restart-requested` from an agent already stopping (a front end's `stop-agent`) is relayed but starts nothing; MICA's exit ends the session `stopped`
- **An anonymous harness** keeps no book, so it has no crash-loop guard on mid-turn restarts: every one gets the carry-on (MICA's own one-minute guard on restarting itself remains)

**`switch-requested`:** under a harness offering it, `/agent X` or `/agent-new` makes MICA save its conversation, release its lock and write `{"type":"switch-requested","agent":STAMP}` as its last line, then exit 0 (fx-microprotocol's switch-requested.md). The harness starts that agent in a new session, as a restart does on the same agent:

- **The event** reaches the watchers like any other line
- **The old session shows exiting** (its summary's `agent_ending` is `stopped`, `status` `exiting`), not restarting
- **The new agent session** starts at the same location, on `agent`, with no `cwd` (the agent starts in its own home)
  - it is announced by `session-started`
  - its `status` is `starting`, not `restarting`, until MICA's first `state`
- **What moves to it:** the old session's watchers (each gets an `attached` with no `req`, then the catch-up) and the human's queued lines, as at a restart
- **The old session ends** with reason `switching`: `session-ending` and `session-ended` both carry `replaced_by`, the new session
- **If the new session can't start,** the old one ends `switching` with no `replaced_by`, and its watchers are not moved
- **If the target was taken in between,** the new MICA exits before its `hello`, and the new session ends `exited`, as any failed start
- **What stays with the old agent, and ends with it:** everything else a restart moves
  - mail posted to it waits, marked `stopped`, and starts nothing ([Mail prompting](#mail-prompting))
  - mail it had read and kept raises no mark
  - the next new message for it starts it again in the background, and its nudge names all the mail that was waiting
  - its held task and note go: the new agent gets no carry-on, even mid-turn
  - a [start](#agents-starting-agents) not yet up is refused (`start-refused`, reason `other`), never answered with the new agent
  - its shells end with it, as at a stop
- **Booked as a stop:** the [book of agents](#the-resume-session) keeps the old agent stopped, and counts no cut; a [scratch agent](#scratch-microspaces) never typed in is archived
- **The audit log** has the old agent `ended`, reason `switching`, and the new agent's start as any start; no `restarted` entry
- **A stop beats it:** a `switch-requested` from an agent already stopping is relayed but starts nothing; MICA's exit ends the session `stopped`
- **A `switch-requested` with no `agent`** starts nothing: MICA's exit ends the session as any exit does

**`open-file-viewer` and `open-file-editor`:** when MICA writes `{"type":"open-file-viewer","path":"docs/design.md"}` (the path relative to its microspace's root), the harness opens a viewer for that file, as a front end's `start` would ([Viewer sessions](#viewer-sessions)), with no watcher: every client hears `session-started`, and a front end attaches to show it. `open-file-editor` opens an editor the same way ([Editor sessions](#editor-sessions)); the first watcher to attach to it writes.

- a file with a session of that kind open already starts nothing
- the event still reaches the agent session's watchers, like any other line
- **`window`** (optional, `open-file-viewer` only, 112416): `{"type":"open-file-viewer","path":"docs/design.md","window":true}` asks for the viewer alone in a new window
  - every client then gets `show-window` with the viewer's session ([Broadcasts](#broadcasts-harness-to-clients)), after its `session-started` when it is new
  - a file open already gets `show-window` with the viewer running, and no second viewer
  - a file that can't be opened gets the diagnostic as without it, and no `show-window`
  - `false` or absent: no `show-window`
- if the session can't be opened, the agent session's watchers get a `diagnostic` saying why (``can't open a viewer for "../x.md": ...``, ``can't open an editor for ...``); MICA is told nothing
- nothing from MICA closes either: there is no counterpart event

**Events:** every line MICA writes reaches the watchers as an `event`, whole and unchanged, whether the harness knows its `type` or not: a `prompt`'s `cache_expires_at` (the cache countdown), a `prompt`'s or `context-status`'s `estimate` flag (the context gauge's starting estimate, 175633) and `hello`'s `features` (`editor-context` among them) reach every front end, the phone included, and a late watcher's catch-up, as MICA sent them. Every watcher gets each line, with these exceptions: a replay one watcher asked for, the `shell` gate, and a gate held back for a late watcher (all below). The one change ever made to a line is a replay's `tag` (below).

**Input:** `payload` is one MicroProtocol inbound line: a gate reply object (`line`, `pause`, `quit`, `decision`, `answer`, `shell`, `eof`, `interrupted`), `{"type":"interrupt"}`, the bare word `"interrupt"`, or a replay request (`replay`, `replay-more`). It is written to MICA as sent, except a replay request's `tag`, and a `line`'s `editor_context` past the cap: the harness applies `EditorContext::capped()` again on receipt, as fx-microprotocol's editor-context.md asks (selected text over 4096 bytes left out, its lines counted in `truncated_lines`); within the cap the context goes as sent. Anything else with a `type` passes through untouched too (a newer MICA's addition).

**Gates with several watchers:** a gate request (`prompt`, `approve`, `reply`) goes to every watcher, and the first answer wins:

- the winning reply goes to MICA, and every watcher gets `gate-resolved`
- a later reply to the same gate is refused with an `error` (its message: ``the `prompt` gate was already answered``), and never reaches MICA. So of two submissions at once, the first answers the `prompt`; the second is refused, and its panel keeps the text to `queue` instead ([The on-idle queue](#the-on-idle-queue))
- a reply with no gate open, or of the wrong type for the open gate, is refused too: MICA would otherwise hold it for its next gate, whatever that is
- `interrupt` is never refused: it answers the open gate (resolving it) or, with none open, cuts short the running turn
- **`pause`** answers the `prompt` gate as a `line` does (fx-microprotocol's pause.md) and takes no submitter. This is MICA's own pause, not the harness's blank-Enter [pausing](#pausing)
  - **Refused** for a MICA whose `hello` doesn't offer `pause`: "this agent's MICA is too old to put to sleep this way" (an older MICA fails to decode it)
- **`ask`:** the harness stamps every `approve` and `reply` line it forwards to watchers (`event`, and the copy a late watcher is given) with an `ask`, the gate's serial: the same id the gate's push carries as `fx.ask`, and the one `decide` takes ([Answering from the notification](#answering-from-the-notification)). MICA never sets it; a `prompt` or `shell` gate has none

**The `shell` gate** (a `$` or `$$` line, which the answering front end runs) goes to the watcher whose answer took the last `prompt` (its submitter) alone, and only it may answer it (anyone may still interrupt it); `gate-resolved` goes to it alone too. If the submitter has gone, the line runs nowhere: the harness answers the gate `eof` itself, and MICA's warning `notice` that nothing ran reaches every watcher.

**Replays:** MICA owns them, and the harness keeps no history. MICA sends each replay whole, as a bracket: `history-begin {conversation, reason, tag?}`, then `history` lines, then `history-done` (fx-microprotocol's segment-format.md, "Replay and the divider").

- **Untagged brackets** (`start`, `switch`) go to every watcher there when the bracket began; a watcher that attaches partway through gets none of it, and gets its own replay instead
- **A watcher's own request:** a `replay` or `replay-more` in its `input` goes to MICA with the harness's own `tag` in place of the watcher's; the bracket that echoes it goes to that watcher alone, with the watcher's `tag` put back (or none, if it sent none)
- **A late watcher:** on attach, the harness asks MICA for a replay for it, the same way; before MICA's `hello` it asks for none, since MICA's `start` bracket will reach the watcher, and the open gate (if any) comes at once

**Catch-up for a late watcher:** a replay re-sends no state, so the harness keeps the latest of each last-value line, and a watcher that attaches to a running session gets them at once, as `event` lines to it alone, in this order (each one MICA has sent):

- `hello` (with its `features`), `provider-changed`, `conversation-changed`, `cwd-changed`, `agent-progress`, `title` (never `meta-changed`, which no client is sent: the summary carries it, [Starred agents](#starred-agents))
- then its replay (above)
- then the open gate's request, if that gate is still waiting when the replay ends, so the replay can't clear it (never someone else's `shell` gate)
- then each open shell's `shell-size` and a redraw (`shell-output`) ([Folder sessions: shells](#folder-sessions-shells))


## Folder sessions: shells

An agent session (an active agent, on a folder or a file) is a conversation and its terminal side by side; a view of a file has no shells; MICA runs under the microspace's own rules, with no one-file write overlay: the agent's commands and the human's `$` and `$$` lines run in the same long-running shells, and every watcher sees them. The wire is fx-microprotocol's shells.md (`microprotocol::shell`) and agent-shells.md (`microprotocol::shell_link`); the design is the suite's design `folder-terminal-design.md`.

- **Whose:** the agent's toolbox holds the shells (`agent-shells`, item 122005); MICA 3.74.0 is the oldest MICA the harness serves
- **The link:** the harness spawns an agent session's MICA with a shell link, and relays the toolbox's shells over it ([technical design](technical-design.md#folder-sessions-shells)); it runs no shell process of its own
- **Up the link:** each shell the toolbox opens gets a screen and a worker id; its bytes, command rows and summary go to every watcher
- **Down the link:** the watchers' frames and the human's lines
- **Names, labels and the limit** are the toolbox's
- **Stopping:** the shells end with the toolbox; the link's end closes every shell
- **MICA's commands** (`shell-run`, `shell-wait`, `shell-interrupt`) are the toolbox's: one that still reaches the harness is answered `shell-refused`, reason `failed`, detail "the agent's toolbox holds its shells (MICA 3.74.0 or later)", and never reaches the watchers

**The human's lines:** MICA's `shell` gate (a `$` or `$$` line) never reaches the watchers: the harness sends it down the link, to run in the shell the answered `line` named (`shell`, default `1`): each `$` line's own, held with it until its gate comes, never a later line's (a gate no watcher's line made runs in `1`); with no timeout and the terminal as its stdin. At its `shell-done` the harness answers the gate `shell` with the command, the code and the shell's working directory (`$$` with its output too). A `^C` (an `interrupt`) while it runs goes to that shell. A remote client's line never runs in `!`. A shell that closes, a toolbox that resets and a link that ends answer `eof`.

**Down, in `event`:** `shell-output` (the bytes, base64), `shell-size` (`rows`, `cols`, and `control`, whether this watcher controls the size), `shell-command` (a command starts: its `id`, `command`, `origin`, and the agent's tool `call`) and `shell-done` (its `id`, `status`, `duration_ms`, and `cwd` when inside the microspace), each naming its `shell`.

**The kind mark:** the shells' `shell-output` bytes carry microprotocol's kind mark (`ESC ] 7717 ; kind=K [; origin=O] BEL`, docs/shells.md) at each change of what a row is: a `prompt`, a `command`, `stdout` or `stderr`. Live output passes through untouched, marks and all. The catch-up redraw (`shell-output`) keeps the kinds, since the emulator drops OSC codes it doesn't know: the harness follows the marks and keeps a kind for each row of the screen and the scrollback, the strongest written to it (`command` over `stderr` over `stdout` over `prompt`, a command's origin kept). The redraw writes a row's mark just before the row, for each row that has a kind; on the alternate screen it has none. Rows follow scrolling, the scrollback's cap, clearing and resizing; not followed are scroll regions short of the whole screen and inserted or deleted lines. The redraw also writes `filter=1` on the mark of a command that has a filter, and a `sent` mark (`ESC ] 7717 ; sent BEL`) at the end of each row the shell sent.

**Up, in `input`:** `shell-input` (base64 bytes), `shell-resize` and `shell-take-control` (as a terminal session's `resize` and `take-control`), `shell-open` (the next free sandboxed shell; with `"sandboxed":false` shell `!`), `shell-close` and `shell-stop` (below). Each goes down the link; the toolbox keeps the limit and refuses what it can't do. With no link, the watchers get one note per session: the agent's shells can't be reached.

**What each shell holds** (fx-microprotocol's shells.md, "Session summary"):

- **The summary's `shells` entry:** each shell's `shell-info` as the toolbox last sent it, with its `worker` id (the toolbox's, else the harness's own)
- **When it goes out:** a `session-updated` follows each change, held to one a second per session as every summary is (`summary_interval`), the latest always following

**`shell-stop`** `{"type":"shell-stop","shell","id"}`: goes down the link for an open shell, and the toolbox stops that command; for a shell that isn't open it does nothing, and says nothing.

**`worker-stop`** `{"type":"worker-stop","worker"}` goes to MICA as it is: the harness stops no worker itself.


## Agents starting agents

An agent session's MICA can start another agent and list a microspace's agents, under a harness that offers `start-agent` in its `harness` line's `features` (an agent session's, in a harness with a macrospace). The wire is microprotocol's agent-starting.md (v5.6.0), the design the suite's design `agent-starting-design.md`. Both lines come from an agent session's MICA (an anonymous harness's are refused), no client sees either, and every `req` gets exactly one answer. An agent on a file starts others as any agent does.

**`start-agent`:** `{"type":"start-agent","req":"r1","microspace":"navi","name":"fix-sweep","provider":"","model":"","role":"coding","task":"..."}`; `microspace` is a macromail code or a path inside the macrospace (absent: the asking agent's own), `provider` and `model` are empty for the starter's default, `task` is the new agent's first message. Since mitp 6.8.0 it may carry `tier` and `home`, put into the agent `start` payload as given ([Agent sessions](#agent-sessions): `--tier` in place of the pair, `--home` checked as a `cwd` is, a bad one refused as `other` with the launch's error).

- **Answer:** `{"type":"agent-started","req":"r1","address":"navi/fix-sweep","session":"s7"}` once the new agent's MICA has announced its conversation: `address` is `CODE/NAME` and `session` the harness's session for it. The new agent is an ordinary agent session with no watcher (as one started for mail): every client hears `session-started`, and a front end attaches to show it
- **The new agent:** a new conversation (`start`'s `conversation` of `-`) with the `name`, the pinned provider and model, `--starter CODE/STAMP` (the asking agent, so its `starter` stays right when the asker is renamed) and `--role`
- **The role** (135630): any name that is a role name (mitp's `is_role_name`: ASCII letters, digits, `-` and `_`, starting with a letter or digit, at most 64)
  - **a name that isn't** is refused as `other` before anything starts, with the rule in `detail`
  - **a role no level defines** (no `roles/<role>/` or `roles.local/<role>/` folder under the user's config, the macrospace's `.macrospace/` or the microspace's `.microspace/`) is refused as `other` before anything starts (054519), with `detail` naming the role and the defined ones; it used to start with a `warning`, which `agent-started` no longer carries
  - **`other`, the default (an empty role too), is always allowed**
- **The task:** held on the new session and sent as its first `line` with `"origin":"agent"` (`ORIGIN_AGENT`) at its first `prompt` gate, so MICA records it as another agent's message, not the human's typing; it is kept over a restart before that prompt, and an empty task sends nothing
- **The record:** the audit trail's `agent` `started` entry (`by` the starter, `role`, `model`) and its `first-message` (the task's first line); the old run log is no longer written
- **Refused:** `{"type":"start-refused","req":"r1","reason":"microspace-full","detail":"...","active":[...]}`, with `detail` MICA's or the harness's words (omitted when empty) and `active` only for `microspace-full`:
  - `unknown-microspace`: `microspace` names no microspace in the macrospace; `detail` is `no microspace "x" in this macrospace; the known ones: arch, maha` (or `none`), the known ones as `list-agents` has them
  - `microspace-full`: the microspace has as many agents active as the cap, attached to a file or not; `active` lists them as `list-agents` does
  - `name-taken`: a conversation in the microspace has that name, or one with the same slug; `detail` names the holder and the first free name of the role:
    - an inactive holder: `designer-3 is taken by arch/designer-3 (inactive: mail wakes it with its old context); designer-4 is free`
    - an active one: `... (active: mail it the work); ...`
    - a file agent, which mail can't reach: `notes is taken by a file agent on docs/x.md; notes-2 is free`
    - the free name is the slug with any trailing `-<digits>` stripped, then the first of `-2` to `-99` that no conversation has; when all are taken, the `; ... is free` part is left out
  - `bad-config`, `bad-provider`, `bad-model`, `name-taken`: the new agent's MICA exited at once with the exit code of that reason (78, 79, 80, 81: fx-microprotocol's `StartRefusal::from_exit_code`, mitp 8.19.0, 083017); `bad-config` is new and additive, a client that doesn't know it shows it as `other`
  - for an exit code that names no reason (a MICA from before 083017), the reason comes from its words: `bad-provider` or `bad-model` when they name the provider or model that was given, `name-taken` when they say the name is taken
  - MICA's safe-mode hint (its last line, from `to start anyway`) is left out of the words and of `detail`, since it names `--model` whatever failed (083017)
  - `not-offered`: an anonymous harness
  - `other`: any other failure (a role that is no role name, a name with no letters or digits, a MICA that exits or says nothing for `start_timeout`, 180 seconds)
- **The cap:** `agents-per-microspace` active agents in a microspace (99 by default; [The config](#the-config)), attached to a file or not (one kind of agent, 084222), counted from the conversations' locks by pid (a view of a file runs no agent and holds no lock, so it never counts), plus this harness's agent sessions spawned but not yet holding their lock, so two starts at once can't both fit. Only an agent's `start-agent` is refused: a client's `start` and a restart are never refused or warned, and each counts as active from then on. A start for mail counts against the cap too: in a full microspace the mail waits as `no-agent`, and the stale-mail watchdog tries again later, so it starts once a slot is free (one setting, on by default, turns this off)

**`list-agents`:** `{"type":"list-agents","req":"r2","microspace":"navi"}`, answered `{"type":"agents","req":"r2","agents":[...]}` with each agent of the microspace, active or inactive, the asker included, as `{name, address, starter, role, provider, tier, state, status, started, file, limit}` (fx-microprotocol's `agents::AgentEntry`; `provider`, `tier`, `started` and `file` omitted when unknown or not on a file). `limit` (mitp 6.23.0, a `LimitSummary`) is the usage limit this harness holds for the agent (its last `limit` event, until lifted), absent when none or not this harness's. `tier` is the agent's pin, from its `meta.json`, on purpose: the session summary's `tier` is the one it resolved. An agent on a file is listed as any other, with `file` its file's path relative to the microspace; an orphaned or lost one has no `file`. The list comes from the locks, the conversations' `meta.json` files and this harness's own sessions: `state` is the session summary's (`working`, `idle`, `waiting`, `approval`, `paused`) for an agent this harness runs and `unknown` for one it doesn't; `status` (mitp 7.13.0) is the session summary's `status` for an agent this harness runs, and `active-elsewhere` for one it doesn't; `started` comes from `meta.json` alone.

- **The inactive** (120156): after the active agents come the inactive ones, newest first
  - An inactive agent still holds its name, so every name the list shows is one `start-agent` refuses as `name-taken`
  - An archived agent holds no name and isn't listed
  - Its `state` is `unknown`, its `status` the one the apps' tree shows: `inactive`, `exited`, `stopped`, `stopped-has-mail` or `failed`
  - A file agent's entry has its `file`, as an active one's does
  - A `microspace-full` refusal's `active` still lists the active agents alone

- **`all`:** a `microspace` of `all` (trimmed) lists every known microspace's agents in one `agents`, grouped by microspace in the order of their codes; it wins over a microspace whose code is `all`
- **The known microspaces:** those with a microbox in the mover's last report, those with a session of this harness, and the asker's own; one known to none of these is not listed
  - **Scratch:** a scratch microspace is not in the macrospace, so it is known only to its own agents
  - **A subfolder's session:** a terminal opened in a microspace's subfolder doesn't make it known; only a session at the microspace's root does
  - **One code for two:** two microspaces with the same code (no microbox, and the same folder name) are listed in one group, under that code
- **Unknown:** a named microspace that isn't one is answered `start-refused` `unknown-microspace`, its `detail` the known ones alone, `the known ones: arch, maha` (or `none`), since MICA's words already name what was asked; no `microspace`, when the asker's own isn't one, has an empty list

A session's summary shows the new agent's `starter` and `role` ([Summaries](#summaries)).


### The queue tool's `queue-start`

The queue tool starts an agent that runs with no one watching, through a client of the share listener.

- **The request:** `{"type":"queue-start","req":"q1","microspace":"ms","name":"Scout","role":"review","task":"..."}`, with `provider`, `model`, `tier` and `home` as in `start-agent`
  - `microspace` is required (a mail code or a path); none is refused `unknown-microspace`
  - an unknown field is ignored; a `starter` is never read
- **Who may send it:** a client whose connection came from this Mac's loopback address over the share's token
  - any other client, local to the harness or remote, is refused `start-refused` `not-offered`
  - the headless harness (`--listen`) never offers it: a tunnel's clients all arrive as loopback
  - a loopback client's id is spoken for from loopback alone: a request, a resume or a goodbye naming it from elsewhere is a 403
- **Same code as `start-agent`:** the cap, the role check, the name check (a start still pending holds its name too), the held `task` sent at the agent's first prompt, and the audit entry
  - an anonymous harness refuses it `not-offered`
- **Unwatched:** the new agent has no watcher; the client's goodbye ends nothing
- **The reply over HTTP:** the `POST` is held up to 195 s (the hub's 180 s start timeout and 15 s more), where a start-or-join kind gives up at 10 minutes and any other request at 10 s, each with a 504
  - start-or-join kinds: `start`, `attach`, `scratch-new`, `scratch-note-new` (the home of this list; the Rust list and scki's Swift set are copies, each checked by a test)
  - a request of those kinds is held up to 10 minutes (`START_OR_JOIN_REPLY_TIMEOUT`, a ceiling for the hub's backlog, as FXMacroscope's after 175830)
  - a reply after the ceiling goes down the client's stream under its `http-N` tag
  - so the queue tool waits at least 195 s on its socket, and about 210 s overall
- **The starter:** `CODE/queue-tool`, `CODE` the code of the microspace it starts in; MICA's `--starter` and the audit entry both carry it
- **The answer:** `{"type":"agent-started","req":"q1","address":"ms/scout","session":"s7"}` once its MICA announces the conversation, else `{"type":"start-refused","req":"q1","reason":...,"detail":...}` (with `active` when `microspace-full`)
  - a client gone before the answer gets none, and the agent stays
- **The port file:** while the harness shares, `.macrospace/share-port.local` in the macrospace root holds the share's port (one number); it is removed when sharing stops and when the harness quits
- **Not kept over a restart:** a held task and a pending start are not remembered: an agent not up when the harness restarts is ended, and its task is lost


## Agent lines

A folder agent's MICA can send some maha requests as lines of its own (item 022606, the tool surface). The wire is fx-microprotocol's tool-surface.md (v7.2.0), "The agent lines" and "maha's allowed list".

- **Offered:** a feature per line in the `harness` line's `features`, beside `start-agent`: `line-microspaces`, `line-make-microspace`, `line-pause`, `line-unpause`, `line-nominate`, `line-relink`, `line-repair`, `line-mover-deliver`, `line-mover-restart`, `line-resume-go`, `line-restart-agent`, `line-archive-conversation`
- **The lines:** each carries a `req` and the fields of the client request it names, which maha then handles as a front end's:
  - `{"type":"microspaces"}`: the [listing](#listing-microspaces)
  - `{"type":"make-microspace","location":"...","address":"..."}`: [making one](#making-a-microspace); `address` optional
  - `{"type":"pause","agent":"CODE/NAME"}`: [pausing](#pausing) one agent; no `agent` is the caller itself
  - `{"type":"pause","idle":true,"microspace":"CODE"}`: every other idle agent of a microspace (no `microspace`: the caller's)
  - `{"type":"unpause","agent":"CODE/NAME"}`
  - `{"type":"nominate","agent":"NAME"}`: the mail recipient; no `agent` is the caller
  - `{"type":"relink","agent":"...","path":"...","replace":false}` and `{"type":"repair","agent":"..."}`: [re-pairing](#re-pairing-a-moved-file-or-folder)
  - `{"type":"mover-deliver"}`: the [mover](#the-mover-session) is sent `collect-deliver`
  - `{"type":"mover-restart"}`: the mover is sent its own `restart`
  - `{"type":"resume-go","agent":"CODE/NAME"}` or `{"type":"resume-go","all":true}` (040059, exactly one): a go for one waiting Resumer entry, or every one, as the human's from an app; `result` is `{"entries":[{"agent":"...","state":"starting|held (reason)|queued|left the queue"}]}`; refused with "nothing waits in the Resumer" or "CODE/NAME isn't waiting in the Resumer"; one `harness` audit entry `resume-go` names who asked
  - `{"type":"restart-agent","agent":"CODE/NAME","reason":"...","force":false,"approved":false}` (051354): restarts another running agent; `reason`, `force` and `approved` are optional
    - **A child** (the caller started it) restarts at once; with running commands it is refused (`ok:false`, the detail names them) unless `force` is true
    - **Any other agent** answers `ok:false` with `result` `{"needs":"approval","running":[...]}` and does nothing; only MICA sets `approved`, after the human's y/N
    - **Who writes `approved`:** maha cannot tell a model's field from MICA's, as both arrive on the agent's channel
    - MICA's `agent-restart` tool offers the model no `approved` field, and drops one a model sends; its own approval step sets it
    - until that MICA release ships (051354, miha's part), nothing sends `approved`, so a non-child restart is never taken
    - the audit entry's `why` says `approved` when it was
    - **Refused:** the caller itself (leave out `agent`), and an agent that is not running ("mail starts it")
    - **Recorded:** one `harness` audit entry `agent-restart` (`by`, `target`, `why`, `reason`, `via`), and a note to the restarted agent
  - `{"type":"archive-conversation","agent":"NAME"}` (232635, feature `line-archive-conversation`): archives another agent of the caller's own microspace (a stopped agent too, once its session is ended), through MICA's `--archive-agent`; the same name as the client request `archive-conversation`, which keeps `location` and `conversation`
    - **Refused:** an agent of another microspace; one not found, or named so that more than one matches (the name is exact, never a prefix: name it by its stamp); a starred one; the mail recipient ("name another recipient first with mail-recipient"); one about to resume; a copy or other conversation `archive-conversation` refuses; and a running agent, unless it has been stopped (`stop-agent-after-turn`) and is not the caller
    - **A stopped, running agent:** its session is ended first (MICA's input closed, the stop mark kept), then it is archived; if the archive fails, the agent is left stopped, marked stopped by the caller
    - **Mail:** the agent's own kept mail is archived with it; waiting mail goes to the mail recipient, and the detail says how many
    - **Recorded:** the audit entry `archive-conversation` with `by` the caller (`CODE/STAMP`) and `target`
- **Naming an agent:** `CODE/NAME`, or `NAME` in the caller's microspace, as for [stopping one](#stopping-an-agent-after-its-turn); it must run in this harness
- **The answer:** one per `req`, `{"type":"tool-answer","req":"r1","line":"pause","ok":true,"detail":"...","result":{...}}`
  - `detail` is the reply's message, or a short sentence
  - `result` is the reply as a client gets it, omitted when there is none
  - `ok` is false for an `error`, `scratch-refused` or `browse-refused` reply, and for maha's own refusals
  - an idle pause's `result` is `{"paused":["CODE/NAME"],"awake":[{"agent":"CODE/NAME","why":"..."}]}`
- **maha's own checks,** before the request's:
  - `nominate` only in the caller's own microspace
  - `make-microspace` never on a `.macrospace` folder (any case, any part of the path), nor on a microspace already; a relative path is from the macrospace's root, an absolute one is checked after realpath
  - `mover-deliver` and `mover-restart` act on this harness's own mover only; with none they are refused
- **No client sees** a line or its answer
- **Refused and recorded:** any other request from an agent (`decide`, `stop`, `input`, `share`, ...) is answered `ok: false`, "maha takes no stop line from an agent", and audited as a `harness` entry, `event` `agent-line-refused`, with `line`, `by` (`CODE/STAMP`) and `via` `agent`; never a field's value


## Starred agents

An agent is starred by its own `/star` and unstarred by `/unstar`; MICA keeps the mark in its conversation's `meta.json` (`starred`, written only when true). The wire is fx-microprotocol's star-agents.md (v6.5.0). A front end lists a starred agent first in its group; there is no request for a front end to set or clear a star.

- **An active agent:** its summary's `starred` ([Summaries](#summaries)), an agent session's, `true` or absent, never `false`
- **Read from `meta.json`** with the starter and role, once per conversation: when the agent's conversation is first known (a resume's at its start), and again at once on each `conversation-changed` that names another (a `/switch-agent`), so the summary never names the new conversation with the old star, under a MICA that never sends `meta-changed` too
- **`meta-changed`:** MICA sends `{"type":"meta-changed","starred":true}` at each start and switch and on each `/star` or `/unstar`. The harness takes it into the summary (`true` sets it, `false` takes it off, an absent field leaves it as it was), over the `meta.json` read, and broadcasts the changed summary as a `session-updated`. It never relays it: no client is sent it, and it is no last value for a late watcher. One that comes before the conversation is known holds over that conversation's first read
- **An inactive agent:** the `conversations` item's `starred` ([Listing conversations](#listing-conversations))


## The mover session

`kind` `mover`: the macromail mover (`fx-macromail run`, or `--macromail`'s program) speaking its JSONL protocol, for the whole macrospace.

**Start:** `{"type":"start","kind":"mover","location":"."}`. The location must be the macrospace root (`.`); the `payload` may be absent or `{}`, and any field in it is refused. The harness runs `fx-macromail run -r ROOT --log-level LEVEL` (fx-macromail 3.12.0 or later) in the root, at the harness's own log level, with its own environment (macroscope starts the harness through a login shell, so that is the shell's `PATH`, as macroscope gave the mover before).

**One per harness:** a `start` while a mover session is running doesn't start a second one: the requester joins the running one, as if it had sent `attach`, and gets `attached` (or `already attached to s3` if it watches it already). A mover that is still ending doesn't count, so a restart (`stop`, then `start`) starts a fresh one at once; the mover's outbox locks keep the old one, while it finishes, and the new one from moving the same message.

**Events:** every line the mover writes reaches every watcher as an `event`, whole and unchanged: `hello`, `microboxes`, `delivered`, `held`, `withdrawn`, `error`, `bye`, and any type it adds.

**Input:** `payload` is one mover request, a JSON object with a `type` (`restart`, `collect-deliver`, or a newer one); it is written to the mover as sent. Anything without a `type` is refused.

**Catch-up for a late watcher:** the mover's state as it stands, as `event` lines to it alone (each one the mover has sent):

- `hello`
- the latest `microboxes` report
- a `held` line for each message still held, in the order first held, each as last reported (a `delivered` or `withdrawn` for its `id` lets it go)

**Restarts:** the harness never restarts a mover itself, as macroscope never did: a mover that exits ends its session (`session-ended`, `exited`, with its code), and a client starts another. A clean restart is `stop` then `start`; the mover's own `restart` request (re-read the settings and walk again) goes through `input`.

**Ending:** like any session, its input is closed (the mover finishes the scan in hand, releases its locks, says `bye` and exits 0), and its process group is killed if it outlasts the stop timeout. Its lines after the session ended, its `bye` among them, go to no one.


## The old Reports folder

The `reports` session kind is gone since 1.135.0: the audit trail (below) took over Reports (the suite's design `audit-trail-design.md`, item 140451). An older FXIsoscope shows its Reports row only while `hello` lists the kind, so the row simply goes; an older FXMacroscope hides its row once `runs.jsonl` has gone.

- **Nothing writes `$(user-state)/reports/` any more:** not the harness (an agent's start and the resume queue are the audit trail's `agent` `started` and `harness` `resume-queue`), not the toolbox, not macromail
- **It ages out:** once a day, beside the audit trim, the harness deletes the whole folder when its newest record is more than 14 days old (when the old trim would have emptied it), and keeps a younger one; a record's time is its `id`'s UTC stamp, and with no record the newest change to a file in the folder stands for it. Each check is told in the harness's own log (stderr): `removed the old Reports folder ...` or `... is kept: its newest record is N days old`; no folder, nothing
- **The first-mail seed** (`mail`'s `first_from_other`, below) still reads its `agent-first-message` lines once, when its own store has yet to be made


## The audit session

`kind` `audit`: the user's audit log (`$(user-state)/audit/`), the record of what the agents did: tool calls, approvals, script runs, agents starting and ending, mail delivered. The wire and the log are microprotocol's audit log (v6.1.0, `microprotocol::audit`); the design is the suite's design `plans/2026-11-22-audit-log-design.md`, for the notifications, the seen mark and the notable set its `docs/audit-trail-design.md`, and for the phone's nanoagents its `docs/audit-trail-nanoagents-design.md`.

**Start:** `{"type":"start","kind":"audit","location":"."}`. The location must be the macrospace root (`.`, or `./`), and the payload empty, or `{"client_id":"<uuid>"}` (mitp 6.1.0's `Attach`: the phone's install id; anything else, or a `client_id` that is no UUID, is refused). There is no process (`pid` is absent), and an anonymous harness serves it too. A harness that keeps no audit log doesn't list `audit` in its `kinds` and refuses the start (`this harness keeps no audit log`).

**One per harness:** a `start` while one runs joins it (`attached`).

**Events:** the starter, and each watcher as it joins, gets `{"type":"audit","chain":{...}}`, the snapshot: the chain as the harness last verified it, no entries. Every chain the session sends carries `seen` (the shared seen mark, `$(user-state)/audit/seen.json`) and `unseen` (the notable entries above it, mitp's `is_notable`). The snapshot of a watcher whose start named a `client_id` also carries `nano_seq`, the last `client_seq` written for it (0 when none): its presence says this harness takes `audit-nano`; a watcher that named none gets no `nano_seq`. The rest is asked for:

| Input `payload`                                                                               | Answer                                                                                                                                                                                                                     |
| --------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `{"type":"audit-query","filter","before","limit"}`                                            | to the asker alone, `audit-page`: entries newest first, below `before` (a `seq`), at most `limit` (1 to 1000; default as mitp's `Query::page_size`), and `next` when more remain                                           |
| `{"type":"audit-follow","filter"}`                                                            | nothing now; from then on `audit-appended`, the new entries that match, with the chain; one follow per watcher, replaced by the next, ended when it detaches                                                               |
| `{"type":"audit-verify","seqs":[...]}`                                                        | to the asker alone, `audit-hashes`: each `seq`'s hash in order (`null` for one not in the log), and the chain; more than 1000 `seqs` is refused (`... at most 1000 at once`)                                               |
| `{"type":"audit-notified","session","location","what","ask","seq","title","body","shown_at"}` | nothing when written (a `notification` `shown` entry); a refusal to the asker alone when the harness can't place it (below)                                                                                                |
| `{"type":"audit-seen","seq"}`                                                                 | to every watcher, `{"type":"audit-seen","chain"}`: the mark raised to `seq`, clamped to the chain's head first (so a wrong `seq` can't pin it), never lowered; a raise that changes nothing still sends the chain as it is |
| `{"type":"audit-nano","client_id","entries"}`                                                 | to the sender alone, `{"type":"audit-nano","chain"}`, whose `nano_seq` is the cursor after it (below); a refusal, writing nothing, when the frame is refused                                                               |

A filter's `notable: true` (mitp 5.19.0) narrows a query or a follow to the notable set, anded with its lists. A notable entry a watcher's follow misses (or a watcher with no follow) still gets it a bare `audit-appended`: no entries, the fresh chain, so its badge stays true.

**`audit-notified`** reports a notification a client showed (`what`: `ask`, `held`, `mail`, `not-answered` or `alert`). The harness places it or refuses it:
- **`alert`** (mitp 6.9.0): `seq` must be an alert's in the log (mitp's `is_alert`), as the alert's push named it ([Alerts from the audit log](#alerts-from-the-audit-log)); the entry is by the root, `about` the `seq`; a `seq` that is no alert's is refused (`seq N is no alert in the audit log`)
- **`ask` and `not-answered`:** `session` must be a live session; an `ask` given must be its open ask or the last one it had (`not-answered` may omit it; `ask` may not); the entry is by the agent, `session_kind` `agent` (or by the root, `mover`, for Macromail's, whose one ask is `held`: any other `ask` is refused)
- **`held`:** `session` must be the mover's; the entry is by the root, `ask` `held`
- **`mail`:** `location` must be a microspace with mail waiting, by the mover's latest report; the entry is by that microspace, with no `ask`
- **The cap:** 30 reports a minute per client (mitp's `NOTIFIED_PER_MINUTE`), the minute starting at its first; past it each is refused, and as the minute ends one `audit` `dropped` entry counts them (`client`, `remote`, `count`); a shutdown writes the counts still open
- **`client`** is `phone` only for a client that registered a push token, else `mac` (a phone that registered none is `mac` too); `remote` whether it came over the network; `client_name` is left out, as no client sends the harness a name; `title` and `body` are capped at 120 characters

**`audit-nano`** (mitp 6.1.0) carries what the phone's nanoagents did, at most 50 entries in rising `client_seq`; each is written as a `nano` entry, once, whichever window of the Mac gets it:
- **All or none:** a frame with a `client_id` that is no UUID, too many entries, a `client_seq` that doesn't rise, or one entry of a bad shape (mitp's `Nano::shape_error`, whose text is the refusal's `detail`) is refused whole
- **The cursor:** per `client_id`, the last `client_seq` written, kept in `$(user-state)/macroharness/nano-clients.json` (with the log's head when it was saved) and taken as the larger of the file's and the log's own; entries at or below it are skipped, so a resend, or the same frame to two windows, writes each once. An empty frame asks for the cursor
- **One writer at a time:** every harness of the Mac reads the cursor, appends and saves the file holding `nano-clients.lock` beside it; the appends take the log's `.lock` each, as every append does. A harness that dies after appending and before saving leaves the log ahead of the file, and the next frame takes the cursor from the log
- **A gap:** when the first entry left is above the cursor plus 1, a `dropped` entry goes first (`count`, the entries missed; `oldest_client_at`, the first entry's `client_at`; no `client_seq`)
- **The cap:** 300 entries a minute per `client_id` (mitp's `NANO_PER_MINUTE`), counting those written after the skip; a frame that would pass it is refused and writes nothing. The minute starts at a frame, and starts again at the first frame after it has run out, with no timer
- **Each entry** keeps the phone's fields (`title`, `why` and `message` capped at 120 characters), with `client` `phone`, `remote` and `client_id` added; its `at` is the harness's time, `client_at` the phone's. `client_name` is left out, as no client sends the harness a name. A `nano` entry is never notable, so it sends no bare `audit-appended`

A refused request is answered with `{"type":"audit-error","kind":"query"|"follow"|"verify"|"notified"|"seen"|"nano","detail"}` (mitp's `Event::Error`), to the asker alone, the end of its wait: a verify of too many `seqs`, a notification the harness can't place, a seen mark it can't write, an `audit-nano` refused (above), a request of one of these kinds the harness can't read, or a read of the log that fails. A line of no known kind is the wire's `error`.

**What the harness writes** (besides miha's and mito's entries, which it reads):
- **`harness`:** `started` as it starts (`version`, `pid`, `anonymous`); `resume-queue` as the resume queue settles (`mode`, and the `resumed`, `held`, `skipped` and `failed` lists: each agent as `CODE/NAME`, or `microspace/stamp` when it has no address, and for the held, skipped and failed its `reason` and `detail`, each left out when there is none)
- **`approval`:** each approval a client answers (`via` `mac-transcript` or `phone` for a `decision` line, `decide` for an answer by ask id, from a notification or a Mac card's button; `notification` before 1.158.0), with the client that answered (`client`: `phone` for one that registered a push token, else `mac`; `client_id`; `remote`), the ask's `ask` and MICA's `call_id` when its gate gave one; a `stop` at an open approval declines it. An answer that opens a pass says which in `grants` (mitp 6.9.0): `five-minutes` (a `5`, or `decide` `five-minutes`, at a gate that can open the five-minute pass; at one that can't, either is a plain approval with no `grants`) or `read-pass` (an `r` at a gate that offers the read pass, or `decide` `read-pass`), the latter with `pass_host`, the gate's `read_pass_host`
- **`notification`:** an ask's episode, each entry keyed by `ask` (mitp's `ask_key`): `asked` (`pushed`, the phones alerted, 0 on screen; `on_screen`, true only when a phone has the session showing, never for a Mac window's focus), `reminded` (the ask still open after 2 minutes: `pushed`, the phones alerted again; `on_screen` at the reminder), `dismissed` (`client`), `shown` (from `audit-notified`), `ended` (`outcome` `answered`, with `where` `phone` or `mac`, or `withdrawn`; `waited_ms`, wall time with Mac sleep included, marked `clock` `wall`; an older entry has no `clock` and its figure leaves sleep out). Held mail is keyed `mover`/`held`. A session closed (`stop`) while it asks writes no `approval`, and its ask ends `withdrawn`; so does each ask still open at a shutdown (the next harness asks anew, under a key of its own). `alerted` (by the root, no `ask`): a push about an audit entry, `what` `alert` or `crash`, `about` its `seq`, `pushed` the phones it went to ([Alerts from the audit log](#alerts-from-the-audit-log)). A push that fails writes no entry: it is noted in the harness's log (`logs/fx-macroharness/`)
- **`access`** (mitp 6.9.0, by the root): `paired` as a phone's token is first registered (with `client_name` null: no client names itself to maha), `forgotten` as one goes (`why` `removed` by `push-unregister`, or `gone` when APNs calls it so), each with `device`, the token cut short, never the whole; `refused`, the listener's refusals (a 401: no or a wrong token, on `/v1/stream` or `/v1/request`; any other path is a 404 and never refused), gathered per remote per minute, the first refusal starting it: `remote` (the IP, no port), `path` (the first one's, with no query string or fragment, capped at 120 characters) and `count`; at most 64 remotes are counted apart in one minute, the rest together as `remote` `other`, and a shutdown writes the counts still open
- **`agent`:** each folder agent's `started`, `first-message` (a start for another), `resumed`, `restarted`, `stopped` and `ended` (`end-agent`, `closed`, `crashed`)
- **`nano`:** each entry of an `audit-nano`, and `dropped` for a gap (above)
- **`mail`:** each message the mover delivers; `first_from_other: true` on the first an agent gets from someone other than its starter (once per sender and recipient, kept in `$(user-state)/macroharness/first-mail.json`)

Once a day it trims the log to 90 days, and says on stderr when it passes 500 MB.

**The chores** (mitp 7.15.0, `audit::chore_fields`): each run of the harness's own chores ends in a `harness` `chore` entry.

- **`what`:** `tmp-sweep` ([The tmp sweeps](#the-tmp-sweeps)), `audit-trim` (the trim above) or `report-age` ([The old Reports folder](#the-old-reports-folder))
- **`ok`** and a one-line `detail` (what was done, or why it failed)
- **Routine** when `ok`, notable when not


## The resume session

`kind` `resume`: the queue of agents the harness brings back after a relaunch, for a front end that shows a strip of it. The wire is microprotocol's resume queue (`microprotocol::resume`), with its fixture `docs/fixtures/resume-session.jsonl`; the design is the suite's design `resume-after-relaunch-design.md`. The harness serves the session itself, with no process (`pid` is absent), and an anonymous harness serves it too (nothing is resumed there: its snapshot is the empty one).

**Start:** `{"type":"start","kind":"resume","location":"."}`; any other location, and any `payload` field, is refused. **One per harness:** a `start` while a resume session runs joins it and gets `attached`. It ends with its last watcher.

**Event:** one `event`, `{"type":"resume-queue","state":...,"entries":[...]}`: the whole queue, never a delta. A watcher gets the latest on starting or joining (to it alone); every watcher gets a new one whenever the queue changes. A snapshot with no entries says the queue is done.

- **`resumed`** (mitp 8.16.0): never sent (item 051116); the queue shows only itself
  - the agents a relaunch brought back are in the audit trail's `resume-queue` entry (**The report**, below), not the snapshot
  - "nothing to resume" is `entries` empty

- **`state`:** `running`, `paused` (a client sent `resume-pause`) or `held` (the whole queue waits: `reason` says why, `ask`, `rejected`, `load` or `pacer`, the first that applies in that order, with `resets_at` for a rejected window; `pacer` is the pacer's 0 slots, and leaves the entries `queued`; `load` while the Mac is hot, its thermal pressure heavy or above, and its entries show `held` for `load` too); `pace` is `single` when the pacer has one slot, else absent
- **An entry:** `microspace`, `stamp`, `name` and `address`; `why` (`mid-turn` for an agent cut off mid-turn, `standing` for one that was idle and standing, `limited` for a running agent stopped by a usage limit, `open` (123420): no longer sent (034624)); `state` (`queued`, `starting`, `held`, `skipped`, `failed`) with `reason` (for `held`: `ask`, `load`, `cap`, `age`, `crash-loop`, `locked`, `rejected` or `credit`), `resets_at` (a limited entry held for `rejected`), `detail` and `since`
- **`account` on an entry** (mitp 6.22.0) is not filled yet: it is always absent, which does not mean the entry has no account
- **Order:** standing agents first, then the cut ones, the most recently changed first
- **An entry leaves** when its agent's turn ends, when it reaches a gate (approval or a question), or when someone else started it; skipped and failed entries stay listed until the queue is done, and go with the empty snapshot

**Input:** `payload` is one of:

- `{"type":"resume-pause"}`: nothing more starts; the entries already started carry on

**A rejected window holds only the agents on the subscription** (104857): the book keeps each agent's `provider` and `usage_limits` (from its session summary), and the queue's `rejected` hold applies while some queued entry spends the subscription (`usage_limits` not `false`); an entry on an API provider is not held by it, and the log says so once
- `{"type":"resume-go"}`: clears a pause and the `ask` hold, and is Try now for every limited entry; it forces nothing else
- `{"type":"resume-go","microspace":...,"stamp":...}`: starts that entry now, past the age, load and crash-loop holds and the pacing (`cap` and `locked` may still refuse it); for a limited entry, Try now whatever its hold
- `{"type":"resume-go","all":true}` (`resume-go-all`): a bare go, and every held entry started as a targeted go does, past its hold (`cap` and `locked` may still refuse one)
- `{"type":"resume-skip","microspace":...,"stamp":...}` or `{"type":"resume-skip","all":true}`: drops one entry, or every one not started, from the queue (it stays listed as `skipped`); a bare `resume-skip`, or a `microspace` without a `stamp`, is refused
- anything else is refused (`a resume session takes only ...`)

**What the harness remembers:** the book of agents, in `Remembered.agents` of `.macrospace/harness.local.json`: each agent's microspace, conversation stamp, state (`working`, `idle`, `waiting`, `approval` or `paused`), when it last changed, how many times it has been resumed since its last finished turn (`cuts`), and whether it was stopped (`stopped`). The book follows the agents while the harness runs, and a shutdown leaves it as it stood: that is what the next harness reads. An agent a client stopped is remembered as stopped and is not resumed; so is one whose last watcher left (a tab closed) and stayed away for a few seconds, but not one whose watchers left in the moments before the harness shut down: a client that quits detaches every pane and then closes the input, and the agents it leaves are resumed by the next harness. A client that means its agents to stay stopped (macroscope, for a window close the human confirmed) sends a `stop` for each, whatever follows, even the input closing straight after: a `stop` marks the agent stopped and it is not resumed, where a `detach` and then the end of input (a quit) leaves it to resume. The `stop` goes in place of the `detach`, not after it: a `stop` for a session that has already ended (its last watcher detached, or its MICA gone) is refused with `no-session` and marks nothing. An entry not seen for a week is forgotten.

**Config `resume`:** `auto` (default) starts the queue at once; `ask` holds it (`state` `held`, `reason` `ask`) until a client sends `resume-go`; `off` resumes nothing. The key is read from the same four files as the rest of `[macroharness]`, the narrowest winning (the user's `macrospace.toml` and `macrospace.local.toml`, then the macrospace's `config.toml` and `config.local.toml`); any other value is refused as a bad config.

**The option `--resume MODE`** (ev-maha-1):

- `auto`, `ask` or `off` overrides `resume` for that run only, over every file; nothing is written
- Any other value is refused at start (exit 2, naming the option)
- A front end passes `--resume ask` for "resume this once, as ask"
- **The old variable `FX_MACROHARNESS_RESUME`** still works, for one minor release, read only when the option isn't given; a run that takes it logs one deprecation line on stderr
  - unset or empty, it says nothing; any other value is refused at start (exit 2, naming the variable)

**Resuming an agent:** the harness starts the agent's conversation again as a new agent session, announced to every client like any other. A cut-off agent is then given a neutral line, `Carry on with what you were doing.`, at its first prompt (a `line` with `origin: "harness"`, through the [on-idle queue](#the-on-idle-queue)); the agent's own harness (MICA) owns the note that tells it it was resumed. A standing agent that was idle is only started, and sent no line. Lines the human had queued (the `watcher` entries of the [on-idle queue](#the-on-idle-queue)) are kept in the book (`queued`) and go first, as his own lines with no origin, then the carry-on; an idle agent with lines queued is resumed for them, with no carry-on.

- **The queued lines are on disk:** the book keeps their text in the harness's state, so it outlives the harness
- **Text only:** a line's other fields (an `editor_context`, a `shell`) are not kept, so a resumed line goes as plain text
- **With `resume` `off`,** nothing is resumed, and the lines queued for the agents that were cut off are dropped

**Limited agents:** a running folder agent whose MICA says it is stopped by a usage limit (its `limit` event) becomes an entry of the queue, listed with the relaunch's, `why` `limited`:

- **Held:** `reason` `rejected` with the limit's `resets_at` (a window), or `credit` (credit and a cap: no reset known)
- **The try:** at its reset (a minute past `resets_at`; while a fresh usage figure still says rejected with a reset ahead, a minute past that one instead, and the entry's `resets_at` shows it), or on the human's go, the harness sends the agent an empty `line` with `origin` `harness` at its prompt, and MICA sends the failed turn again; the entry is `starting`
- **An early lift:** a `rejected` entry is tried before its reset once every usage figure of its source observed since its hold rejects nothing; a figure with extra usage open (`overage.in_use` true, or `overage.status` `allowed` or `allowed_warning`) rejects nothing; a `credit` entry waits for its lift
- **The lines it gets:** that empty line, and a mail nudge as a probe; every other harness line stays held until the lift; MICA's own retry timer runs only when no harness runs it
- **The mail probe:** a mail nudge goes to a limited folder agent at its prompt at most once every ten minutes, with a pacer slot; never for another account's limit (that one is tried at once instead), nor while a figure of the limit's source is rejected with a reset ahead; the entry stays `held`
- **Paced like the rest:** on the lift, the entries go by the queue's rules (one at a time while `pace` is `single`); an entry waiting at an approval or a question (the cold-resume gate) spends nothing and keeps no place, so the next one goes; the queue's own `rejected` hold, a relaunch's, doesn't hold them: their own limit does
- **Still on:** a try the limit rejects again is held again, retried no sooner than ten minutes on, with no new beacon (MICA's, for the same limit)
- **A try that did nothing:** an agent still limited two minutes after its try, having run no turn, is queued again when the active account has changed since the try or its reset has passed; otherwise it is held again, as a try the limit rejects is, so it is not tried in a loop
- **An account switch:** every entry of a Claude subscription's limit is queued for a try, whether `held` or `starting` with no turn run yet (its try went on the old account), unless the new account's figure is rejected; a `queued` one stays as it is
- **Leaves** when MICA lifts the limit (its bare `limit` event), and when its session ends; a relaunch's entry for the same agent, still open, comes first

**Pacing:**

- as many cut agents at a time as the pacer's free slots, less the warm agents it holds ([Pacing to the quota](#pacing-to-the-quota)); `pace` is `single` when one slot is free; under `off`, all of them at once (the cap on active agents still holds); a standing agent's start uses no slot
- the machine's load holds nothing: only builds load it
- a rejected usage window holds the whole queue until its `resets_at`
- an entry whose agent last changed over a day ago is held (`age`); one already resumed once without finishing a turn is held (`crash-loop`), so a conversation that kills its harness is not started in a loop
- the cap on active agents, and a conversation another session holds, hold an entry (`cap`, `locked`); both are looked at again every few seconds, and the entry starts when they clear
- **a held entry is listed once:** an entry held for itself (`age`, `crash-loop`, `locked`) is shown held, with its reason, in this relaunch's queue and its report, and is idle in the book from then on (its queued lines dropped there, its cuts kept), so later relaunches list it no more; the human resumes it by hand, with a targeted `resume-go` while the queue lasts (it still gets its queued lines and the carry-on) or by opening it; holds for the whole queue (`ask`, `rejected`, `pacer`) and `cap` leave the book as it was
- an entry that does not reach its first prompt in two minutes is `failed`

**The report:** when the queue settles, the harness writes one `harness` `resume-queue` entry in the audit trail ([The audit session](#the-audit-session)): the `mode`, the agents resumed (each as `CODE/NAME`, or `microspace/stamp` when it has no address), and for each of the others an entry of its `agent`, its `reason` (the hold's wire name, with `held`) and its `detail` (with `failed`), each left out when there is none. Each agent is in one list, the one for the state it ended in: an agent started and then held for its limit is held, not resumed. A harness that finds nothing to resume still writes one, every list empty, so a check that found nothing is on record; with `resume` `off` it writes none. (Before 1.135.0 it also appended a `resumed` record to `runs.jsonl`.)


## The on-idle queue

Each agent session has a queue of lines to submit the next time its `prompt` gate opens (MICA idle or away). The harness answers the `prompt` with the next entry's whole line, as if a watcher had typed it (its `text`, and any other field it was queued with, such as `shell` or `editor_context`, exactly as it came), so every watcher sees the line and gets `gate-resolved`; a watcher's draft is never touched. A slash command (`/switch-convo ...`) is a line like any other, and MICA acts on it as if typed.

**Sources:**

- `watcher`: a watcher's own line, sent with `queue` while the agent is busy. Any watcher may take one back with `unqueue` (by its `id`). It goes as that watcher's submission, if it still watches (so a `$` line's `shell` gate goes back to it), else as the harness's
- `mail`: [mail prompting](#mail-prompting)'s nudge, `check your macromail: ...`; only mail prompting withdraws it, so `unqueue` refuses it
- `schedule`: a [reminder](#reminders)'s run, sent with `origin` `schedule` and `reminder` (its id); only its agent's file moving it on, or its cancel, withdraws it, so `unqueue` refuses it

**Order:** every `watcher` entry before every `mail` and `schedule` entry (the human's own words first); the `mail` and `schedule` entries oldest first, together.

**Delivered together:** at a `prompt`, the leading run of `watcher` entries with no `shell` goes as one line: their texts joined with a blank line (`"\n\n"`), no header, with the other fields (its `editor_context`) of the last of them, submitted as the first one's watcher if it still watches, else as the harness's. A `$` line (one queued with a `shell`) goes alone, in its place, and so does each `mail` or `schedule` entry; the rest wait for the next `prompt`.

**Requests:**

- `{"type":"queue","session":"s1","text":"...", ...}`: from a watcher of an agent session; every field besides `type`, `req`, `session` and `text` is kept with the entry and sent to MICA with the line when its turn comes (so a `$` line queued with `"shell":"2"` runs in shell 2, and an `editor_context` reaches MICA); the summary's `queued` still shows only `id`, `source`, `client` and `text`. Replied to with `queued` and the entry's `id`. If the `prompt` is open already, the entry goes at once. With `"append":true`, the text is added to the last `watcher` entry instead (joined with a blank line, the entry taking this line's other fields), and the reply has that entry's `id`; the summary's `queued` shows the new text. A new entry is made, as without `append`, when there is no `watcher` entry, when the last one is a `$` line, or when this line is one. A harness before 1.124.0 ignores `append` (a new entry)
- `{"type":"unqueue","session":"s1","id":"q2"}`: from a watcher; replied to with `unqueued`. An unknown id, or a `mail` or `schedule` entry, is refused with an `error`

**For clients, the rule for a submission:** if the agent's `prompt` gate is open, answer it with `input` (a `line`); otherwise `queue` it. A `line` with no `prompt` open is refused. If an answer loses a race (the gate taken, or closed, meanwhile: an `error`), `queue` the text instead of dropping it.

**When the session ends,** its queue goes with it, but at a restart or a quit of the harness:

- **A restart keeps the human's lines:** the agent's own `restart-requested` and a front end's `restart-agent` (which `hello` names `restart-folder-agent`) move the `watcher` entries to the new session, in order ([Agent sessions](#agent-sessions)); a front end's Restart should use it, so nothing queued is lost (122248)
- **A quit of the harness keeps them** in the book, for the resumed session ([The resume session](#the-resume-session))
- **Any other end drops it:** a `stop`, a `stop-agent`, the last watcher leaving, or the instance exiting by itself; nothing queued is sent to a later session, even on the same conversation

**A view** (a viewer or an editor) runs no agent, so it has no queue: `queue` on one is refused. An agent on a file queues in its own agent session.

The queue shows on the agent's summary as `queued`, in the order its entries will go, so a panel can show what will be sent:

```json
{"state":"working","activity":"working","mail":1,"queued":[{"id":"q2","source":"watcher","client":1,"text":"and tabs"},{"id":"q1","source":"mail","text":"check your macromail: 1 new"}]}
```

- `id`: the entry's, unique within its session (`q1`, `q2`, ...)
- `source`: who queued it, `watcher`, `mail` or `schedule`; a client ignores a source it doesn't know
- `client`: on a `watcher` entry, the id of the client that queued it (compare `hello.client`), for display
- `text`: the line it submits


## Pausing

The harness owns pausing, so every client pauses the same way and sees the same state, with no attach: `label` and `pause` come from any client, watching the session or not.

**A terminal's paused label:** a label only; nothing reaches the shell.

```json
{"type":"label","req":"r19","session":"s3","paused":true}
{"type":"labelled","req":"r19","session":"s3","paused":true}
```

- `paused` `true` sets it, `false` clears it; either at any time, whatever it was (the reply says what it is now)
- It shows as the terminal's summary's `paused`, so every client is told by `session-updated`
- **The harness clears it** when the shell works again:
  - any watcher's `input` (typing; a `resize` or `take-control` isn't)
  - a command starting: OSC 133;B (`ESC ] 133 ; B`), as macroscope's ZDOTDIR shim has zsh send from `preexec`
  - output while a command runs: from its 133;B until the next prompt's OSC 7. Output at a prompt (a redraw, a resize's repaint, typing's echo) leaves it
- It ends with its session; a new terminal starts unpaused
- Refused (`error`) for a session that isn't a terminal

**An agent session's pause:** the harness does what the human does at the keyboard, blank Enters at MICA's prompt, until MICA says it is `away` (its `title`, after three empty submissions in a row).

```json
{"type":"pause","req":"r20","session":"s1"}
{"type":"pausing","req":"r20","session":"s1"}
```

- **Refused** (`error`) unless the agent is idle at its prompt (`state` `idle`, `gate` `prompt`) with nothing queued and no pause going; so refused while MICA works, asks, starts up or is asleep already ("it is asleep already", "it is going to sleep already"). The message says which
- **Refused for an agent that stays awake** (its summary's `stay_awake`; staying awake, below): "it stays awake"
- **`pausing`** replies once the first blank Enter has gone; every watcher sees the `prompt` answered (`gate-resolved`), as for a queued line
- **One per returned `prompt`,** at most three in all: MICA's answer to a blank Enter is its `title` and a fresh `prompt`, and each such `prompt` gets the next blank, until MICA is `away`
- **It stops at once** on anything else from MICA (a blank Enter after a failed turn resends it: at most one retried turn, never a run of them), on any watcher's own `input` (a line, ⌃C; a `replay` asked for isn't), and at a `prompt` with a line queued, which then goes instead ([The on-idle queue](#the-on-idle-queue))
- **While it goes,** the agent's summary has `pausing: true`; then MICA's `away` title makes `state` `paused`. An agent resumes as ever: when someone sends it something, or by `unpause`
- Refused for a session that isn't an agent (a terminal's pause is its label)

**Unpausing an agent:** MICA wakes from `away` with no turn, as it does for the human's Enter at the keyboard.

```json
{"type":"unpause","req":"r32","session":"s1"}
{"type":"unpaused","req":"r32","session":"s1"}
```

- **The harness answers MICA's `prompt` with `{"type":"unpause"}`** (microprotocol's `GateReply::Unpause`, 5.17.0), and replies `unpaused`; every watcher sees `gate-resolved`, then MICA's `title` and its next `prompt`
- **A pause still going** (`pausing`, MICA not `away` yet) is stopped instead: no more blank Enters, and the reply is `unpaused`
- **Refused** (`error`) unless the session is an agent, `state` `paused`, at its `prompt` gate, and not restarting ("it isn't asleep (it is ...)"); and for a MICA whose `hello` doesn't offer `unpause`: "this agent's MICA is too old to wake; send it a message or restart it". The summary's `can_unpause` says when it would be taken
- `hello`'s `features` names it `unpause`

**Staying awake:** an agent set to stay awake (its own `/stay-awake`; `/allow-sleep` clears it) doesn't go to sleep, so `pause` refuses it. The wire is fx-microprotocol's (v6.12.0; the suite's design `2026-11-27-asleep-design.md`).

- **The summary's `stay_awake`:** `true` while set, absent otherwise, never `false`; an agent session's, attached to a file or not, never nested under a view's; taken from MICA's `meta-changed` `stay_awake` as `starred` is ([Starred agents](#starred-agents)), but never from `meta.json`: a conversation starts with it unset until its `meta-changed` says, and a switch to another conversation leaves it behind (MICA's `meta-changed` at the switch says `false` anyway)
- **The summary's `can_stay_awake`:** `true` when MICA's `hello` `features` names `stay-awake` (`HELLO_FEATURE_STAY_AWAKE`), so a viewer offers the toggle (it sends `/stay-awake` or `/allow-sleep` as a line); absent otherwise

**Pause Inactive Sessions** is a `pause` for each agent session, and a `label` for each terminal neither `paused` nor `running`, from the client's list alone; a refused `pause` just means that agent isn't inactive.


## Mail prompting

The harness tells agents about their macromail itself, from the mover session's `microboxes` reports: it routes each waiting message to a conversation, and queues a prompt for that conversation's agent session on its [on-idle queue](#the-on-idle-queue). A client needs no mail logic of its own on the harness path.

**Routing,** per waiting message (`inbox_messages`, matched by stamp, so a renamed conversation still matches):

1. the conversation the message is addressed to (`to_conversation`, a stamp: a reply's, or one named with `fx-macromail send --address CODE/NAME`, from another microspace or from a conversation of the same one), if it exists
2. else the microbox's `recipient`, if it exists
3. else the conversation of the microspace's latest live agent session; else its newest conversation (by `last-active`)
4. else a new conversation

A conversation exists when the agent store (`.microspace/agents/`, else `.microspace/convos/`) holds it (not under `z_archive/`).

**Mail for one conversation** wakes that conversation, not the microspace's recipient or another session there: its agent session gets the nudge, which names that conversation's mail only; if it has no session, one is started for it ([Starting for mail](#mail-prompting)). Mail with no `to_conversation` goes to the recipient as before, and so does mail for a conversation that no longer exists.

**When it prompts:** whenever the session's mail changes, or it goes idle, the harness queues a nudge (source `mail`) if the session has mail it hasn't handled and a nudge is due; there is one mail entry at most, and its text is kept current while it waits:

- **A limited agent is held:** no urgent line goes to an agent whose summary is `limited`, and a nudge goes to a folder agent only as a probe (see "Limited agents" above), to a file agent not at all; when MICA lifts its limit, one nudge covers what came since
- **The text** says what is waiting, then what to do: `check your macromail: 3 new (navi, macs ×2): read them all (fx-macromail read --new), then decide what to act on`
    - for a session that carries mail (`mail_ids`), the instruction says instead that the mail is in the turn and archived when it ends, so it needn't be read (`: the mail is in this turn below and archived when it ends, so don't read it (if none is there, read it with fx-macromail read --new), then decide what to act on`)
    - `N new` counts mail it hasn't nudged about; `N waiting` counts mail it has, when none is new; `N waiting, K new` is both
    - the names are the senders, read from the message ids (`<stamp>-<from>-<to>.md`), in the order of the message ids, with `×k` for more than one; `other` stands for a message whose sender its id doesn't say, and no names are given when none is known
    - urgent mail (sent `fx-macromail send --urgent`: the report's `urgent: true`) comes first, counted, with its senders, then `;` and the rest: `check your macromail: 3 new (1 urgent from arch; navi, macs)`
    - the ids (without `.md`) follow in brackets, `[id, id]`, before the instruction, only when the line up to them fits in 100 characters; the instruction always comes
- **A burst is gathered** (114029, 145030): mail is urgent, normal or low (the report's `urgent: true` or `low: true`; every copy is low), and each kind has its wait, counted from when the mover first reported each message (low mail: see below)
    - **urgent:** due at once
    - **normal:** due once the oldest new normal message is `mail-wait` old (3 seconds); later mail doesn't push it back
    - **low** (075434): never due on its own; it rides in with any other nudge, or is due once the oldest new low message is `mail-wait-low-max` old (900 seconds), the ceiling; its wait counts from the id's stamp (capped at the ceiling), so a restart doesn't restart it
    - **low mail alone starts no inactive agent** before its ceiling: it stays in the inbox, unmarked, and each report looks again; a `mail-deliver` still nudges a live agent at once
    - **kept low mail** comes back after the `repeat` as other kept mail does, since it is past its ceiling by then
    - **an address's own wait** (`mail-wait-for`, e.g. `arch/leadarch` 600 seconds) holds its normal and low mail alike for that long
    - one nudge covers everything waiting, whichever kind made it due, so low mail rides with a normal nudge
    - mail already gone from the inbox (archived since the mover's last report, say by the agent's own end-of-turn check) is not nudged for: the harness checks the files before it queues or sends a nudge (053319)
    - the same for an idle agent or a busy one; a busy agent's nudge then goes at its next prompt, so mail that waited through a turn goes as the turn ends, and low mail never interrupts a turn
    - each nudge that goes is one `info` line in the harness's log: `mail nudge to CODE/NAME: N messages (U urgent, M normal, L low), the oldest Ss old`, then `; C carried` when it carried ids (below), then `: ID (SENDER, PRIORITY); ...` naming each message (priority `urgent`, `normal` or `low`; sender `?` for an id of another shape; at most 20, then `; and N more`) (084046)
    - beside it, one `info` line `wake-held CODE/NAME: wait MS ms, N mails merged, classes C,...`: how long the oldest message was held in ms (0 when the mover never reported it), how many messages the one wake covers, and each one's class (`urgent`, `normal` or `low`), in order (105113)
    - and one `info` line `wake_cause CODE/NAME: mail|reminder|grant` for each wake: `grant` when the pacer had held the line and lets it go now (whatever woke it), else `mail` (a limited agent's probe too) or `reminder`
      - a watcher's line logs no cause
- **Handled:** a message is handled once a turn the harness nudged it in ends normally (the `prompt` gate comes back with no error `notice` and no watcher's interrupt in between), or the agent reads, archives, replies to or keeps it (the `mail-keep` tool with the id in `ids`, or a tool call whose banner's `command` is an `fx-macromail` command naming the message's id with the word `read`, `archive`, `reply` or `keep`; or `fx-macromail read --new`, or `-n`, which handles every message posted to the session that the harness had seen when the command ran, so mail landing mid-read is still nudged about); mail reported again after it went is new
- **Kept mail comes back** (153228): handled mail still in the inbox `repeat` (30 minutes) after it was handled is unhandled again
  - it is nudged at once, as waiting mail, busy agent or idle (a busy one's at its turn's end), and carried in `mail_ids` as new mail is
  - handling it again starts its 30 minutes afresh; archiving it ends them
  - the time runs from the first look after it is handled (mail the agent reads on its own: its next line, mid-turn or not); mail a nudge named, from that nudge's turn's end, and it is held back while that turn runs
- **A turn that dies** (an error `notice`, or a watcher's interrupt) handles nothing: an idle agent whose mail is still unhandled is nudged again after 1 minute, then 5, then 15, then every 30 minutes; the wait restarts when the failed turn ends, and new mail resets the schedule
- the entry is withdrawn if the mail it was for has all gone before it is sent
- the `line` it sends carries `"origin":"mail"` (`ORIGIN_MAIL`), so MICA records it as the harness's own nudge, not the human's typing: `{"type":"line","text":"check your macromail: 1 new (navi) [20261116000001-navi-ms]: read them all (fx-macromail read --new), then decide what to act on","origin":"mail"}`
- **Mail in the prompt** (mitp v8.21.0, mail-in-prompt.md): to a MICA whose `hello` names the feature `mail-in-prompt`, the line also carries `mail_ids`, which MICA reads into the turn itself
    - **Not all that waits:** only the oldest unhandled messages whose files fit 12 KB in all, oldest first; it stops at the first that doesn't fit
    - a message whose file can't be read is left out; with none that fit, the field is left out
    - **A normal end handles exactly those:** the turn they started ends normally, and the carried ids are handled, whether or not the agent ran a mail command
    - **What is left** gets the next nudge at once, carrying the next lot that fits; a message past 12 KB alone is never carried, so the agent reads it itself as before
    - **A cut-off turn** (an error `notice`, a watcher's interrupt) handles none of them: a failed nudge, as above
    - an older MICA's nudge carries no ids, and its mail is handled as above
    - a client's own `line` never carries `mail_ids`: the harness drops it, as it drops `origin` and `by`
    - `{"type":"line","text":"check your macromail: 2 new (navi, macs) [...]: ...","origin":"mail","mail_ids":["20261116000001-navi-ms.md","20261116000002-macs-ms.md"]}`

Mid-turn, or at an approval or a question, the entry waits in the queue until the `prompt` gate comes back.

**Urgent mail mid-turn:** urgent mail posted to an agent that is working (its summary's `state` is `working`, `approval` or `waiting`, and it isn't at its `prompt`; any agent session) is also sent to its MICA at once, as microprotocol's `urgent-mail` line (v5.12.0, urgent-mail.md), which MICA appends to the agent's next tool result:

```json
{"type":"urgent-mail","text":"[urgent mail from arch: \"Stop: rows 10-40 are taken\" (20261122050312-arch-maha). Read it now (fx-macromail read --message 20261122050312-arch-maha), then decide whether to change course before your next step.]","ids":["20261122050312-arch-maha.md"]}
```

- **Only to a working agent:** an idle agent gets the nudge, which starts a turn; mail a nudge has already named gets no line
- **The subject** is quoted on one line and cut to 80 characters (an ellipsis ends what was cut); a message with no subject, or no known sender, leaves that part out
- **Each id once,** and at most one line per session in 2 minutes; urgent mail arriving inside that gap goes in one line at its end (`; ` between messages, and `Read them now (fx-macromail read --new)`)
- **Nothing else changes:** the mail stays unread, and the nudge at the turn's end names it as ever; an older MICA skips the line

**Starting for mail:** a conversation with mail and no agent session gets one, started with no watcher (`session-started` to every client, with `{"conversation": ID}`, or `{}` for a new conversation). Such a session runs until it is stopped or exits; watchers may attach to it as to any other. **A Stop holds only the mail already waiting:** when a watcher stops a conversation's session (`stopped`, or `last-watcher-left`: its window closed, for an agent that is neither standing nor kept awake), the mail waiting for it then starts nothing, until a watcher runs it again; mail created after the Stop starts it, whether it names the conversation or comes for the microspace's recipient (nominated or followed), and its nudge names the held mail too. **A Stop Now (`stop-agent`) holds by the time of its request:** the mail posted to the agent then waits, marked `stopped`; mail that comes while its MICA exits is held, with no `mail-waiting`, and is routed afresh once the session has ended, so mail created after the request starts the agent again (a `restart-agent` before the exit lets all of it go to the agent). **A switch (`switch-requested`) holds the old agent's mail:** the mail posted to it waits, marked `stopped`, until a new message for it starts it again. An exit (a crash, an idle exit) and a shutdown (FXMacroscope quitting) hold nothing: the watchdog starts the agent again for its mail.

**When it can't post,** it says so with `mail-waiting` (to every client), and `mail-cleared` once the mail is posted or gone; a `mail-waiting` goes again when its `count` or `reason` changes:

| `reason`         | Meaning                                                                                                                                                                             |
| ---------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `held-elsewhere` | the conversation's lock is held by a MICA this harness doesn't run; rechecked every few seconds, and started for once free                                                          |
| `stopped`        | a watcher stopped the conversation's session; started for again when a watcher runs it, or when mail created after the Stop comes for it; none for mail the agent had read and kept |
| `no-agent`       | starting an agent session for it failed, or the microspace is at its cap, or the agent failed and mail has started it ten times since the human last did; the watchdog tries again      |

`conversation` is absent for mail bound for a new conversation.

**The recipient follows the human, unless one is nominated:** each change runs `fx-macromail recipient --microbox DIR` (with `--macromail`'s program), and on success the mover is sent `restart`, so its next report shows it. A microspace with no mail (no `.microspace/mail/`) is left alone.

- **Follow:** when a watcher's agent session starts, resumes, or moves to another conversation (`/new-convo`, `/switch-convo`), its conversation is followed (`--follow ID`). The latest wins. While a live conversation is nominated, fx-macromail changes nothing (and exits 0: no failure). In a session started for mail, only a conversation change caused by a line a watcher submitted (typed, or queued by a watcher) moves it: its start, and what follows the harness's own lines for mail, never do
- **Nominate:** a client's `nominate` request makes `conversation` (its full id, or its stamp) `location`'s recipient, and it sticks (`--set ID`); the reply `nominated` names it in full. Refused with an `error` for a location with no `.microspace/mail/`, a conversation it doesn't have, or fx-macromail's refusal
- **Nothing releases it:** a Stop, MICA quitting or restarting, the last watcher leaving and the harness shutting down all keep a nomination; only another nomination replaces it
- Whether the recipient is nominated is fx-macromail's to say (the mover's `microboxes` report carries it); this protocol doesn't add it


### Mail for a file's agent

The design is the suite's design `2026-12-02-one-kind-of-agent-design.md`. Mail addressed to a file's conversation (`to_conversation`, from a reply or `fx-macromail send --address CODE/NAME`), or going to a recipient that is one (`fx-macromail recipient --set`), goes to that agent as to any other ([Mail prompting](#mail-prompting)).

- **Running:** its agent session takes the nudge, as any agent session does
- **Not running:** the harness starts a plain agent session on the conversation (`{"conversation": ID}`), with no watcher, and opens no view; a start that fails is raised again by the stale-mail watchdog, at the steps of its ladder, as for any agent's mail
- **An editor open** on the file takes no mail: it runs no agent
- **A lost agent** (a package whose file is gone) runs as a folder agent: its mail reaches it by its stamp, and starts it, as any agent's does
- **An old store's orphan** (a conversation whose file is gone) has nothing to start: its mail goes to the microspace's recipient
- **Mail to a stamp that no longer resolves** goes to the microspace's recipient


## Terminal sessions

`kind` `terminal`: a login shell (`--shell`'s, run as `SHELL -l`) on a pseudo-terminal of the harness's own, with `TERM=xterm-256color` and `COLORTERM=truecolor` set over the harness's environment. A new session is always a new terminal; there is nothing to switch.

**Start:** the location is any folder in the macrospace (macroscope gives a microspace's root). The `payload` is optional:

```json
{"type":"start","kind":"terminal","location":"fx-microharness","payload":{"cwd":"docs","rows":40,"cols":120,"env":{"ZDOTDIR":"/path/to/shim"}}}
```

- `cwd`: where the shell starts, relative to the location (default the location itself); refused outside it, as an agent's `cwd` is
- `rows`, `cols`: its first size (default 24 by 80); each 1 to 1000
- `env`: variables for the shell, an object of strings, set over the harness's environment and over `TERM` and `COLORTERM` (macroscope passes its `ZDOTDIR` shim this way); a name that is empty or has `=` or a NUL is refused, and so is a value with a NUL
- Any other field is refused

**Bytes, as base64:** a terminal's traffic is bytes, not text: a read may end partway through a character or an escape sequence. So every payload carrying bytes has them in `data`, base64-encoded (standard alphabet, with padding); the client decodes and feeds them to its emulator in order.

**Events** (to watchers, in `event`'s `payload`):

```json
{"type":"output","data":"JCBscw0K"}
{"type":"size","rows":40,"cols":120,"control":true}
```

- `output`: what the shell wrote to its terminal, to every watcher
- `size`: the terminal's size, and whether this watcher controls it. The starter gets one straight after `started` (in control); every watcher gets one whenever the size or its controller changes, and a late watcher gets one first thing. A watcher shows the terminal at this size, whatever its own panel's

**Input** (from a watcher, in `input`'s `payload`):

```json
{"type":"input","data":"bHMN"}
{"type":"resize","rows":40,"cols":120}
{"type":"take-control","rows":40,"cols":120}
```

- `input`: keystrokes (or a paste), from any watcher, written to the terminal
- `resize`: sizes the terminal; only the watcher in control may send it (from anyone else it is refused). The shell's foreground program hears of it as a real terminal's does (SIGWINCH)
- `take-control`: makes the sender the controller; with `rows` and `cols` (both or neither) it sizes the terminal too, so a panel can take control and fit it to itself in one go
- Anything else is refused

**Size control:** one watcher at a time controls the size: at first the starter. `take-control` from any watcher moves it, and every watcher gets a `size` saying who has it now (`control` true for the controller alone). When the controller leaves, the size stays as it is and control goes at once to the most recently active watcher still attached, every watcher getting a `size` with the new `control` flags. With no one in control (a session no client started), the first watcher to attach or to `resize` gets control, at its size for a `resize`. A shell's size is controlled the same way (`shell-size`, `shell-resize`).

**Catch-up for a late watcher:** the harness runs a headless terminal emulator beside each terminal (the `vt100` crate), keeping the screen and up to 500 rows of scrollback for as long as the session lasts. A watcher that attaches gets, as `event` lines to it alone:

- a `size` (it is not in control)
- one `output` whose bytes redraw the terminal on a fresh emulator of that size: a reset (`ESC c`), the scrollback rows (with their colours), scrolled up so they land in the panel's own scrollback, then the screen, the cursor and the input modes (application keypad and cursor, bracketed paste, mouse reporting)
- then live `output`

On the alternate screen (vim, less, top) the redraw is that screen alone (entered with `ESC [?1049h`): the emulator doesn't give the main screen's scrollback while the alternate one is in use. A soft-wrapped line in the scrollback comes back as hard-broken rows. The window title is not kept.

**Paused:** a label any client sets or clears, which the harness clears when the shell works again ([Pausing](#pausing)).

**Ending:** the shell exiting ends the session (`session-ended`, `exited`, with its exit code). Ending the session hangs the terminal up, as closing a terminal window does (SIGHUP to the shell's process group); the shell's process group is killed if it outlasts the stop timeout.


## Viewer sessions

`kind` `viewer`: a read-only view of one file, for the human. The instance is the toolbox's open-file-viewer process (`--toolbox`'s program, run as `fx-microtoolbox --open-file-viewer PATH --microspace ROOT` in the microspace's root: `PATH` relative to that root, `ROOT` absolute, with `FX_LOG_LEVEL` at the harness's log level), which reads the file under the `[toolbox]` rules of the microspace's config chain (all its tiers, as the toolbox loads them; the harness reads none of it) and watches it. The frames are fx-microprotocol's viewer-protocol.md; the harness relays them and keeps no copy of the content.

**Start:** from a front end, with the file in the `payload`; or from an agent, with MICA's `open-file-viewer` event ([Agent sessions](#agent-sessions)). Both take the same route:

```json
{"type":"start","req":"v","kind":"viewer","location":"the suite's design repo","payload":{"path":"docs/images/concepts.svg"}}
{"type":"started","req":"v","session":"s4","kind":"viewer","location":"the suite's design repo/docs/images","pid":4310}
```

- `path`: the file, relative to the start's `location`; required, and any other field is refused. It can't be absolute or climb out of the location (`path "../x.md" is not a file within the location`), and can't be a folder. The file needn't exist: its folder must, and the process says `missing`
- **The location** of a start is any folder in the macrospace, the root (`.`) too; an agent's `open-file-viewer` starts from its microspace's root
- **The microspace** the viewer belongs to is the one holding the file: the outermost folder with a `.microspace/` on the way from the root down to the file (symlinks resolved first). A file outside every microspace is refused (`/path/to/file is outside every microspace`)
- **The session's location** is the file's folder, whatever the start's was; its `summary` names the file and its microspace ([Summaries](#summaries))

**One viewer per file:** a start for a file whose viewer is open starts nothing. The requester joins the open one and gets `attached` with its `req`, even when it watches it already (so a front end can bring it forward). Two spellings of one file (through `.`, `..` or a symlinked folder) are one file.

**Events:** every frame the process writes reaches the watchers as an `event`: `viewer-state`, `viewer-content`, `viewer-resource`, `viewer-resource-failed`, `viewer-link`, and any the harness doesn't know.

**Input:** `payload` is a `viewer-resource-request`, a `viewer-refresh` or a `viewer-link-request` (a wiki link's target, answered with a `viewer-link` under the request's tag); anything else is refused (MICA's lines too: a view runs no agent, [File sessions](#file-sessions)) with an `error`. Nothing a watcher sends writes the file or closes the viewer.

**Tags:** a frame that answers a watcher's frame goes to that watcher alone:

- the harness writes each input to the process with its own `tag`: the watcher's client id, then `/` and the watcher's own `tag` if it sent one (`3`, `3/r7`)
- a frame that comes down with such a tag goes to that watcher only, with the watcher's own `tag` put back (or none, if it sent none)
- a frame with no `tag`, or one that isn't the harness's, goes to every watcher as it is

**No catch-up:** attaching gives `attached` and nothing more. A late watcher sends `viewer-refresh`, and the process answers it alone with the state and the content.

**Closing:** only `stop` closes a viewer, and only a front end sends one: an agent has no way to.

- the last watcher leaving (a detach, a dropped client) leaves it open, with no watcher
- it outlives the agent session and the conversation that opened it
- the process exiting by itself ends it (`session-ended`, `exited`), and the harness stopping ends it with every other session

**Reopening:** the harness remembers the open viewers and editors in `.macrospace/harness.local.json`, beside `config.local.toml`, as `{"viewers":[...],"editors":[...]}`: each file's path relative to the macrospace root (`editors` left out when none is open).

- it is rewritten when a viewer or an editor starts, is stopped, or ends by itself; the harness stopping leaves it as it is
- the next harness for the macrospace opens each one again as it starts, before any client connects, with no watcher; a client finds them in `sessions`
- one that can't be opened again (its microspace has gone) is forgotten, with a note on stderr
- a macrospace with no `.macrospace/` folder remembers nothing, and neither does an anonymous harness


## Editor sessions

`kind` `editor`: a text editor on one file, for the human; no model reads or types into it. The instance is the toolbox's open-file-editor process (`fx-microtoolbox --open-file-editor PATH --microspace ROOT`, run as a viewer's is), which holds the text under the microspace's `[toolbox]` rules, applies the writer's edits, saves them a second after the last (autosave), and watches the file for changes from elsewhere. The frames are fx-microprotocol's editor-protocol.md; the harness relays them and keeps no copy of the text.

**As a viewer:** an editor starts, is found, belongs and is remembered as a viewer is ([Viewer sessions](#viewer-sessions)), with `"kind":"editor"` and the same `payload`; from an agent, by MICA's `open-file-editor` event ([Agent sessions](#agent-sessions)).

- **One editor per file:** a start for a file with an editor open joins it (`attached`, with its `req`); a viewer of the same file is a session of its own
- **Tags:** as a viewer's: an answer goes to the watcher whose frame it answers, its own `tag` put back; a frame with no `tag` is for every watcher
- **No catch-up of the text:** a late watcher sends `editor-refresh`, and the process answers it alone
- **Closing:** only a front end's `stop`; the last watcher leaving, the agent session that opened it ending, and anything MICA writes leave it open
- **A move:** when its file moves, the same process follows it (`editor-retarget`), its text, edits and undo kept; it is never restarted ([The view on a move](#following-and-relinking-files))

**The writer:** one watcher at a time; its edits, saves and merges go up, and every other watcher reads.

- each watcher is sent its role, `{"type":"editor-role","role":"writer"}` or `"reader"`, as an `event`: after `started` (the starter writes), after `attached` (a later watcher reads; with nobody writing, it writes), and whenever its role changes
- an editor opened by an agent, or reopened by a new harness, has no writer until the first watcher attaches
- **Input:** `payload` is an `editor-edit`, `editor-save`, `editor-resolve`, `editor-refresh` or `editor-take-over`; anything else is refused with an `error` (MICA's lines too: a view runs no agent, [File sessions](#file-sessions)). An `origin` a watcher's `editor-edit` or `editor-selection` claims is dropped: only the harness sets one. `editor-retarget` is the harness's own, refused from a watcher and from MICA. A reader's `editor-edit`, `editor-save` and `editor-resolve` are dropped, with no reply; `editor-refresh` goes up from any watcher

**Taking over** (`{"type":"editor-take-over"}`, from a reader; the harness's own, never passed to the process):

- the harness sends the process an `editor-save` of its own (with `"if_present":true`), and passes nothing more from the old writer
- the save's answer (`editor-saved`, or an `editor-state`: `save-failed`, `merging` when a merge waits and nothing is saved, or `missing` when the file is gone from disk and nothing is written) goes to every watcher; then the old writer gets `reader` and the new one `writer`
- a second reader taking over meanwhile wins it, with no second save; the writer sending it calls the hand-over off (and gets `writer` again); one taking over that leaves meanwhile takes nothing
- **The writer leaving** (a detach, a dropped client) hands over the same way, to the watcher left with the lowest client id; with nobody left, its edits are saved and the next watcher to attach writes

**Saves:** the harness writes each `editor-save` to the process with a tag of its own (`save-1`, `save-2`, ...). Its answer goes to every watcher, without that tag; the writer that asked gets its own `tag` back on it. Every watcher needs to know the file holds the text (the row's waiting mark).

**Saves that must not recreate a file:** the harness's own saves (a hand-over, the writer leaving, a stop) carry `"if_present":true` (fx-microprotocol 4.5.0): the process writes only if the file is still on disk, and answers `editor-state` `missing` when it is gone, which is the normal outcome (a file moved to the Bin), not a failure: the hand-over, the leave or the stop goes on as after any save. A watcher's own `editor-save` passes up as it sent it, so Save Again (no `if_present`) still writes a removed file back.

**Saved before a stop:** a session ending (a `stop`, the harness stopping) writes `{"type":"editor-save","if_present":true}` to the process before closing its input; the process saves what waits (if the file is still there) and exits.

**Telling agents:** whenever the set of files open in editors changes, each MICA of that microspace is sent the `editors` line ([Agent sessions](#agent-sessions)).

```json
{"type":"start","req":"e","kind":"editor","location":"the suite's design repo","payload":{"path":"docs/editor-sessions-design.md"}}
{"type":"started","req":"e","session":"s5","kind":"editor","location":"the suite's design repo/docs","pid":4312}
{"type":"event","session":"s5","payload":{"type":"editor-role","role":"writer"}}
{"type":"event","session":"s5","payload":{"type":"editor-state","state":"ok","rev":1,"saved_rev":1}}
```


## File sessions

A viewer or an editor is a view of one file, with no MICA of its own. An agent on a file (its package beside the file, `<file>.agent`) is an agent session like any other. The design is the suite's design `2026-12-02-one-kind-of-agent-design.md`; the protocol between MICA and the harness is fx-microprotocol's file-sessions.md.

- **A new agent on a file:** an `agent` start with `file` and `view` in its `payload` ([Agent sessions](#agent-sessions)); MICA runs as `fx-microharness --file PATH --view editor|viewer -`
- **A view runs no agent:** MICA's input to a view (a `line`, a gate reply, an interrupt) is refused, and a view has no on-idle queue
- **`restart-agent` and `stop-agent`** on a view are refused (`a file's view runs no agent: send it to its agent's session`); on the agent's session they work as on any ([Restarting and stopping an agent session's agent](#restarting-and-stopping-an-agent-sessions-agent))
- **Mail, a resume and a reminder** for a file's conversation start a plain agent session on it (`{"conversation": ID}`), and open no view ([Mail for a file's agent](#mail-for-a-files-agent))
- **Archiving** an inactive agent on a file is allowed while its file is open in a view

**MICA and the view:** an attached agent's frames go to the editor open on its file.

- MICA's `view-input` goes to the editor as one more watcher's frame, the conversation's: `editor-edit` and `editor-selection` go up with `"origin":"conversation"`, writer or not, and with the harness's tag for it (`0`); an `editor-save`, `editor-resolve` or `editor-take-over` from it is refused (the human's writer saves)
- **No editor open,** a viewer (it takes no frames), or a frame the editor refuses: the frame goes nowhere, and MICA gets `{"type":"view-event","payload":{"type":"diagnostic","text":"...","tag":"f1"}}` under its frame's own `tag` (none if it gave none), so its tool fails rather than waits
- every frame the editor sends to all its watchers, and every answer to the conversation's own frames (tagged `0`, its own `tag` put back), goes to each agent attached to the file as `{"type":"view-event","payload":...}`
- **An editor open:** the harness asks the editor for an `editor-refresh`, its answer the agent's, when the editor opens on the agent's file, when the agent's file is first known, and at the agent's new `hello` after a `/restart`; frames from the editor meanwhile are dropped, as they were for the old process
- MICA's `file-moved` (its own `file-rename`): the index's entry moves, and the view follows the file ([The view on a move](#following-and-relinking-files))


### Restarting and stopping an agent session's agent

`restart-agent` and `stop-agent` work on any agent session, on a folder or a file, whose agent is the session, so a restart replaces the session as `/restart` does, whatever MICA is doing. `hello`'s `features` names them `restart-folder-agent` and `stop-folder-agent` (the plain names were a file agent's, before the one-kind-of-agent design); a view refuses them.

```json
{"type":"restart-agent","req":"r28","session":"s5"}
{"type":"agent-restarting","req":"r28","session":"s5","was":"awake"}
```


- **`restart-agent`:** the reply is `agent-restarting` with `was` `awake`, at once. MICA's input is closed and an open gate (the `prompt` gate too) is answered for every watcher with `gate-resolved`. When the old MICA has exited, its process group gone, the new session starts on the same conversation, so the two never hold it at once: the watchers see `session-started` (the new session), `session-ending` (with `replaced_by`), `session-ended` (with the exit `code` and `replaced_by`), and then `attached` for the new session, as after a `restart`
- **`stop-agent`:** the reply is `agent-stopping` with `was` `awake`, at once, and a stop after its turn is lifted. MICA's input is closed and an open gate answered, as for a restart. The session stays in `list`, its summary's `status` `exiting`, until the old MICA has exited; then the watchers see `session-ending` and `session-ended` together, reason `stopped`, with the exit `code`
- **Meanwhile** `agent_ending` is `restarting` or `stopped` in the session's summary (`status` `restarting` or `exiting`), and `input`, `queue` and `pause` are refused (`the agent is restarting: its session is replaced in a moment`, or `the agent is stopping: its session ends in a moment`); the latest of `restart-agent` and `stop-agent` wins, and a plain `stop` ends the session at once and wins. A MICA that outlasts the stop timeout is killed, as for a `stop`


### Following and relinking files

**The index** (`files.toml` in the agent store, fx-microprotocol's `FilesIndex`): each file's path, relative to the microspace root, and its conversation's stamp. The harness reads it when a view opens, writes it when MICA names its conversation (`conversation-changed`) or deletes it, on a move, an orphan and a relink, and makes it again from the conversations' `about`s when it is missing, won't read, or names a conversation that has gone. The file is replaced whole on each write.

**Following the files:** every two seconds the harness looks at each indexed file of the microspaces it lists (and of the open views'), and once when it starts:

- **A move:** a file missing from its path for five seconds (at once, when the harness starts) goes down the ladder ([Re-pairing](#re-pairing-a-moved-file-or-folder)): its identity (`about.file_id`: device and inode, with the volume), then its content (`about.hash`), never inside a dot-folder or an excluded one. One match: the index's entry and the `about` follow it, a line is added to the conversation's transcript, and a view open on it follows it, in the same session
- **A vanished file:** found nowhere, its conversation is orphaned: off the index, `"orphaned":true` in its `about`, and a session open on its old path has no conversation; several matches orphan it too, with their paths as `candidates`
- **Back again** within the five seconds (a `git stash` and a `git stash pop`, an editor's save by replacement): still linked, its identity read again
- A file whose agent runs here, in an agent session, is left to its MICA, which follows its own file
- **An attached agent (a package beside its file):** followed by its package, whatever the index says
  - its file there: the record in its `meta.json` (`file_id`, `file_hash`) is kept current, unless a session holds it
  - its file moved: the package moves beside it, renamed `<file>.agent`, with a line in its transcript; a view open on the file follows it
  - its agent running here, in an agent session: the move waits for the turn's end; the agent stops, the package moves, and the agent resumes with the package's folder as its `cwd`
  - held by another harness: it waits until the package is free
  - found nowhere: nothing is written, and it lists as `lost`; its identity is looked for every two seconds, its content once a minute

**The view on a move:** the session stays, and its `summary`'s `path` (and its location) follows.

- **An editor** is told, `{"type":"editor-retarget","path":"docs/b.md"}`: the same process keeps its text, revision, selection and undo, saves any edits waiting to the new path, and answers `{"type":"editor-retargeted","from":"docs/a.md","path":"docs/b.md","rev":4}`, which goes to every watcher and to MICA (`view-event`). No typing is lost
- **A viewer** is restarted: a new view process on the new path, and the old one closed; the watchers get the new view's opening frames as from a new one

**Relinking** an orphan, or a folder's conversation (turning it into a file's), from any client:

```json
{"type":"relink","req":"r24","conversation":"2026-11-13-100000+1100","location":"ms","path":"docs/notes.md"}
{"type":"relinked","req":"r24","conversation":"2026-11-13-100000+1100","location":"ms","path":"docs/notes.md"}
```

- `conversation`: its id or stamp; it must be an orphaned file conversation, or a folder conversation (no `about`), of the microspace at `location`
- `path`: an existing file, relative to the microspace's root; for a folder conversation it may be a directory instead, which becomes its working directory (below)
- a file with a conversation of its own already is refused, unless `"replace":true`, which orphans that one (never one whose agent is running); `replace` never applies to a folder conversation
- the `about` (kind `file`, `path`, `file_id`) and the index are written, and the conversation's other fields (its `cwd`, name and provider pin) are kept
- **a lost file agent (a package)** is reattached: its package moves beside the file, renamed `<file>.agent`, its `agent.json`'s `about` the file's name and its meta's `file_id` the file's; its stamp, name and conversation are kept. Refused while a session runs it (`held-elsewhere`), when the file has an agent already, whatever `replace` says (`file-has-conversation`), and beside a file in a folder no package may live in (`not-a-file`, its message saying why)
- **a folder conversation nobody runs** is linked at once, and no session opens
- **a folder conversation a session of this harness runs** is stopped first, as `stop` does (`session-ending`, `session-ended` with reason `stopped`; MICA is killed past the stop timeout). Once its instances have exited, the link is written, the requester gets `relinked`, and the agent restarts in place, as an attach does: a new agent session on the same conversation and working directory, with the stopped session's watchers (`started`, `session-started`). No view opens; the agent finds its file in its `about`. The index and the file are checked again then: if either changed while the session wound down, the requester gets the refusal (its `message` ending "; the folder session was stopped, so reopen it from its row") and the session stays stopped
- **a refusal** is an `error` with `message` and a `reason`, and changes nothing (a live session keeps running); the reasons:

| `reason`                      | when                                                                                      |
| ----------------------------- | ----------------------------------------------------------------------------------------- |
| `not-found`                   | no such conversation in the microspace                                                    |
| `already-a-file-conversation` | the conversation is linked to a file, and not an orphan                                   |
| `replace-not-for-folder`      | `replace` with a folder conversation                                                      |
| `outside-microspace`          | `path` is absolute, climbs above the root, or resolves (a symlink) outside the microspace |
| `not-a-file`                  | `path` is not an existing file (a directory, or nothing)                                  |
| `file-has-conversation`       | the file has a conversation already (without `replace`), or that one's agent is running   |
| `held-elsewhere`              | a session this harness does not run holds the conversation                                |

**Relinking a folder conversation to a directory** (what a front end sends for "Use" on a proposal): `path` is a directory of the microspace, and the conversation's `cwd` becomes it, any `cwd_proposal` is dropped and `cwd_id` is recorded again; the reply is `relinked` with the directory's path. It is refused with `held-elsewhere` while a session runs the conversation (here or elsewhere): close it first, since its transcript and `cwd` are its own. A file conversation is never relinked to a directory.

**Mail** goes to a file's conversation when it is addressed to it, or when it is the microspace's recipient ([Mail for a file's agent](#mail-for-a-files-agent)).


### Re-pairing a moved file or folder

Since 1.110.0. The design is fx-agents-macroscope's `agent-target-repairing-design.md`; the types are fx-microprotocol's (`FileId`, `FileHash`, `CwdId`, `CwdProposal`, `RepairReason`).

**What the harness writes** (the writer, while no MICA holds the conversation's `mica.lock` and no session of this harness runs it; a MICA that holds it writes its own):

- **`about.hash`** (`sha256`, `size`, `at`): from `editor-saved`'s `sha256` on each save of a file no agent runs on (the size is the file's, read then; a hash that is not 64 lowercase hex digits is not kept; the same content with another time on it, a save that changed nothing or a touch, is not written again), and read from the file when the harness writes `about` (a link, a re-pair)
- **`about.file_id.volume`**: the volume's identity, so a file's identity still names it after the volume is mounted again; on macOS from `getattrlist`, and a file is looked up by its identity with `fsgetpath`
- **`cwd_id`** (`dir_id` with its volume, and `children`: the names in the folder, at most the first of them in order) in a folder conversation's `meta.json`, only when its `cwd` is below the root; **`cwd_proposal`** (`path`, `at`) beside it when the folder is gone and only a guess fits
- **when:** at start, for every conversation of every microspace nobody runs (a link made current; a folder recorded), and again on each save and each pairing; never on a timer

**The ladder for a file** (`repair::ladder`), each rung only if the one before found nothing:

- **here:** the old path is a file: nothing to repair
- **identity:** the file with the recorded `file_id`: `fsgetpath` by the inode on macOS (any depth, no walk), a walk and a size-or-name check elsewhere
- **content:** a bounded search for the recorded `hash`: the microspace is walked (no dot-folder, no excluded name, no nested microspace, nothing git ignores, none of fewer than 64 bytes or over 16 MB) listing the files of the recorded size, and at most 200 of them are read within 2 seconds; the walk stops at 200,000 entries. A search that stopped at its limits before it looked everywhere says so (`search-limit`)
- **choosing:** one match is the match; of several, the only one with the old name; otherwise none is chosen and the nearest, at most five, are written as `about.candidates`, the conversation staying an orphan
- a file another conversation has is never a match

**The ladder for a folder** (`repair::folder_ladder`), for a folder conversation whose `cwd` is gone:

- **identity:** the folder with the recorded `dir_id` (`fsgetpath` on macOS) pairs at once: `cwd` and `cwd_id` are written
- **names:** a folder whose names overlap the recorded `children` (at least 80%, at least three in common, 20 points ahead of the next, 10 more for the same name; at least three names recorded) is only a proposal: `cwd_proposal` is written and nothing else changes; a front end offers it, and "Use" is a `relink` with the directory
- otherwise nothing

**When it runs:** at start (a file missing is searched for at once; a folder conversation whose `cwd` is gone goes down its ladder), when a file goes missing on the follow's timer (after the five seconds), and on a `repair` request. An orphan is not searched again at start: `repair` is what looks again. Every pairing adds one line to the conversation's transcript, in the harness's voice (a `notice`: `The file moved: OLD to NEW` or `The folder moved: OLD to NEW`), when the conversation has a transcript and no session holds it.

**`repair`:** from any client, for an orphaned file conversation or a folder conversation:

```json
{"type":"repair","req":"r30","conversation":"2026-11-13-100000+1100","location":"ms"}
{"type":"relinked","req":"r30","conversation":"2026-11-13-100000+1100","location":"ms","path":"docs/notes-2.md"}
```

- the ladder runs again; a pairing is answered `relinked` with the new path (a file's, or the folder's), and everything is written as for a `relink`
- a refusal is an `error` with `message` and a `reason`, and changes nothing but the `candidates` or the `cwd_proposal` it found:

| `reason`          | when                                                                                                  |
| ----------------- | ----------------------------------------------------------------------------------------------------- |
| `not-found`       | no such conversation in the microspace                                                                |
| `not-an-orphan`   | the file is linked, or the folder is there (or is the root): nothing to repair                        |
| `held-elsewhere`  | a session, here or elsewhere, holds the conversation: close it first                                  |
| `no-match`        | nothing fits; also a folder conversation with no `cwd_id`, and a file that has a conversation already |
| `proposed`        | a folder fits by its names only: `cwd_proposal` is written, and `relink` with it accepts it           |
| `several-matches` | several files fit: `about.candidates` has up to five, and the conversation stays an orphan            |
| `search-limit`    | the search stopped at its limits (files read, time, entries) before it looked everywhere              |

**Mail** for an orphan goes to the microspace's recipient ([Mail for a file's agent](#mail-for-a-files-agent)).


## Phone notifications

The harness tells the phones of a session asking for something, through Apple's Push Notification service (APNs), so a phone hears of it with FXIsoscope closed and no connection of its own to the Mac. The design is the suite's design repo's phone-notifications-design.md.

**Registering:** a phone sends its APNs device token, as hex, and which APNs it is for (`sandbox` for a development build, `production` otherwise):

```json
{"type":"push-register","req":"p","token":"a1b2c3...","environment":"sandbox"}
{"type":"push-registered","req":"p"}
{"type":"push-unregister","req":"u","token":"a1b2c3..."}
{"type":"push-unregistered","req":"u"}
```

- a token is hex digits (kept lower-cased); anything else is refused. Registering one again replaces its `environment`; unregistering one not known is no error
- any client may register, remote or local
- `features` (optional): the optional pushes the phone's app takes; `ended-alert`, the quiet end alert (below). A phone that names none gets the background push. Registering again replaces them
- the tokens are credentials, kept in `.macrospace/secrets/credentials.json` (the folder `0700`, the file `0600`), apart from the state in `harness.local.json`, which agents may read (`{"devices":[{"token":...,"environment":...,"features":[...]}]}`, `features` absent when none), so they last across restarts; an anonymous harness keeps them only while it runs. A `harness.local.json` that still holds `devices` is an error, and a `--check-data` finding; the harness's log lines name no part of a token
- a token APNs calls gone (status `410`, or the reason `BadDeviceToken` or `Unregistered`) is forgotten

**Focus:** every client says which session it has on screen, when that changes:

```json
{"type":"focus","req":"f","session":"s3"}
{"type":"focused","req":"f","session":"s3"}
{"type":"focus","req":"f"}
{"type":"focused","req":"f"}
```

- with no `session`, the client has none on screen (the app in the background, the window not focused); a session that isn't running is refused (`no session s9`)
- a client loses its focus when it disconnects, at once: when it leaves, and when its transport drops (the grace period keeps its sessions, not its focus)
- a session in some client's focus has `"on-screen":true` in its summary, so the Mac can hold back its own banner for a session the phone shows

**An ask** is a session wanting the human:

| Ask                        | When it begins                            | Its alert                                       |
| -------------------------- | ----------------------------------------- | ----------------------------------------------- |
| an agent asks for approval | its summary's `state` becomes `approval`  | "*name* needs your approval: *tool* `headline`" |
| an agent asks a question   | its summary's `state` becomes `waiting`   | "*name* has a question"                         |
| Macromail holds a message  | the mover's `held` goes from none to some | "Macromail is holding a message"                |

- *name* is the agent's conversation's title (the summary's `title`), else its microspace folder's name
- *tool* and `headline` are the approval's subject (MICA's `approve` `command`, `run-shell-unsandboxed: brew upgrade`) split at its first `: `, the headline on one line and cut to 80 characters (an ellipsis ends what was cut); a subject with no `: ` follows the colon whole, and an approval the harness holds no gate for (told only by MICA's title) has neither
- **Begins:** every registered phone gets an alert, unless a phone has that session on screen then (a Mac window's focus never silences a phone push); an ask that began on screen gets none when the focus moves away
- **Still open after 2 minutes:** every registered phone gets the ask's alert once more, on screen or not, whether its first alert went or not, so a focus a client left stale (nobody at the Mac) can't hide it for long. The same alert, collapse id, category and `fx` field, so Approve and Deny still answer it; those phones then count as alerted for the quiet end alert. Once per ask; none for an ask answered, dismissed or replaced first (a replacing ask starts its own 2 minutes), none for the cold-resume gate, and none with pushes off; a harness restarted mid-ask starts the 2 minutes again
- **Replaced:** an agent's next approval or question is a new ask, with an id of its own, even with no other state between; its alert replaces the last by the collapse id, with no background push between
- **Ends** (answered anywhere, or the session ended, but not as the harness stops): every phone gets a background push with the new badge, so it can take that session's notification away. iOS may delay or drop a background push, so a phone also tidies its notifications as it opens
- **The quiet end alert:** a phone that registered `ended-alert` and was alerted for that ask gets instead a quiet alert on the same collapse id, which replaces the ask's alert where it lies: "Answered on the iPhone" (the answer came from a client that registered a phone's token, `decide` included), "Answered on the Mac" (from any other client, a Mac reached over the network included), "Ended" (no answer: the session ended, or the ask went by itself). It goes whether the phone's app is connected or not: a connected app may be in the background, and the app never shows this alert while it is in front
- **The badge** counts the asks not dismissed
- **Logged** (item 134836): the harness's log has a line at info for each ask's beginning, for its end, and for each change of a client's focus, so a missed ask can be traced from that log alone:
  - `ask: <session> <approval|question|held> <ask> began (<tool>): on screen: <yes|no>, with a note why, phones alerted: <N>`, the tool's name for an approval only, never its command
  - `ask: <session> <kind> <ask> <answered on the Mac|answered on the iPhone|dismissed|ended>, after <N.N>s`; a replaced ask's end line comes before the newer ask's beginning
  - `focus: client <N>: <session|none> -> <session|none>`; the same session again writes nothing, and a client that drops or leaves writes its move to `none`

**The push:**

- an alert: `aps.alert.body` the text, `sound` `default`, `badge` the number of sessions asking now, `thread-id` the macrospace's root (`anonymous` for an anonymous harness), and for an approval with an ask id `category` `approval` (the phone's Approve and Deny), or `approval-timed` (Approve, Approve for 5 Minutes, Deny) when `timed-approval-category` is on and the approval can open the five-minute pass (no `read_pass_host`, its `command` doesn't start `chrome-` or `set-pacing:`, and isn't a toolbox line's `{tool} --- ...`); every other alert (a question, Macromail's held mail, an approval with no ask id) has `category` `question` ([the categories](#answering-from-the-notification)); `apns-push-type` `alert`, `apns-priority` 10, `apns-collapse-id` the session's id, so a newer ask replaces an older one
- an ask's end: `aps` `{"content-available":1,"badge":N}`; `apns-push-type` `background`, `apns-priority` 5
- the quiet end alert: `aps` `{"alert":{"body":"Answered on the Mac"},"interruption-level":"passive","badge":N,"thread-id":...}`, with no sound; `apns-push-type` `alert`, `apns-priority` 10, `apns-collapse-id` the session's id
- all carry the app's own field `fx`: `harness` (its `root`, or `"anonymous":true`; and `host`, `hello.host.id`, when known), `session`, `kind`, `location`, `conversation` (the agent's stamp) when known, and `ask`, an agent's approval's or question's id (a string, opaque), or `held` for Macromail's held mail; an end adds `"ended":true`

```json
{"aps":{"alert":{"body":"tabs needs your approval: run-shell-unsandboxed `brew upgrade`"},"sound":"default","badge":1,"thread-id":"/home/user/dev/fx-agents","category":"approval"},"fx":{"harness":{"root":"/home/user/dev/fx-agents","host":"3f9c1e0a5b7d2468"},"session":"s3","kind":"agent","location":"fx-microharness","conversation":"2026-11-05-100000+1100","ask":"1794481363814"}}
```

**The key:** `$(user-config)/secrets/apns/apns.toml` (`--apns-config`, or `[macroharness] apns-config`), beside the `.p8`; neither may be under a microspace's or a macrospace's `secrets/` ([The config](#the-config)):

```toml
key-id   = "ABC123DEFG"
team-id  = "TEAM123456"
key-file = "AuthKey_ABC123DEFG.p8"   # relative to this file's folder
topic    = "au.fjcp.fx-isoscope"
```

- with no such file, pushes are off, and the harness says so once on stderr as it starts; tokens are still kept
- a file or key that won't read turns pushes off too, saying why
- the harness sends straight to `api.push.apple.com` (or `api.sandbox.push.apple.com` for a `sandbox` token), over HTTP/2, with a provider token signed by the key (ES256), made again once it is 50 minutes old (or APNs calls it expired) and reused meanwhile; one connection per host, kept open
- a push that fails is noted in the harness's log, with the token cut short; it is not tried again


### Alerts from the audit log

mitp 6.9.0's alerts and an agent's crash reach the phones as a push, by the harness whose macrospace the entry is in (its `microspace` under the root; an anonymous harness pushes none), so two windows never push one twice. Each push is written as a `notification` `alerted` entry.

- **Whose, by design:** an anonymous harness has no macrospace and pushes none, and an entry from a microspace outside every running harness's root (a scratch folder) is pushed by none; both stay in the log, for the Audit trail
- **One harness per root:** the push is once only while one harness serves a root. A headless harness holds the root (a window started then exits 3), but a window holds nothing, so a `--listen` started beside a running window, or a second window on the same root, would push each entry twice; so would a harness whose root lies inside another running harness's

- **What:** an alert (mitp's `is_alert`: an `audit` `break`, an `access` `refused`, a `sandbox` `denied` by the fence or with `detail` `read-cap`) as it is appended to the log, by any program; an `agent` `ended` `crashed`
- **Web reads** (mitp 7.6.0): a `sandbox` `reported` with `notify` true (a read off the allow list in `notify` mode) is pushed too, `what` `web-read`
  - the text: "Web read: news.example (arch/x)"; gathered, "Web reads: a.org, b.org (arch/x)", each host once
  - gathered per agent: an agent's first read is pushed at once, and its reads in the minute after are pushed together as it ends
  - a `reported` without `notify` is not pushed; the cap's first denial (`read-cap`) is an alert: "arch/x hit the hour's cap on web reads: docs.rs refused"
- **The text:** "Refused remote access from 192.0.2.7 (3 times)", "ms/tabs reached for the audit log: the sandbox refused it", or for the gathered ones "ms/tabs reached for the audit log, 12 times", "The audit log doesn't verify: a break in the chain"; "ms/tabs crashed", or for the gathered crashes "ms/tabs, arch/comms and maha/engineer crashed"; capped at 120 characters
- **How often:** a refused access is pushed at most once in 10 minutes (each minute's entry is still written); a crash is pushed at once, and the crashes in the minute after it are held and pushed together as it ends; a fence denial likewise, so an agent looping on the audit log is one push a minute; a break at once (each is written once)
- **Nothing missed:** an alert appended just before the log changed under the harness (a trim or a rotation by another writer) is still pushed; past 1000 alerts and crashes at once, the rest are not pushed (they stay in the log), and the harness's log says so
- **The push:** an alert, `category` `question`, `apns-collapse-id` `audit-` and the entry's `seq`; `fx` is `harness` and `audit`: `{"seq":N,"what":"alert"|"crash"|"script"|"web-read"}` (a gathered push names the first of them). A phone that shows it reports it with `audit-notified` `what` `alert` and that `seq`


### Usage limits

**One alert per limit, not per agent:** the folder agents MICA says are stopped by the same limit (its `limit` event: the same source or provider, kind, window and reset) share one notification:

- **The text:** `Usage limit · arch/comms and 3 more stopped · Claude 5-hour window, until 18:20` (each agent by its address, else its title; `out of credit` for credit, `spending cap` for a cap; the time in the Mac's local time, with the date when it is over a day off)
- **Updated in place:** an agent joining or leaving changes the text under the same `apns-collapse-id` (`limit-` and the limit's FNV-1a 64-bit hash, stable across harness builds), as a passive push: `interruption-level` `passive`, no sound
- **Cleared quietly on the lift:** when the last of its agents is lifted (or ends), the end goes as for an ended ask (a quiet alert `Usage limit lifted` to a phone that offers `ended-alert`, a background push to any other), with `fx.ended` `true`
- **`fx`:** the harness's part, `limit` (a `LimitSummary`), `try_now` and `agents` (each `{session, microspace, stamp}`); category `limited` when Try now applies; else `limited-emergency` (with `fx.emergency` `true`) when the limit is not the emergency provider's own and one of its agents' microspaces names an emergency provider; none otherwise
- **No badge, no audit entry:** a limit is not an ask: it counts towards no badge and is not a `notification` entry of the audit trail

**Cold-resume gates gathered:** MICA's approval `resume on a cold cache` (picked by its `choices`, as a set: mitp's `cold_resume_choices`) alerts in category `cold-resume`, under the one collapse id `cold-resume`:

- **One agent's gate:** an ordinary approval alert (`tabs needs your approval: resume on a cold cache`), with that session's `fx` and its `ask`
- **More than one:** one notification, `4 agents waiting to resume on a cold cache`, updated in place as gates open and close
- **`fx.gates`:** every waiting gate, each `{session, ask}`; the phone answers each with `decide` and its `choice`; the last one closing ends the notification as an ended ask's
- **`fx.choices` and `fx.default`:** the gate's choices (`{id, label}`) and default, as in the summary's `pending`; for the gathered notification, the first gate's (every cold-resume gate offers the same)


### Red Alert

- **`red-alert`** (`alert`): to every client on connect and on each change; `alert` is `{topic, started}` (`started` an RFC 3339 time with its offset), or `null` when no alert is on
- **The source:** the record `<home>/.local/state/fx-agents/red-alert.toml` (`topic`, `started`, `by`, `builds`), with `<home>` from the password database; the harness writes it for a declare and an end (under mitp's lock), and reads it at most once a second, so a change by another writer shows too
- **More fields:** `alert` also has `by` (who declared it), `builds` (the build limit, when set) and `held` (the agents held for the topic), each left out when empty
- **`red-alert` (request):** `{req?, action, topic?}`; `action` is `declare` (with `topic`; on an alert already on, a retitle), `off`, `status` or `let-all-go`; from any client; answered by `red-alert-answer`
- **`red-alert-answer`:** `{req?, ok, detail}`; `detail` is the notice to show; `req` is absent for the answer to a typed line
- **A typed line:** The human's `/red-alert` line reaches the hub with no `origin`, on `input` and on `queue`; the hub takes it, and no agent sees it
- **Turning it on:** every agent session gets a stop mark with cause `red-alert` and is taken down; its queued lines stay; descendants of an agent still alive past the stop timeout are killed
- **Starts:** an existing agent gets the mark and no start; a new agent is refused with `red-alert`; the human's `start` with `lift_stop` goes through
- **Let all go:** lifts only the `red-alert` marks
- **Off:** deletes the record; the marks stay, so the agents stay stopped until carried on
- **Feature:** `red-alert` in the client `hello` features and on the MICA `harness` line
- **While it is on,** the gap between two `urgent-mail` lines to one agent is zero
- **Off:** the file missing, unreadable, garbled, or with an empty `topic`


### Pacing

**The pacer's alerts** ([Pacing to the quota](#pacing-to-the-quota)) go to every phone under the one collapse id `pacing`, with no category and no `fx` of a session:

- **Stopped:** `Pace: stopped, no agent starts a turn`, with `; until 18:20` when a window at 0 slots has a reset
- **An override's end:** `Pace: the maximum override has ended; back to economy`


### Claude accounts

**An account's reset** ([The emergency provider](#the-emergency-provider)): when a non-active Claude account's limited window passes its `resets_at`, one alert, `Claude account work: its 5-hour limit has reset` (the name as shown, `claude_accounts::shown`, mitp 7.14.0: `default` is `anthropic1` since mitp 8.10.0), under the collapse id `account-reset`, no category, `fx.account` (the stored name) and `fx.window`; once per account, window and reset, remembered in `account-resets.json`.

**Quota again:** when the active account's Claude figures go from `rejected` to not while agents are on the emergency provider, one alert, `Claude has quota again · 3 agents are on the emergency provider`, category and collapse id `emergency-over`, `fx.switched` the count.


### Dismissing

A notification dismissed on one device (swiped away) goes from the others: the device sends `dismiss` with the ask's id (the push's `fx.ask`; Macromail's is `held`):

```json
{"type":"dismiss","req":"r31","session":"s1","ask":"1794481363814"}
{"type":"dismissed","req":"r31","session":"s1","ask":"1794481363814"}
```

- **The ask is marked dismissed:** the session's summary has `"dismissed":"<ask id>"`, so every client hears it in `session-updated` (the Mac withdraws its banner when `dismissed` equals the open ask); it goes when the ask ends or another replaces it
- **The other phones** get the quiet end alert, "Dismissed" (`fx.ended` `true`), as above: those that registered `ended-alert` and were alerted; the rest, and the dismissing client's own phone, get the background push
- **The badge** stops counting it; the ask still waits, and its answer ends it as ever (a background push to every phone then)
- **Refused** (`error`) for a session not running, or an ask that isn't the session's open one (`<ask> isn't the session's open ask`): a stale dismissal does nothing. A second dismissal of the same ask is answered `dismissed` and pushes nothing
- `hello`'s `features` names it `dismiss`


### Answering from the notification

An approval's alert carries all the phone needs to answer it, with no list or replay fetched first: `fx.harness` and `fx.session` say where, `fx.ask` which approval, and `fx.choices` and `fx.default` (when the approval offers choices) what to answer with. The phone's action connects to that harness and sends `decide`:

```json
{"type":"decide","req":"d","session":"s3","ask":"1794481363814","decision":"approve"}
{"type":"decided","req":"d","session":"s3","ask":"1794481363814","decision":"approve"}
```

- **The categories,** which the app registers in advance (iOS takes a notification's actions from its `aps.category`, so a category the app doesn't know shows no actions at all). Every alert carries one of these, so the app should register each with the custom dismiss action: iOS tells the app of a dismissal only for a category registered that way, and the app answers with `dismiss` ([Dismissing](#dismissing)):

| Category         | Sent for                                                                                                                                                                                                            | Actions and the `decision` each sends                                                                      |
| ---------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------- |
| `approval`       | every approval with an ask id, while `timed-approval-category` is off; with it on, one that offers a read pass, is a `chrome-*` or `set-pacing:` command, or is a toolbox line's                                    | Approve (`approve`), Deny (`deny`)                                                                         |
| `approval-timed` | with `timed-approval-category` on, an approval with no `read_pass_host` whose `command` doesn't start `chrome-` or `set-pacing:` and isn't a toolbox line's                                                         | Approve (`approve`), Approve for 5 Minutes (`five-minutes`), Deny (`deny`)                                 |
| `question`       | every other alert: a question, Macromail's held mail (`fx.ask` `held`), and an approval with no ask id (MICA's title says it asks, with no gate the harness holds)                                                  | none (a harness before 1.132.0 sent these with no category)                                                |
| `limited`        | a usage limit's alert, when Try now applies: its `topup` is true, or its kind is `credit` ([Usage limits](#usage-limits)); without, no category                                                                     | Try now: a `resume-go` naming each of `fx.agents`                                                          |
| `cold-resume`    | the cold-resume gate (its choice ids are mitp's `cold_resume_choices`, as a set), one agent's or the gathered one ([Usage limits](#usage-limits))                                                                   | Compact first, Send, Not now: `decide` with `choice` `compact`, `send` or `cancel`, for each of `fx.gates` |
| `yes-no-cancel`  | an `ask-yes-no` question (175824): an approval whose choice ids, as a set, are `yes`, `no` and `cancel` (the same test as cold-resume's); the alert reads `NAME asks: QUESTION`, the question cut to 240 characters | Yes, No, Cancel: `decide` with `choice` `yes`, `no` or `cancel`                                            |

- **The setting matters only for the phone:** `decide` takes `five-minutes` either way; the setting is off by default so that an app that hasn't registered `approval-timed` never gets an alert with no actions; turn it on once every phone runs an app that registers it
- `decision` is `approve` (MICA gets `{"type":"decision","answer":"y"}`), `deny` (`n`), `read-pass` (`r`: approve, and take the read pass the approval offered, as in fx-microprotocol's read-pass-answer.md) or `five-minutes` (`5`: approve, and open MICA's five-minute pass; bound to the ask like the others, so it never lands on a later gate; at an approval that opens no pass, see below, MICA gets `y` instead, approving that call alone, and `decided` says `approve`: item 110913); any client may send it, attached to the session or not, and its watchers see the gate close (`gate-resolved`), as for a watcher's own answer
- **`choice`** (optional, from 1.141.0): for an approval whose `approve` line offered `choices`, the id of one; MICA gets `{"type":"decision","answer":"<id>"}` and `decision` is not used (send `approve`); a choice the approval doesn't offer is refused, `the approval ... offers no choice "..."`
- **Logged** (item 110913): every `decide` is a line at info in the harness's log, `decide: <session> ask <ask> <decision> from <mac|phone>: forwarded <answer>` or `...: refused: <reason>` (a choice shows as `choice <id>`)
- an ask id is the harness's serial of MICA's gates, counted on from the session's start in milliseconds: unique within the session, and never repeated by a later harness's session of the same id
- it answers exactly that approval or nothing. Refusals (`error`, with the `req` and `session`):

| `message`                                                                | When                                                                                                                   |
| ------------------------------------------------------------------------ | ---------------------------------------------------------------------------------------------------------------------- |
| `no session s3`                                                          | the session has ended (or never ran on this harness)                                                                   |
| `the approval 1794481363814 was already answered`                        | answered already, anywhere: on the Mac, in a watcher, or by an earlier decide                                          |
| `the approval 1794481363814 is over: the session has asked again since`  | the session has opened a newer gate since (another approval, a question, its prompt)                                   |
| `no approval 1794481363814 in this session`                              | no such ask, or it is a question                                                                                       |
| `this session asks for no approvals`                                     | the session isn't an agent's                                                                                           |
| `the approval 1794481363814 offers no read pass: answer approve or deny` | `read-pass` for an approval whose `approve` line carried no `read_pass_host`; the approval stays open                  |
| `not a request: unknown variant ...`                                     | a `decision` word this harness doesn't know (an older harness given `five-minutes`): nothing is answered, never a deny |

An approval offers the read pass when its `approve` line carries a `read_pass_host` (a host, or empty for the `chrome-tabs` prompt). The harness forwards that line to watchers as it is, with its `ask` added, so every client sees `read_pass_host`; a watcher answers `r` itself as a raw `decision`, and `decide` takes `read-pass` for the same. **Approve for 5 Minutes** may be offered only for an approval that can open the pass: no `read_pass_host`, **and** a `command` that doesn't start `chrome-` (`chrome-open`, `chrome-act` and `chrome-close` gates carry no `read_pass_host`, yet MICA never opens the pass for them), nor `set-pacing:` (a pacing change is approved one at a time), and isn't a toolbox's gated line (MICA 3.74 on asks it as `{tool} --- {line}`, e.g. `set-pacing --- pacing-set {"policy":"economy"}`, on every line). The harness sends neither kind in the `approval-timed` category, and answers `five-minutes` at either as `approve`, for that call alone (item 110913: a click gets at most what was clicked; before, it was refused); a client showing its own button (a watcher's pane) should apply the same rule.

## Pacing to the quota

The hub paces the agents' turns to the Claude subscription's usage (design: the suite's design `2026-11-28-pace-to-quota-design.md`; wire: fx-microprotocol's pacing.md). Each macrospace's harness paces its own agents.

- **The inputs:** the `claude-subscription` usage figures of the active account (the same the resume queue reads; an API provider's are not paced: `api_slots` stands for them, and for the agents wanting a slot (in a turn, granted a line whose turn hasn't shown, held, or asking for one now), when they are all on a provider whose summary says `usage_limits` `false`; one of them on the subscription (`true`, or absent) and its figures pace them all); only the `five_hour` and `seven_day` windows are paced, the spend, and the agents in a turn (working, waiting or at an approval; one at the cold-resume gate gives its slot back)
- **The hold:** a line the harness starts for an idle agent (a task, a carry-on, a mail nudge) waits while no slot is free, and the agent's summary says `held: "pace"`; a watcher's line is never held; `off` holds nothing, and still works out and shows the pace
- **The grant:** the free slots go in rank order (engineers, then reviewers, then helpers; a reviewer is an agent whose role is `review` or ends in `reviewer`, or a coordinator's or one named `reviewer...`; warm before cold; then the longest waiting), on the minute, when an agent goes in or out of a turn, and when a session ends; a granted line counts as in use for a minute, until its turn shows
- **The resume queue:** while the pacer holds, it starts no more than the free slots, and at 0 slots shows `held` for `pacer`, its entries still `queued`; under `off` it has no cap of its own and starts them all at once
- **A window out gives way:** while a window is out (its reserve reached, or rejected), it decides the slots whatever the policy in force (chosen or override): the reason stays the window's (`reserve`, `credit` or `window`), never `policy` or `override`, and the speed is worked out as for `finish` (Slowing, On course or Stopped); `economy` still caps the slots at 1
- **Steady, but back at once:** the slots fall at most 1 a minute (to 0 at once) and rise at most 1 every 2 minutes; a window out, the first reckoning after one was out, and a change of policy, override or account go straight to their value, so agents held for a window all go when it lifts
- **Extra usage:** a rejected window with extra usage open (as for limited agents, in [the resume session](#the-resume-session)) gives `max_slots`, reason `credit`; with `credit_per_day` above 0, 0 slots once the day's spend reaches it, or while no spend is known; with extra usage closed, 0 slots, reason `window`; the reserve still stops at 0
- **Privileged:** the coordinator's agent (its `comms` agent, and the agent its inbox is addressed to) and an agent the human typed to in the last 15 minutes wait only at 0 slots; `economy` runs no helper
- **Kept:** in `macroharness/pacing/<key>.json` under the user-state folder, one file per macrospace (the key: the first 16 hex of the SHA-256 of its root, canonicalised): the chosen policy, the override, the recent figures; a file that can't be read is logged and the pacing starts from the config's; the credit rule's day is the system's local day
- **Several windows:** each window's harness paces the one account by itself, so several windows open at once can together spend more than any one allows
- **What the state carries** (since 1.159.0, mitp 6.21.0's fields):
  - the config's `max_slots` and `api_slots`, and `reserve` (0 to 1); it reads 0 while another account is free to move to, since the active account is then used to 100% ([Switching accounts](#switching-accounts))
  - `wanting`: the agents waiting for a slot (held, or granted and not yet in a turn)
  - `credit_per_day`, and `spent_today` (the extra-usage spend since the local day began; absent while no spend is known), both in major units of the spend's currency
  - on each `windows[]` row, its own `reason` (`window`, `reserve`, `credit` or `learning`)
  - a figure rejected as a whole with no paced window named gets a row of its own, under its `limiting_window` name (the figure's source when it names none), with its `resets_at`, slots and reason
  - `account_switch` (mitp 7.17.0): the latest switch between accounts, `{from, to, why}`, until the next; absent before the first ([Switching accounts](#switching-accounts))
- **Shown:** the `pacing` broadcast; a push when the speed becomes Stopped and when an override ends ([Phone notifications](#phone-notifications), "Pacing")

**Changing it:** a `pacing-set` carries one of `{"policy":"economy"}`, `{"override":"maximum","for":"1h"}` (`30m`, `1h` or `reset`) or `{"back":true}`:

- **From a client** (the human's): `{"type":"pacing-set","policy":"finish"}`, strict: a form with a name this build doesn't know is refused with an `error`; no `req` and no answer but the new `pacing` to every client
- **From a MICA** (its `set-pacing` tool, after the human's y/N): its `pacing-set` line with a `req`, answered with `{"type":"pacing-answer","req":...,"ok":...,"detail":...}`; refused (`ok` `false`) when the session was not offered pacing, the line can't be read, or the agent is away; the setter is the session's own agent (its address), never what the line says
  - **Only on a watcher's yes:** the harness changes nothing unless a watcher answered `decide` approve, by its ask id, to the session's last approval, and that approval's `command` is MICA's for this very change (`set-pacing: policy P`, `set-pacing: override P for L`, `set-pacing: back to the policy`), or a toolbox line's `set-pacing --- pacing-set {json}` (MICA 3.74 on) whose json reads as this very change
  - **A typed yes never counts:** a raw `decision` of `y` or `5`, a watcher's or the harness's own, still answers MICA's gate, but approves no pacing change
  - **The yes counts once,** and is void after a newer approval, after the session's `hello` (MICA restarted), and after 60 seconds; otherwise `ok` `false`, `detail` "The human has not approved this change --- nothing changed"
  - **On a change,** `detail` says the pacing now: `policy P, speed S`, and `; override P until T` while one is in force
- **The offer:** the `harness` line to a folder agent's MICA names `pacing` (`HARNESS_FEATURE_PACING`); `hello`'s `features` name `pacing-set`; a watcher's `pacing-answer` is refused as the harness's own ([Workers](#workers), "Harness-only lines")
- **Audited:** each change is a `harness` entry of the audit trail, `event` `pacing-set`, with `by` (`STARTER_FELIX`, or the agent's address), `via`, the `change`, and the client that sent the change or said the yes: `client` (`phone` for one that registered a push token, else `mac`), `client_id` and `remote` (whether it came over the network); a MICA's change that is refused is an entry too, `event` `pacing-refused`, with the `change` and the `detail`


### Switching accounts

With two or more of `[pacing] accounts` in the accounts record, the pacer moves the agents between them (design: the suite's design `2026-12-02-pacer-switches-accounts-design.md`, "The switch"; wire: fx-microprotocol's pacing.md, `account_switch`).

- **Spent:** an account's figures (its newest) put a paced window at or over `1 - reserve`, or are rejected with a reset ahead; under `off`, only a rejection counts; no figures is free
- **Used to 100%:** while another account is free to move to, the active account keeps no reserve (bug 091334)
  - It is spent only at 100%, or rejected; the pacer keeps no reserve on it either
  - The reserve holds on the last free account: it stays, and the pacer holds the agents at it
- **The `spent` of the `claude-accounts` line differs:** it counts any rejection of the whole figure; the pacer counts one only through the limiting window and its credit rule
- **Lifted:** free as at a minute ago, and free now, so a reset counts only once it is a minute past
- **When:** on the minute, and when the active account's figures arrive; never while a switch of its own runs
- **Move on:** the active account is spent: the first other account in the list that is free; `why` `spent`
  - An earlier account in the list must be free and lifted, so a window that just reset isn't taken before the reset shows
- **None free:** `why` `all-spent`, `from` and `to` both the active account; the pacer holds every agent
- **Move back:** an earlier account in the list is lifted; `why` `lifted`
- **No flapping:** an account the pacer moved to, and found spent on its first figures seen after the move, is skipped for 10 minutes
  - An account the pacer leaves as spent is skipped until what spent it resets, plus a minute (10 minutes when no reset is known)
  - Its figures meanwhile don't count: one that bounces just under the line is not a reset (bug 091334)
- **The human's pick:** the record's `active` changing to an account the pacer didn't ask for is a hand switch, `why` `pinned`
  - The pacer keeps it until it is spent, then moves on as usual
  - A hand switch to the first account in the list pins nothing
- **An active account not in the list** stays until it is spent
- **How:** `fx-microharness --claude-account NAME` (the stored name: `default` for the base account, which every MICA takes), run in the harness's root, with a 30-second limit
  - **On success,** the record is read at once, then the pace
  - **On failure** (`why` `failed`), it is logged and tried again at the next check
  - **A run that changed the record but failed** (exited non-zero after writing it) still counts as the pacer's own: the next check tells the switch with its own `why`, not `pinned`
- **Told:** the latest switch is the `pacing` state's `account_switch`
  - Each new one (a repeat of the last is not) is a `harness` entry of the audit trail, `event` `account-switch`, with `from`, `to` and `why`, the names as shown


## The emergency provider

mitp `emergency_provider` (fx-microprotocol's `docs/emergency-provider.md`): moving agents off Claude to the provider a microspace's `[inference] emergency-provider` names, and back.

- **The requests:** a MICA's `emergency-on` or `emergency-off` (`req`, and `all` or `agents`) is taken by the harness, never relayed; a client's comes as a request (above), by `STARTER_FELIX`; any agent may ask either, so the harness takes both as they come; `all` is every agent of every microspace, attached to a file or not (a lost one too), but the asker
- **Naming an agent:** `CODE/NAME`, or a bare `NAME` in the asker's own microspace; `CODE` is a mail address, or the folder's name of a microspace with no mailbox (as a summary shows it); two such microspaces of one name are refused
- **The answer:** to a MICA, `{"type":"emergency-result","req","results":[...]}`, one `AgentResult` (`agent`, `outcome`, `detail`) for each target; no scope is refused (`detail` names `all`), and `emergency-on` with no provider named is refused (`detail` names `emergency-provider`); a client gets no answer, the summaries show it
- **The asker** is never a target: it switches itself, and the harness never waits on it
- **An active agent** (attached to a file or not): `switched` at once, with the line `/emergency-on` (or `-off`), origin `harness`, sent at its next prompt; one already there is `already`; a held line taken back before its prompt (on, then off) is dropped, `switched`; a held line goes on to the new session when its session restarts, and is done by MICA's command (below) once its MICA has exited when its session ends
- **One another harness holds:** `not-switched`, "switch it from its own transcript"
- **An inactive agent** (attached to a file or not): switched by `fx-microharness --emergency-on|--emergency-off --agent DIR --by WHO` in its microspace; an older MICA that lacks the flag is `refused`, "update MICA"
- **The summary and the listing:** an agent's `emergency` and `emergency_provider`, from MICA's `provider-changed`, and a conversation's from its pins
- **`claude-accounts`:** the accounts in `$(user-state)/claude-accounts.json` (names only), each with its `shown` filled (mitp 7.14.0, `claude_accounts::shown(name)`: `default` is `anthropic1` since mitp 8.10.0; `name` stays the stored name, for every command that passes it back), and the newest `claude-subscription` figures for it, from `usage-limits.json`, `usage-limits-<name>.json` and (for the active one) MICA's own reports; its `spend` (mitp 7.12.0) the same way, from `usage-spend.json`, `usage-spend-<name>.json` and the active one's reports, left out when none is seen; `emergency_providers`, those the listed microspaces name; remade on each read of the record and each new figures
- **`account-resets.json`** in the user-state folder: each non-active account's windows' last pushed reset; on its first run (no file) the resets already past are recorded, not pushed


## Sending an agent a slash command

mitp `agents::Command` (fx-microprotocol's `docs/agent-command.md`; the suite's design `2026-12-06-agent-slash-commands-design.md`, item 084947): one agent has others run `/provider`, `/model` or `/tier`.

- **Offered:** the `harness` line to an agent session's MICA names `agent-command` (`HARNESS_FEATURE_AGENT_COMMAND`) where it names `start-agent`
- **The request:** a MICA's `{"type":"agent-command","req","agents":[...],"command":{"kind","name"}}`, taken by the harness, never relayed
  - only from an agent session: a client's is not a request, and is answered `error`
  - the agents are named as for [the emergency provider](#the-emergency-provider)
- **The answer:** `{"type":"agent-command-result","req","results":[...],"detail"}`, one `CommandResult` (`agent`, `outcome`, `detail`) for each agent named
- **Refused as a whole** (no `results`, the reason in `detail`):
  - a kind other than `provider`, `model` or `tier`, or a name that is empty or has anything but visible ASCII in it
  - no agents named
  - the asker among them: it runs the command itself
  - a session with no conversation stamp yet
- **Each agent's outcome:**
  - `sent`: active here, its MICA offering `agent-command-target` in its `hello`'s `features`; the line is held for its next prompt (`detail` says so while it waits)
  - `too-old`: active here, its MICA not offering it; nothing sent
  - `not-here`: another harness's session holds it
  - `not-active`: no session runs it; nothing sent (`detail` points to its transcript, or `--set-default-provider`)
  - `refused`: no such agent, or its session is stopping or restarting
- **The line:** `{"type":"line","text":"/provider NAME","origin":"harness","by":"CODE/STAMP"}`, `by` the asker's, set by the harness, never taken from the request
- **No client can send one:** a client's `line` (in `input`, or `queue` with or without `append`) loses any `origin` and `by` it carries; the harness alone sets them, so MICA never takes a client's line for a sent command
- **Held lines:**
  - one per kind: a second `/provider` before the prompt replaces the first, and leaves a held `/tier` or `/model` alone
  - sent one a prompt, in the order provider, tier, model
  - before the emergency line, and past a stop, the limit's hold and the pacer's hold
  - a stopped agent stays stopped: the line changes its provider, model or tier only (MICA starts no turn for it)
  - they go on to the new session when the agent's session restarts
  - dropped, and logged, when its session ends, or at the new session's prompt when its MICA's `hello` doesn't offer `agent-command-target`
- **Audited:** a `harness` entry `agent-command` for each agent named, as for a stop
  - `target` (the agent's address), `by` (the asker), `via` `agent`, `command` (`provider`, `model` or `tier`) and `value` (the name)
  - `outcome`: the agent's result, `sent` (held for its next prompt or not), `too-old`, `not-here`, `not-active` or `refused`
  - a request refused as a whole names no agent, and writes none


## Stopping an agent after its turn

mitp 7.1.0 (`microprotocol::agents::Stop`; the suite's design `2026-11-29-agent-states-design.md`): an agent marked to stop takes no new turn until it is carried on.

- **The requests:** a client's `stop-after-turn` or `carry-on` (`agent`, as `CODE/NAME`), by `STARTER_FELIX`; a MICA's (`req`, `agent`), taken by the harness and answered `{"type":"stop-answer","req","ok","detail"}`; the agent is named as for [the emergency provider](#the-emergency-provider); a MICA whose session has no conversation stamp yet is refused
- **Takes effect after the current tool call** (033259): while a mark is `pending`, the harness tells the agent's MICA with `{"type":"stop-pending","by","at","active":true}`; the MICA starts no further tool call and the agent reports the stop; a call already running finishes
  - sent only to a MICA whose `hello` names `stop-pending`; an older MICA is sent nothing and stops at its turn's end as before
  - `active: false` withdraws it, when the mark is lifted or reaches `stopped`
  - sent when the mark goes `pending`, and again to a new session of a pending agent once its `hello` and conversation stamp are known; it gets no answer
  - harness-only: a watcher's `stop-pending` is refused
- **Who may:** The human, any agent of the macrospace, or the agent itself may stop an agent; the human may carry on any stop, an agent only its own
- **`by`** is `STARTER_FELIX`, or the asking agent's `CODE/STAMP`; never taken from the request
- **The cause:** a mark has an optional `cause` (mitp's `Stop.cause`); `red-alert` for a mark the [Red Alert](#red-alert) put on, empty for the human's and an agent's own
  - a `red-alert` `let-all-go` lifts only the marks with that cause, as a carry-on by the human does
  - a typed `/red-alert` line lifts no stop
- **The mark:** `pending` while a turn runs, `stopped` once the agent is at its prompt or limited (an inactive agent is `stopped` at once); a second stop is `ok`; an agent's keeps the first `by`, the human's makes it `STARTER_FELIX` (so the first stopper can no longer lift it); a carry-on with no mark is refused
- **What it holds:** the on-idle queue's lines, mail nudges (marked `stopped` until carried on), the pacer's slot (a stopped agent wants none) and the resume queue (a stopped agent is not resumed); never [a slash command another agent sent](#sending-an-agent-a-slash-command), which runs and leaves it stopped
- **What lifts it:** a carry-on; a line the human queues to the agent (a `$` shell line too); a `line` a watcher sends as an `input` that answers its `prompt` gate (the phone's message intent); the human's confirmed start; Stop Now; the deletion of its conversation, active or not
- **The human's confirmed start** (101150): `"lift_stop":true`, at the top level of a `start` of an agent (beside `kind`, never in its `payload`), a `restart-agent` or an `unpause`, lifts the stop as a carry-on by the human does
  - a front end sets it only once the human has confirmed the warning; without it, a start, restart or wake keeps the stop, as do mail, the resume queue and an agent's `start-agent`
  - a `start`: the session starts on the conversation its payload names, and the stop is lifted before the harness reads a line from it, so its held mail goes to that session, never to a second one
  - a `restart-agent`: lifted as the request arrives; a refused one lifts nothing
  - an `unpause`: lifted once it succeeds; a refused one lifts nothing
- **The stopper is told** (101150): when the human lifts an agent's stop, by any route above, the agent that set it gets a `harness-event`: `the human carried on ms/tabs at 14:05+11:00, lifting your stop of 13:50+11:00` (`started`, `restarted` or `woke` for a confirmed start, restart or wake)
  - told at once if a session of it hears notes; else owed, in the run file, until one does, across a relaunch, for 7 days
  - none for the human's own stop, or an agent carrying on its own
- **What keeps it:** the agent exiting, at its prompt or not; a relaunch
- **Shown:** in a running agent's summary (`stop`), and in every `conversations` item (`stop`), so an inactive agent's shows too
  - each change to a mark, running agent or not, pushes the agent's listing and its rows again, as any change a row shows does (113104)
- **Kept:** in the macrospace's `harness.local.json` (`stops`), so a mark outlives a relaunch; a `pending` mark on an agent no session runs is `stopped` as the harness starts; an anonymous harness keeps none
- **Audited:** `harness` entries `agent-stop` and `agent-carry-on`, with the agent's address as `target` (the log keeps `agent` for the writer), `by`, and where it came from as `via` (the answering client's, such as `mac-transcript`); a stopped agent seen in a turn with no such act is never lifted: it goes back to `pending` and stops again at its prompt; every change to a stop is logged with its cause and the agent's state; the human's stop over an agent's is audited as a new `agent-stop`
  - a confirmed start's `agent-carry-on` also has `request`: `start`, `restart` or `wake`
  - a mark that goes without a carry-on is `agent-stop-dropped`, by the harness, with `target`, the mark's `by`, and `reason` (113104 part 3)
  - its `reason`: `a Stop ended its session`, `Stop Now`, `its package left the macrospace`, `its conversation was deleted` or `its conversation was archived`
  - a mark that moves with its agent to another microspace is `agent-stop-moved`, the same way, `target` its new address
- **Logged:** each change to a mark is a line of the harness's log, `stop: <microspace>'s agent <stamp> <what>`: marked, stopped at its prompt, taken over, lifted (and by whom), moved, or dropped (and why)
  - as the harness starts, each mark the state file had is a line (`kept from the state file: <state> by <by> at <at>`), and so is a `pending` mark made `stopped`; a state file it can't read is a line saying no stop marks were kept
  - a save of the state file that writes fewer marks than the file held (another harness's save, say) is a line with both counts: `stop: the state file held <n> stop marks; this save writes <m>`


## Reminders

mitp 8.11.0 (`microprotocol::scheduled_prompt`; the suite's design `2026-12-03-sidebar-rows-and-names-design.md`): an agent's prompts to itself, later, once or again and again, in place of the harness's old scheduled prompts.

- **Offered:** the `harness` line names `reminders` (`HARNESS_FEATURE_REMINDERS`) where it names `start-agent`: to an agent session's MICA, in a harness with a macrospace
- **Kept by the agent:** in its package's `reminders.json`, which the toolbox (`fx-microtoolbox reminders`) writes; maha only reads it
  - a copy's file is not read: the agent's own package is (an audit chore says so, once)
  - an unreadable file is left alone, audited as a `chore`, and lists nothing
- **`reminders-changed`** from MICA: maha reads its microspace's files again
- **The old requests:** `prompt-schedule` and `prompt-cancel` are answered `prompt-refused`, reason `other`
- **The old store:** each microspace's `.microspace/schedules.json` is imported into its agents' packages at the first read (`reminders import`), then renamed `schedules.json.migrated`; an agent with no package loses its entries (an audit chore)
- **The timer:** checked after every message and at least once a minute, on the pacer's clock; a reminder fires at its `next_due`
  - its run goes on the agent's [on-idle queue](#the-on-idle-queue) as a `schedule` entry, `reminder "<label>" (<schedule>): <prompt>`, with `reminder: <id>` on the line, so it waits for the agent's prompt, the pacer and a stop, as mail does
  - an inactive agent is started for it, within the cap on agents; when none can be, it is tried again a minute on
  - it fires once per `next_due`: it is `queued` in the listing until the agent's file moves it on
  - a run lost before its turn starts fires again: a restart carries it to the new session; a stop or a crash leaves it to fire at the next tick; and one no session holds, whose `next_due` hasn't moved, fires again twice its interval (at least 10 minutes) after it went to the agent
  - the agents' files are read again before a due reminder fires, so one cancelled there never fires
  - a call whose run ended with its `next_due` unmoved is first marked ran by maha (`reminders ran`), as for a run that died
    - if it still hasn't moved, it is not started again for its interval (at least a minute)
    - the 5th run in a row that leaves the same `next_due` turns the reminder off (`reminders enable --off`) and queues one line on its agent: `reminder <id> was turned off: its call ran <n> times and its due time never moved on. Turn it on again with its on switch once the cause is fixed.`
    - a run that needs a session is neither marked, counted nor held
    - the count and the hold are in memory, so after a restart a stuck reminder may fire once more before it is held again
  - runs missed over several intervals collapse into one firing
- **Audited:** a `reminder` entry, `fired`, with its `id`, `label`, `late_secs` (seconds past its `next_due`, 0 when on time) and, when the pass found the host had been suspended, `host_suspended` true
- **Cancelled by a client:** `reminder-cancel` (`microspace`, `stamp`, `id`); maha runs `reminders cancel` on the agent's package, then lists the microspace again
- **Owned by the stamp:** a rename keeps an agent's reminders (their `name` and `address` follow); deleting or archiving it drops them from the listing; an agent with reminders is not archived for being idle
- **Listed to clients:** `scheduled-prompts`, per microspace ([Broadcasts](#broadcasts-harness-to-clients)); each entry has `stamp`, `last_ran` once it has run, and `queued`


### A reminder that runs a call

the suite's design `2026-12-08-100857-reminder-runs-script-design.md`: a reminder whose `call` names a tool call runs it on its timer, with no session, and wakes its agent only when the result needs it.

- **Offered:** the `harness` line names `reminder-calls` (`HARNESS_FEATURE_REMINDER_CALLS`) beside `reminders`, and so does `hello`
- **Fired:** a due reminder with a `call` starts `<mica> reminder-run --package P --id X`, a short-lived child of maha's, instead of queuing a line
  - none for a stopped agent, or one a harness of another window holds: tried again a minute on
  - it is killed at the reminder's `timeout` (60 s unless set) plus 10 s, with its children
  - it is not due again while it runs: `running` in the listing
- **Its result** (its last line, microprotocol's `ReminderRun`):
  - **quiet** (exit 0, no output): nothing more, unless its `next_due` didn't move: then the hold above
  - **waking:** a `schedule` line on the agent's queue, microprotocol's `call_text`, with no `reminder` on it (the run marked it ran); a new result replaces the reminder's older one still waiting, and a restart carries it; the agent is started for it if need be
  - **needs a session** (a gate asked for approval, so nothing ran): it fires as a plain reminder does, and the session runs the call
  - **none** (it crashed, or was killed): maha records exit `-1` (`reminders exit`), marks it ran if its `next_due` hasn't moved, and wakes the agent with what it left
- **Listed:** each reminder carries its `call`, `timeout` and `last_exit`, and `running` while its run goes
- **As the harness stops:** a run still going is killed; its reminder is due again at the next start


## Navigation tree

The sidebar's rows, built by maha and sent ready to show (the suite's design `2026-12-03-maha-builds-the-tree-design.md`). Only maha sends them and only fx-scopekit reads them: the types are `macroharness_wire::nav`, not MicroProtocol's.

- **Offered:** `hello`'s `features` names `nav-tree` (`nav::FEATURE`); absent, a client builds its rows itself, as before
- **Additive:** `protocol` stays 1; every listing request stays as it is, for older apps
- **Two broadcasts,** to every client:
  - `nav-root`: `{"type":"nav-root","nodes":[...]}`, the folders down to each microspace, each microspace a leaf naming its `location`; `nodes` are the root's children, with no node for the root itself
  - a root that is a microspace itself is one of those leaves, so its agents never vanish: `location` `.`, labelled with the root folder's name, sorted with the rest; the folders stay beside it, not under it, and the `microspaces` listing doesn't list it
  - `nav-microspace`: `{"type":"nav-microspace","location":"ms","nodes":[...]}`, one microspace's rows, in order
- **When:**
  - a new client gets `nav-root`, then each microspace's `nav-microspace` in `nav-root`'s order (`nodes` `[]` for one with no rows), right after the `scheduled-prompts`
  - it gets the tree the other clients were last sent, so every client holds the same one; a change since comes to all
  - after that, one is sent only when it differs from the last one sent, at most once a second
  - what changes on disk behind maha's back (an agent's last activity, another harness's hold on one) shows within 10 s of a change to the tree, not at once (115119)
  - a microspace new to the walk gets its `nav-microspace` after the `nav-root` that adds it, even with no rows
  - a microspace gone from the walk is dropped from `nav-root`; no empty `nav-microspace` is sent for it, and the app forgets its rows
  - a microspace the walk lists but maha can no longer find (gone between the walk and the build) gets `nodes` `[]` until the next walk drops it
  - a client back after a silent drop, given its catch-up, gets each microspace's listing (no `req`) and the tree last sent again, since the tree goes as diffs
- **What is a change:**
  - a session started or ended, a viewer or editor opened or closed
  - an agent's star, mail, name or home, a shell made or ended, a terminal's working directory
  - an agent's working directory is none: it places no row (153920)
  - a rescan, an archive or a delete, a reminder added or gone, the microspaces listed differently
  - a turn starting, or any other change to a summary alone, is none: it sends nothing
- **The listing first:** when a microspace's `conversations` listing differs from the last one sent, maha pushes it, with no `req`, before the tree that follows from it
  - so an app has every agent a row names; an `id` its listing doesn't have yet is skipped until it does
  - the listing requests stay as they are
- **A node:** `{"key","kind","label","children":[...]}`, plus what its kind needs; a field a kind doesn't need is absent
  - `children`: its rows, in order; `[]` for a leaf (a reader takes it absent as `[]`)
  - `label`: the row's text; an agent's is its package's folder name less `.agent` (`engineer` for `docs/engineer.agent`, `notes.md` for a file agent's `notes.md.agent`), else, with no package, its `conversations` item's `short`
  - an agent sits at its package's owner: the folder above it, or above its `agents/` folder (a file agent under its file); one with no package at its microspace's top; its home and working directory never place it (153920)
- **`kind`:** `folder`, `microspace`, `directory`, `agent`, `file`, `shell`, `reminder`, `terminal`
  - **A kind a client doesn't know** (a newer harness's) is skipped, with its children, and the rest of the tree is read; a new kind needs no new feature (`nav::NavKind::Unknown` reads one)
- **`key`:** stable across sends, so an app keeps its expansion and selection; unique across the macrospace, every microspace's rows together
  - keys are opaque: an app never parses one
  - a folder, microspace or directory: its path from the macrospace root, as macs's `MacroSpaceTree` keys it (`.` the root), so an app matches a maha row and a folder it read from the disk by key
  - a root that is a microspace itself: `microspace:.`, since `.` is the root's level
  - in the keys below, `<ms>` is the agent's microspace's own key (`.` the root microspace), since two microspaces can hold the same agent id or prompt id (133156)
  - an agent: `agent:<ms>|<id>`, its `id`, not its stamp, since two copies share a stamp
  - a file: `file:<path from the macrospace root>`
  - a shell: `shell:<ms>|<agent id>/<name>`
  - a reminder: `reminder:<ms>|<prompt id>`
  - a terminal: `terminal:<session>`
- **What each kind carries:**
  - `microspace`: `location`, as `microspaces` lists it
  - `agent`: `id`, its `conversations` item's `id`; and `session`, absent when no session runs it
  - `file`: `path`, from the microspace root; `gone: true` when the file is no longer there (absent otherwise); `link` when it is a symbolic link or a Finder alias ([Links](#links))
  - `shell`: `session`, the owning agent's; `shell`, the shell's name
  - `reminder`: `id`, the reminder's ([Reminders](#reminders))
  - `terminal`: `session`, the terminal session's id
  - any kind: `hidden: true` on a dot file, a git-ignored path, or anything under an ignored folder (absent otherwise); see [Levels](#levels)
- **One source for each fact:** an agent node names its agent, and the app takes the rest (star, status, mail, name) from the `conversations` listing it keeps, by `id`
- **Which nodes, and where:** a file node only for a file an agent or a viewer is on, with its agent as its child; an agent's children are its shells and its reminders
  - a terminal node for each terminal session, placed as [Levels](#levels) says: in its microspace's rows under the directories on the way, or in `nav-root` under the folders on the way when no microspace holds it
- **The order** (131403): every list of nodes is one list, by `label` in Finder's order, every kind together; ties go by `key`
  - starred agents come first (230656): before every other row of their list, in the same order among themselves; the rest follow in the same order; the node carries no star, so an app takes the order as sent
  - Finder's order: letters without regard to case, a run of digits by its value (`job-9` before `job-10`), as `localizedStandardCompare` sorts (`macroharness_nav::natural`)
  - nothing else comes first: agents that aren't starred sit among the folders and files, and an active agent doesn't sort to the top
  - the same in `nav-root`, at each level, and under an agent (its shells and reminders together)
  - one exception: the scratch window's shared scratch microspace stays last
  - the fixture below is the contract: maha's test (`macroharness_nav::order`) and fx-scopekit's both check that sorting these names gives this order

The order fixture, one name per line, in order:

```text
2026-12-01 notes
2026-12-10 notes
Alpha
alpha-2
alpha-10
Beta.md
build
docs
Docs 2
job9
job10
README.md
src
Zed
```

An example: a macrospace with `apps/macs` and `notes`, then `notes`'s rows: a file agent with no name and no session on `docs/plan.md`, labelled by its file, and a running agent with a shell and a reminder; `docs` comes before `engineer`.

```json
{"type":"nav-root","nodes":[{"key":"apps","kind":"folder","label":"apps","children":[{"key":"apps/macs","kind":"microspace","label":"macs","children":[],"location":"apps/macs"}]},{"key":"notes","kind":"microspace","label":"notes","children":[],"location":"notes"}]}
{"type":"nav-microspace","location":"notes","nodes":[{"key":"notes/docs","kind":"directory","label":"docs","children":[{"key":"file:notes/docs/plan.md","kind":"file","label":"plan.md","children":[{"key":"agent:notes|2026-12-02-140000+1100","kind":"agent","label":"plan.md","children":[],"id":"2026-12-02-140000+1100"}],"path":"docs/plan.md"}]},{"key":"agent:notes|2026-12-03-090000+1100-engineer","kind":"agent","label":"engineer","children":[{"key":"shell:notes|2026-12-03-090000+1100-engineer/build","kind":"shell","label":"build","children":[],"session":"s4","shell":"build"},{"key":"reminder:notes|p1","kind":"reminder","label":"nightly check","children":[],"id":"p1"}],"id":"2026-12-03-090000+1100-engineer","session":"s4"}]}
```

- the example is a test (`nav::tests`): the doc must hold these lines as written


### Levels

Each row's children, fetched as the row opens (133156; the suite's design `2026-12-04-tree-on-expand-design.md`). The outline above stays pushed; a level is the full list for its row, files on disk included.

- **Offered:** `hello`'s `features` names `nav-levels` (`nav::FEATURE_LEVELS`); additive, so `protocol` stays 1
- **`nav-open`** `{"req","keys":[...]}`: the rows this client shows open, added to its open set
  - only rows shown open: a row under a closed one counts as closed
  - answered with one `nav-level` per key, to this client
- **`nav-close`** `{"keys":[...]}`: taken off its open set; no answer
- **`nav-hidden`** `{"show"}`: whether this client shows hidden files; `false` until it says
  - a change re-sends each of its open levels
- **The open set** is per client: emptied on a new `hello`, kept over a resumed stream
- **`nav-level`** `{"key","nodes":[...]}`: a row's children, whole and in [the order](#navigation-tree)
  - sent to each client that has the row open, on `nav-open` and again whenever it changes
  - sent only when it differs from the last one that client got: after a change to the outline (at most once a second), or one on disk in that folder (at most every 300 ms)
  - `missing: true`, `nodes` `[]`: the row is gone; the app forgets it
  - `denied: "reason"`: macOS refused the folder; the row shows greyed with the reason
  - `more: N`: N rows past the cap were left out (absent when none were)
- **What can be opened:** the root `.`, a `folder`, a `microspace` or a `directory`; any other key is `missing`
  - a root microspace's row, `microspace:.`, gives its rows alone, with no folders or files from the disk (the root's level `.` has those)
- **A level's nodes:**
  - the outline's nodes at that place, with their children (an agent's shells and reminders, a file's agents)
  - every folder and file on disk there: `folder` above the microspaces, `microspace` for one holding `.microspace`, `directory` inside a microspace, `file`
  - one node per path: a file the outline also has is that one node, keyed as the outline keys it, with the outline's children
  - a `folder`'s, `microspace`'s or `directory`'s `children` is `[]` until its own level fills it; each can be opened until its level comes back empty
  - `*.agent` packages are never listed; a link or an alias is a `file` row with `link` ([Links](#links)), never opened as a folder
  - a terminal sits at its `cwd` while that is inside the macrospace, else at the folder it was started in
  - when the root is a microspace itself, a terminal no other microspace holds is in the root microspace's rows, with its agents
  - a folder that is also one of the root microspace's directories gives both: its own rows and the directory's
  - a terminal's `label` is `Shell N`, `N` its session's number: it is for the order only, and the app draws its own title
- **At most 100 rows** (`nav::LEVEL_CAP`): the outline's rows and the folders holding an agent or a terminal always go; the rest fill up to 100, in order; the rows left out are counted in `more`
- **Hidden rows:** sent, with `hidden: true`, only to a client that shows hidden files; to the others a hidden row is left out, unless it holds an agent or a terminal
- **After a silent drop:** the catch-up re-sends each level the client still has open, as it re-sends the tree

An example: a client opens the root, `notes/docs`, `notes/old` and `Desktop`, then shows hidden files, then closes `notes/docs`. The answers:

- the root's level: a folder and a microspace
- `notes/docs`: a hidden folder, a file with its agent, a terminal, and 3 rows left out
- `notes/old`: gone
- `Desktop`: refused by macOS

```json
{"type":"nav-open","req":"o1","keys":[".","notes/docs","notes/old","Desktop"]}
{"type":"nav-hidden","show":true}
{"type":"nav-close","keys":["notes/docs"]}
{"type":"nav-level","key":".","nodes":[{"key":"Desktop","kind":"folder","label":"Desktop","children":[]},{"key":"notes","kind":"microspace","label":"notes","children":[],"location":"notes"}]}
{"type":"nav-level","key":"notes/docs","nodes":[{"key":"notes/docs/.drafts","kind":"directory","label":".drafts","children":[],"hidden":true},{"key":"file:notes/docs/plan.md","kind":"file","label":"plan.md","children":[{"key":"agent:notes|2026-12-02-140000+1100","kind":"agent","label":"plan.md","children":[],"id":"2026-12-02-140000+1100"}],"path":"docs/plan.md"},{"key":"terminal:s7","kind":"terminal","label":"Shell 7","children":[],"session":"s7"}],"more":3}
{"type":"nav-level","key":"notes/old","nodes":[],"missing":true}
{"type":"nav-level","key":"Desktop","nodes":[],"denied":"Operation not permitted"}
```

- the example is a test (`nav::tests`): the doc must hold these lines as written


### Links

A file row that is a symbolic link or a Finder alias says where it leads, so an app can draw an arrow and go there (084229; the suite's design `2026-12-05-link-arrow-design.md`).

- **Additive:** an optional `link` on `file` nodes, in levels and in the outline alike; no new feature, and `protocol` stays 1; an older app ignores it
- **`link`** `{"to","key","folder","gone"}`, each field absent when empty or false (`nav::NavLink`):
  - `to`: the absolute path it leads to, as far as maha followed it
  - `key`: the original's own row's key, when it is inside the macrospace: a folder's or microspace's path (`.` the root), or `file:` and a file's path
  - `folder`: `true` when that original is a folder
  - `gone`: `true` when it leads nowhere: a missing part, a loop, or more than 32 hops
- **What each case gives:**
  - an original inside the macrospace: `to`, `key`, and `folder` for a folder
  - a link that leaves the macrospace: `to` alone; nothing outside is looked at, so it is never `gone`
  - a broken link or a loop: `gone`, with `to` the last path reached
  - an alias whose path can't be read: `{}`
- **How it is followed:** one hop at a time, never by resolving the whole path
  - each hop's target is made absolute and its `..` removed by text, then checked to be under the root (as given, or as resolved)
  - inside, it is walked from the root a part at a time, no link followed on the way; a link met on the way is the next hop
  - an alias (its Finder info's `kIsAlias` flag) leads to the path its bookmark stores, read, never resolved

An example: `notes/latest`, a link to the folder `notes/docs`.

```json
{"key":"file:notes/latest","kind":"file","label":"latest","children":[],"path":"latest","link":{"to":"/home/user/dev/fx-agents/notes/docs","key":"notes/docs","folder":true}}
```

- the example is a test (`nav::tests`): the doc must hold this line as written


## Declared processes

The long-running curated scripts a microspace declares, run by the harness as its children, so they stop when FXMacroscope quits (the suite's design `2026-12-02-app-owned-processes-design.md`, backlog item 074504). The types are `macroharness_wire::processes`, not MicroProtocol's.

- **The declaration:** `.microspace/services.toml`, or `services.local.toml` in its place; read as the harness starts (`macroharness_spaces::processes`)
  - **The old names** (item 231716): `processes.local.toml`, then `processes.toml`, are read only when neither services file reads; the harness log says so (rename it), or names an old file left unread beside a services file

  ```toml
  [[process]]
  name = "install-page"
  title = "FXIsoscope install page"
  script = "serve-install-page.py"
  args = ["--port", "8443"]
  ```

  - `name`: letters, digits, `-` and `_`, unique in the file; `args`: strings, optional
  - `title`: the row's label in the apps, optional; text, not blank, with no control characters
  - `sandboxed`: a boolean, optional, default false; true runs it inside the microspace's sandbox, started through the toolbox: `fx-microtoolbox --declared SCRIPT --microspace DIR --python PYTHON --rules R --env E --env-lists L [--links K] -- ARG ...`
    - the chain is the microspace's, loaded as an agent with no role gets it (`microharness-config`), by the launch step below, at each start
    - a chain that does not load, or that has refusals, fails each start; the reason is in the process's log
    - `--python` is the chain's `[toolbox] python-path`, as for a host process
    - no network; the child's pid, process group and `-I` argument list are as a host process's, so stop and the orphan check work the same
  - `script`: a bare file name ending `.py`, found in the microspace's `reported-scripts.local/`, `reported-scripts/`, `safe-scripts.local/` or `safe-scripts/`, first found wins; the same four folders of each `[level] packages` folder (the microspace's, the macrospace's, then the user's) are searched after the microspace's own
  - **Anything else is refused:** a line in the harness log, and a `harness` `process-refused` audit entry (`name`, `script`, `reason`; its `microspace` the declaring folder)
  - **A file that won't parse** is logged and skipped: an unreadable `.local` falls back to the shared file
  - **Not in an anonymous harness:** it has no macrospace
- **How it runs** (`macroharness_sessions::declared`):
  - the **launch step**, maha's own binary: `fx-macroharness --declared-launch --microspace ROOT --toolbox T [--sandboxed --links K] -- SCRIPT ARG ...`
    - it loads the chain (the hub cannot) and replaces itself with the real command
    - a host process: the chain's `[toolbox] python-path` (the uv-managed Python), as `python-path -I <script> <args>`
    - a sandboxed process: `fx-microtoolbox --declared`, as above
    - a chain that does not load, or names no python, fails the start: the reason is on stderr, in the process's log
  - it runs on the host or in the sandbox, in the microspace's root, with `FX_MACROHARNESS_PROCESS=<name>`
  - stdin null; stdout and stderr appended to `$(user-state)/macroharness/processes/<macrospace key>/<microspace>-<name>.log` (the key as a headless harness's, the microspace's `/`s made `-`)
  - in a process group of its own, its pid in `<microspace>-<name>.lock` beside the log
- **Restarts:** 1 s after an exit, doubling each time, back to 1 s after 10 minutes running; five exits within 10 minutes make it `failed`, tried again every 10 minutes
- **One harness runs it:** it holds a `flock` on the lock file (close-on-exec, so the child never holds it)
  - a second harness of the macrospace shows it `elsewhere`, and tries the lock each minute, so it takes over when the first ends
- **An orphan** a killed harness left running is stopped when the lock is taken: the pid in the lock file, if it lives and its arguments end as the harness starts the process (`-I`, the script, its `args`), with its group (SIGTERM, then SIGKILL after 5 s)
- **At the harness's end:** SIGTERM to every group, beside the sessions' ends; SIGKILL to what is left in each group after 5 s (a grandchild too, once its parent has gone), before the harness exits
- **Audit:** `harness` entries `process-started`, `process-exited` (with `code`, absent for a signal), `process-restarted`, `process-failed`, `process-stopped`, `process-elsewhere`, `process-orphan-stopped` and `process-start-failed` (with `detail`); each with `name`, and `pid` when it has one
- **Harness log:** a warning in `current.log` for a non-zero or signal exit, `process-failed` (gave up its retries) and `process-start-failed`; it names the process, its microspace and its log file, and gives the log's last non-blank line
- **The entries' `microspace`** is the process's folder, as the writer: it is a field the audit log reserves for that
- **The broadcast:** `{"type":"processes","items":[...]}`, every declared process, to every client on each change, and to a new client right after the tree (none before the first rows, or when nothing is declared)
  - an item: `name`, `title` (absent when the declaration has none; an app labels the row with `name` then), `microspace` (its location, as `microspaces` lists it), `state`, `pid` (absent unless this harness runs it) and `log` (absolute)
  - `state`: `running`, `restarting`, `failed`, `elsewhere` or `stopped`; a state a client doesn't know reads as unknown (`ProcessState::Unknown`)
- **Stop and Start** (064538): `{"type":"process-stop","microspace":"apps/isos","name":"install-page"}` and `process-start`, from a local client only (a remote one gets an `error`)
  - the keys are the row's `microspace` and `name`; an unknown process is an `error`
  - **stop:** SIGTERM to the group, SIGKILL after the grace; the row says `stopped` once it is gone, and the process is not restarted, by backoff or by the 10-minute retry, until `process-start`
  - **start:** a stopped process starts at once with a fresh backoff; any other is left alone
  - **the answer** is the `processes` broadcast; audit entries `process-stop-asked` and `process-start-asked`, then the usual `process-exited`
- **Offered:** `hello`'s `features` names `processes` (`processes::FEATURE`)
- **Offered:** `hello`'s `features` also names `process-control` (`processes::CONTROL_FEATURE`) when the harness takes `process-stop` and `process-start`; a client shows Stop and Start only then

An example: isos's install page running here, and a tunnel of `notes` run by another harness.

```json
{"type":"processes","items":[{"name":"install-page","title":"FXIsoscope install page","microspace":"apps/isos","state":"running","pid":4711,"log":"/home/me/.local/state/fx-agents/macroharness/processes/fx-agents-0123456789abcdef/apps-isos-install-page.log"},{"name":"tunnel","microspace":"notes","state":"elsewhere","log":"/home/me/.local/state/fx-agents/macroharness/processes/fx-agents-0123456789abcdef/notes-tunnel.log"}]}
```

- the example is a test (`processes::tests`): the doc must hold this line as written


## Workers

mitp 7.15.0 (`microprotocol::worker`; the suite's design `2026-12-01-only-shells-are-workers-design.md`): only shells are workers.

- **A shell** carries its worker id in `ShellInfo.worker` and its `status` ([Folder sessions: shells](#folder-sessions-shells)); the output ticks name it by that id ([Output ticks](#output-ticks))
- **Nothing else is a worker:** MICA's `worker` lines go to no watcher and are not held; summaries carry no `workers`; no `harness-workers` goes to the clients
- **The harness's own jobs** (the tmp sweep, the audit trim, the Reports age-out) are audit `chore` entries ([The audit session](#the-audit-session))
- **No index:** the `workers/` folder an older harness kept under the user-state folder is removed as the harness starts
- **The `harness` line** to MICA offers `place` (`HARNESS_FEATURE_PLACE`), `emergency` (`HARNESS_FEATURE_EMERGENCY`) and, to a folder agent's, `pacing` (`HARNESS_FEATURE_PACING`); no longer `workers` or `worker-approval`
- **Harness-only lines:** a watcher's `input` of a type only the harness sends MICA (`harness`, `editors`, `urgent-mail`, `place`, `pacing-answer`, `harness-event`, `mcp-token`) is refused with an `error` ("the harness's own") and never reaches MICA


## Place

mitp 6.14.0 (`microprotocol::place`): where the human is, from his iPhone, given to the agents as a `[place: ...]` line. It is kept in memory only, never written to stderr; the audit log names the device, never the place.

- **The source** is one device, set by the local client: `{"type":"place-source","req","device"}` (or `share`'s `place_source`); the reply echoes it, `{"type":"place-source","req","device"}`; setting or clearing it withdraws the place held as `off`
- **`share` sets the source too:** a `share` without `place_source` clears it, withdrawing the place, so FXMacroscope passes it on every `share`
- **A report:** `{"type":"place","req","device","device_name","place"}` from a remote client; taken only from the source, checked with `Place::valid`, and replied `{"type":"place-set","req"}`; `place` `null` withdraws it as `off`; a fix already over an hour old is refused (`error`, no `reason`), never held or given to the agents
- **Refused** (`error` with `reason`): `local-client` (the local client has no place of its own), `no-source` (none is set: the local clients are sent `{"type":"place-offered","device","device_name"}` first, once per device per source setting, so a phone that keeps reporting is offered once; never audited, as there is no source to refuse it), `not-the-source` (another device; audited once per device per source setting)
- **To the clients:** `{"type":"place-changed","place","why"}` to the local client and the source's clients, on every change, and to the local client on connect; `place` `null` with `why` (`stale`, `off`) when it is withdrawn; the source's client that reconnects is not told on connect, so it learns the place held only at the next change
- **Stale:** a fix is withdrawn as `stale` an hour after it was taken (`at`)
- **To the agents:** the place line goes only to an agent's MICA (attached to a file or not) whose `hello` names `place`: the held place as that `hello` arrives, then on every change; an older MICA gets none (it can't read the line, and would print it to its stderr, which every watcher sees)
- **Audited** (`place` kind): `shared`, `changed` (a new locality or time zone), `withdrawn`, `refused`, by device


## Output ticks

A cheap "something was written" signal, for a client that shows activity without watching every session.

- **Opt-in:** `{"type":"watch-output-ticks","req"}` from any client, answered `{"type":"watching-output-ticks","req"}`; a second ask is answered the same
- **How long it lasts:** as long as the client id, a resumed stream included; a new `hello` is a new client, which asks again
- **The tick:** `{"type":"output-ticks","sessions":["s1","s4"],"workers":["20261201130000-aaa1"]}`, to each client that asked, and to no other
- **What it names:** the agent sessions (a folder's, or a file's viewer or editor) whose MICA wrote a line since the last tick, still running when it goes; history lines (`history-begin`, `history`, `history-done`) don't count
- **`workers`** (mitp 7.13.0): the shells that wrote output since the last tick, by worker id; left out when there are none
  - **only output that shows counts** (042156): a printable byte or a line break outside the escape sequences; control-only output (the toolbox's marks, cursor and colour sequences, a bell) is still sent to the watchers but ticks no worker, so it doesn't spin a shell's cog
- **How often:** at most once a second (`Settings::output_ticks`); the first line after a quiet spell starts the second, and the tick goes at its end
- **Never empty:** a tick may name no session (`sessions` is then `[]`), but never goes with both lists empty
- **Not kept:** a tick is not numbered or kept for a resume ([Over the network](#over-the-network)); a dropped client misses the ticks of the drop


## MCP sign-ins

mitp 8.11.0: the tokens of OAuth MCP servers, for the agents' MICAs. The design is the suite's design `2026-12-03-mcp-client-oauth-design.md`.

- **The stdio client alone:** FXMacroscope's own connection (stdin and stdout) signs in; no other client sees these lines, local or remote
- **The key:** a server's canonical URL: trimmed, no trailing `/`, its scheme and host in lower case; two agents naming one server differently share its key
- **MICA asks:** its `mcp-token-wanted`, `mcp-login` and `mcp-logout` lines are the harness's, never passed to the watchers as `event`s
- **To the stdio client:**
  - `{"type":"mcp-token-wanted","key","server","url","oauth","reason","scope"}`: a token is wanted; `oauth` is MICA's `McpOauthWire`, `reason` is `startup`, `unauthorized`, `insufficient_scope` or `unknown`, `scope` left out when none
  - `{"type":"mcp-login-asked","key","server"}` and `{"type":"mcp-logout-asked","key","server"}`: an agent's `/mcp login` or `/mcp logout`
  - a login or logout for a server the session never asked a token for is dropped
- **The answer:** `{"type":"mcp-token","req","key","authorization","state"}` from the stdio client, with no reply; `authorization` `null` when there is none, and `state` `ok`, `needs_sign_in`, `refreshing` or `needs_fxmacroscope`
  - **Refused** (`error`) from any other client: "only the stdio client can send an mcp-token"
  - **Kept:** the latest per key, in memory only
  - **Passed on:** as MICA's `mcp-token` line, to every agent session that asked for that key, under its own server name; and again at every change
- **A later asker:** a `startup` want for a key already kept is answered at once, with no line to the stdio client; any other reason goes to the stdio client whatever is kept
- **No stdio client** (headless): a want, login or logout is answered `{"type":"mcp-token","server","authorization":null,"state":"needs_fxmacroscope"}`
- **A session that ends** is no longer an asker
- **Never logged:** the token is a `Secret`, whose debug form shows its size only; nothing writes it to stderr or the audit log


## Over the network

When macroscope shares the window, the harness listens for remote clients (isoscope) and serves them the same protocol, carried over HTTP. A remote client is a client like any other: it lists, starts, attaches, detaches, stops and sends input, for every kind, under the same rules. Only `share` and `unshare` are the local client's alone.

**What runs on the host is the local client's alone:** a share token must not give a host shell, so a remote client is refused (`error`, "a remote client can't ...") when it:

- starts a `terminal` session (a login shell on the host), or types into one (`input`); it may still watch one and resize it; agents, viewers and editors it may start
- opens the unsandboxed shell (`shell-open` with `sandboxed` false)
- types into shell `!` (`shell-input`), or sends or queues a `$` or `$$` line with `shell` `!`; a remote client's line never runs in `!`, whatever a later line chooses; it may still watch `!`, take control of it and resize it, and type into the sandboxed shells

**Sharing** (local client only):

- `{"type":"share","port":8123,"token":"..."}`: listen on every interface (IPv6 and IPv4, so the LAN and Tailscale both reach it), on `port`, or with no `port` on a free one the system picks; the reply `shared` gives the port actually bound. Macroscope saves it and passes it back next time, so a phone's pairing stays valid. Every remote request must carry `token` (macroscope keeps it in the Keychain; the harness keeps nothing on disk)
- `share` while shared, with no `port` or the same one: the token is replaced; with another port it is refused (`unshare` first)
- `{"type":"unshare"}`: stop listening; every remote client is dropped at once (its streams end, and it detaches from everything, so a session only remote clients watched ends: `last-watcher-left`, unless it is a standing or kept-awake agent, which runs on); sessions with a local watcher carry on
- The listener stops with the harness

**HTTP:** plain HTTP/1.1 (TLS is for later); request bodies need a `Content-Length`; a connection is kept alive between requests unless the client asks otherwise.

| Request                               | Body        | Response                                                                          |
| ------------------------------------- | ----------- | --------------------------------------------------------------------------------- |
| `GET /v1/stream`                      | none        | a new client's stream                                                             |
| `GET /v1/stream?client=ID&received=N` | none        | client `ID`'s stream again, after a drop (or a new client's); `received` optional |
| `POST /v1/request?client=ID`          | one request | `200` and its reply; `204` for an `input` that went through                       |
| `DELETE /v1/stream?client=ID`         | none        | `204`: the client leaves cleanly, detaching from everything                       |

- **The token:** every request to `/v1/stream` or `/v1/request` carries `Authorization: Bearer TOKEN`; a missing or wrong one gets `401`, compared in constant time
- **Any other path** gets `404` before the token is checked (since 1.153.0), with no refusal counted or audited, so a client's tokenless reach check (FXIsoscope's `GET /`) never raises an alert
- **Token before body** (item 204960): the token and path are checked on the head alone, so a `401` or `404` comes before any body is read, and closes the connection
  - a client that sends `Expect: 100-continue` gets `100 Continue` only once its token passes
- **Deadlines:** a head must arrive in full within 10 s of the connection's accept (on a kept-alive connection, of its first byte), and a body within 30 s of its head; past either, the connection closes with no reply
- **Caps on connections:** at most 64 at once, 32 of them not yet past the token check, and 8 such from one address (an IPv6 address counts by its /64); a connection over a cap is closed at once, with no reply
- **The stream:** a long-lived `200` response, `Content-Type: application/jsonl`, chunked: JSON lines, each sent as it happens. The first is `{"type":"client","client":7,"resumed":false}`, the client's id, which its requests name; then `hello`, and from then on everything the harness sends this client except the replies to its requests: the broadcasts, and its sessions' events, diagnostics and catch-ups. A blank line every 15 s keeps a quiet stream alive (skip blank lines)
- **A request:** the body is one request object, exactly as over stdio; the response is its reply, with the request's own `req` (or none). `input` has no reply when it goes through: `204`, with no body; a refused one gets `200` and its `error`. A reply goes in the response only, never down the stream, so a client that attaches may see the catch-up on its stream before the `attached` reply arrives
- **A dropped stream** is a silent drop: the grace period starts at once (the harness reads the stream's connection to notice it closing). `GET /v1/stream?client=ID` within it brings the client back, and the first line says `"resumed":true` and how it catches up. After the period (or once the client counts as gone sooner, past the bound on lost clients), or for an unknown id, it is a new client (`"resumed":false`, a new id). A newer stream for a client replaces an older one, which ends
- **Resuming from the log:** the harness keeps the lines it puts on each client's stream, numbered, during a drop too, up to 4 MiB of them (the oldest go first), but never an `output-ticks`. A client counts the lines it has had on its streams, every one but blank lines, `client`, `hello` and `output-ticks`, from its first stream on (a new client id starts again from 0), and comes back with `GET /v1/stream?client=ID&received=N`:
  - the harness has every line from `N` on: `{"type":"client","client":7,"resumed":true,"caught_up":"queued"}`, then `hello` again, then the lines from `N` on, in order, and nothing else: no `attached`, no catch-up, no replay. They count as ever
  - it doesn't (they've gone past the bound, or `N` is more than it sent), or no `received` is given: `{"type":"client","client":7,"resumed":true,"caught_up":"replay"}`, then `attached` and the catch-up for each session it watches, as above (no `hello`), then every standing `mail-waiting` (the client drops the marks it had); these count too
  - `received` that isn't a count gets `400`. The count, not the moment of the drop, says where to start: lines written to a connection that was already dead (a phone suspended before the harness notices) are lost unnoticed, and are resent
- **Requests need an open stream:** a request for a client whose stream is closed, or that is gone, gets `409`; open the stream first
- **Other statuses**, each with an `error` line as the body: `400` (not one request object, or no `client`), `404` (an unknown path), `405` (a wrong method), `411` (a body without `Content-Length`), `413` (a body over 8 MiB), `431` (a head over 64 KiB), `503` (the client went while its request waited), `504` (no reply within 10 s, 10 minutes for a start-or-join kind, or 195 s for a `queue-start`)


## An example

A client starts an agent session, a second client joins, and the first answers the prompt:

```text
→ A  {"type":"start","req":"1","kind":"agent","location":"ms"}
← A  {"type":"started","req":"1","session":"s1","kind":"agent","location":"ms","pid":4242}
← AB {"type":"session-started","session":"s1","kind":"agent","location":"ms","summary":{}}
← A  {"type":"event","session":"s1","payload":{"type":"hello","protocol":2,"version":"1.69.0","features":["replay-requests","live-entries"]}}
← A  ... the start's replay, history-begin (reason start) to history-done ...
← A  {"type":"event","session":"s1","payload":{"type":"prompt","percent":3,"marker":"","time":"t","provider":"p","conversation":"t"}}
→ B  {"type":"attach","req":"2","session":"s1"}
← B  {"type":"attached","req":"2","session":"s1","kind":"agent","location":"ms"}
← B  ... the last values: hello, provider-changed, conversation-changed, cwd-changed, agent-progress, title ...
   (the harness sends MICA {"type":"replay","tag":"maha-1"})
← B  {"type":"event","session":"s1","payload":{"type":"history-begin","conversation":"2026-11-07-101010+1100","reason":"request"}}
← B  ... its replay, to history-done ...
← B  {"type":"event","session":"s1","payload":{"type":"prompt","percent":3,"marker":"","time":"t","provider":"p","conversation":"t"}}
→ A  {"type":"input","session":"s1","payload":{"type":"line","text":"hello"}}
← AB {"type":"gate-resolved","session":"s1","gate":"prompt"}
← AB {"type":"event","session":"s1","payload":{"type":"entry","entry":{"kind":"user","seq":7,"at":"2026-11-07T22:10:00+11:00","text":"hello"}}}
← AB {"type":"event","session":"s1","payload":{"type":"title","activity":"working"}}
← AB {"type":"session-updated","session":"s1","summary":{"state":"working","activity":"working","title":"tabs"}}
```


## Compacting before a cold event

An install or restart that loads a new prompt prefix or tool list makes every agent write its whole context to the cache again. A client asks the harness to have the agents compact first, while their caches are warm (mitp 8.35.0, `docs/prepare-cold.md` there; the design is arch's `2026-12-11-133819-compact-before-cold-events-design.md`). A client offers it only when `hello`'s `features` name `prepare-cold`.

- **Client to harness:** `{"type":"prepare-cold"}`, no fields; a `req` a client adds is read and ignored (the answer carries none). Only a client's line is acted on: an agent's own `prepare-cold` is passed on as any unknown line, and asks nothing
- **The harness asks:**
  - it runs the installed `fx-microharness --prompt-hashes` once, reading `system` and `tools` hashes from its lines (`name: hash`); when that fails no agent is asked, and the client gets a `prepare-cold-answer` with `failed` 1, `not_asked` the live agents and the rest 0, never a bare `error` (092008: a client waits for the answer)
  - it sends `prepare-cold` with those `hashes` to every live agent whose MICA's `hello` offers `prepare-cold`
  - at most 8 are asked at once (`cold_at_once`): the next is asked as one answers (`compacted`, `skipped` or `failed`); one that says `compacting` keeps its place until it ends
  - a MICA's `prepare-cold-result` is the harness's: it is taken out of the stream and reaches no client
  - an agent that ends while asked counts as failed; one not yet asked, as no longer to be
- **Harness to every client:** `{"type":"prepare-cold-progress","done":2,"total":5}`: "compacting 2 of 5", on the start and as each agent answers
- **Harness to each client that asked:** `{"type":"prepare-cold-answer","compacted":3,"skipped":{"same-prefix":1,"small":1},"failed":1,"going":2,"not_asked":1}`
  - `skipped` counts by MICA's reason (`same-prefix`, `cold`, `small`, `limited`; `unspecified` if it gave none), left out when empty
  - `failed`, `going` and `not_asked` are left out when 0
  - `going` counts the agents still compacting, and those not yet asked, when the wait ended; `not_asked` the agents whose MICA doesn't offer `prepare-cold`
  - it comes when every agent has answered, or after 5 minutes (`cold_wait`)
- **A second request** while one runs joins it: it gets the progress so far, and the answer
- **Logged and audited:** one `info` log line with the counts, and a `harness` audit entry, `event: prepare-cold`, with the same counts
