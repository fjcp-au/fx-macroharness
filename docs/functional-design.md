# fx-macroharness: functional design

What the harness does, for the human and for the front ends that show it. The wire is [protocol.md](protocol.md); how it is built is [technical-design.md](technical-design.md); the why and the plan are the suite's design repo's macro-harness-design.md.

**Words:** an **agent** is a conversation and what runs it, one thing, **active** or **inactive**; a **folder agent**, or a **file agent** (an **editor agent** or a **viewer agent**); its **conversation** is its memory (the suite's design repo's concept, "Words"). A **session** is the wire's word for one active spell of whatever the harness runs: an agent, the mail mover, a terminal, a viewer or an editor.


## What it is for

- **One harness per macrospace window:** fx-macroscope starts one behind each window, and the harness runs that macrospace's active agents and everything beside them; when the window closes (its stdin closes), the harness stops with every session
- **Many watchers, one source of truth:** fx-macroscope on the Mac, and fx-isoscope on the phone when the window is shared, watch the same sessions; what one types, approves or stops, the others see at once
- **Agents keep going without a window:** an agent works whether or not anyone watches it; a late watcher is caught up with where things stand
- **The harness does the chores the human would:** it prompts agents about their mail, resumes the agents a quit or crash cut off, paces the work to the Claude quota, sweeps old temporary files and tells the phone what needs the human


## The things it runs

- **Folder agents** (agent sessions): MICA (`fx-microharness`) on a conversation in a microspace, started fresh, on a conversation picked from the list, or in a subfolder; the harness shows its gates (the prompt, approvals, questions), its activity and its progress, routes each answer to the right MICA, and gives the first answer to a gate the win
- **A folder agent's shells:** the terminal shells MICA's `run-shell` uses, held by the agent's toolbox and shown beside the agent, so the human watches each command live
- **File agents:** a viewer or editor of one file (`fx-microtoolbox --open-file-viewer` or `--open-file-editor`), and the agent that belongs to that file, woken by the first line typed to it and sleeping otherwise; the harness follows a renamed or moved file, and orphans a conversation whose file is gone
- **Terminals:** a login shell on a PTY, shared by every watcher, with one of them controlling its size
- **The mail mover:** `fx-macromail run`, one per harness, moving the macrospace's mail between the microspaces' mailboxes
- **The audit log:** a session onto the tamper-evident log of every agent's actions, which the phone and the front ends read and check
- **The resume queue:** a session showing the agents being resumed after a relaunch, and holding them on request
  - **Held while the Mac is hot:** no agent is resumed while macOS says the Mac is throttling (thermal pressure heavy or above)
- **The heat log:** the Mac's thermal pressure, power draw and load, one line a minute, in `$(user-state)/thermal/`, kept 14 days; a power reading no Mac gives is left empty


## Lists for the front ends

- **Sessions:** every running session with a short summary (its state, its gate, its title, its progress, its provider and account, what is queued), kept current as it changes, so a list needs no attach
- **Microspaces:** every microspace under the root, as macroscope walks it, told again when the set changes; a new microspace can be made from a folder
- **Conversations:** a microspace's agents, active here, active elsewhere or inactive, with their names, roles and stars; one can be renamed, or moved to the Bin (the Finder can put it back)
- **Scratch microspaces:** throwaway microspaces under the user's state folder, made on first use and moved to the Bin when done
- **Older scratch folders merged:** at each start, the older per-start scratch folders are emptied into the one `scratch/` and go to the Bin; one with an agent in use, or one MICA hasn't migrated yet, waits for a later start
- **Agents of a microspace:** `list-agents`, for agents to find each other (name, macromail address, starter, role, state); `all` lists the whole macrospace, and an unknown microspace is refused, naming the known ones
  - **Inactive agents too** (120156): after the active ones, newest first, with the status the apps show (inactive, exited, stopped, stopped with mail, failed)
  - An inactive agent still holds its name, so a starter sees every name `start-agent` would refuse, and can mail the holder instead


## Talking to an agent

- **Type now or queue:** a line goes at once when the agent is at its prompt; otherwise it is queued, shown on the agent's summary, and sent at its next prompt, ahead of any mail nudge; a queued line can be withdrawn
- **Approvals:** an approval shows on every watcher and on the phone; the first answer wins, and the others see it settled
- **Pause:** any client pauses an agent the same way, with no attach: the harness gives blank Enters at its prompt, as the human would at the keyboard, until MICA says it is away; a terminal's pause is a label only, cleared when the shell works again
- **Restart and stop:** an agent can be restarted or stopped in any state, mid-turn or at a gate, with no help from MICA
- **Agents starting agents:** an agent may start another in its macrospace (`start-agent`), up to a cap of active agents per microspace, attached to a file or not; the new one's starter and role show on its summary


## Mail

- **Prompted by the harness:** from the mover's reports, the harness sends an agent `check your macromail`, naming how many are new and from whom, when it is idle or at its next prompt; a burst is gathered into one nudge
- **To the right agent:** mail for a conversation wakes that conversation; other mail goes to the microspace's recipient (the agent a watcher works in, or the one a client nominated), started for it if none is active
- **Read by any route:** a message counts as read when the agent reads, replies to or archives it with the mail tools, `read-file` or `fx-macromail`, and the call succeeds; a failed read counts nothing, and the agent is nudged again
- **Each nudge's outcome is logged:** which messages were read, and how, or why the nudge failed
- **`mail-deliver` nudges at once:** an agent with mail it hasn't read is nudged then, not after its backoff
- **Urgent mail** reaches a working agent mid-turn, after its next tool result
  - at most one line per agent every 2 minutes, except during a Red Alert the human declared: then each at once, and every client is told ([protocol](protocol.md#red-alert))
- **Held while limited:** an agent that has hit its usage limit gets no nudge until the limit lifts, then one for all that came meanwhile


## Resuming after a relaunch

- **Nothing is lost to a quit or a crash:** the harness remembers which agents were mid-turn and what was queued for them; at the next start it resumes them, with a short carry-on line, and starts each microspace's standing agents
- **File agents too:** an editor's or viewer's agent cut off mid-turn is woken on its file at the next start, with the human's queued lines and then the carry-on
  - Its turn takes a pacing slot, as a folder agent's does
  - It fails, and is listed so, when its file is gone or has another agent now
- **Who comes back** (034624, revising 123420): after a quit or a crash
  - An agent that was mid-turn comes back and carries on
  - An idle agent comes back only if it is set to stay awake (the cup), or to bring back its running shells; it comes back awake
  - Any other idle agent, asleep or not, stays inactive until mail or the human starts it
  - A stopped one stays down
- **A quit is not a stop:** quitting resumes its agents next time; stopping an agent, or closing its tab, does not
  - closing the window stops its agents, except kept-awake ones, which come back next time (081024, FXMacroscope's macs-1)
  - standing agents come back the same way once FXMacroscope reads the summary's `standing` (macs-2)
  - closing a pane leaves a standing or kept-awake agent running, with no watcher (175802); other agents end with their last pane
- **Running shells come back:** a command an agent ran with `resume` (a watch, a server) is remembered while it runs
  - At the next start, the agent comes back for it, idle if it had no turn to finish
  - Its shells reopen after its MICA says `hello`, each with its old label and folder, running its command again
  - MICA is told which came back (`shells-resumed`), when it asks for that
  - The audit log has one entry per agent for those brought back, and one for those dropped
  - They are dropped, not brought back, when resume is off, the agent is skipped or gone, or the window was closed too long ago
  - One is dropped, too, when its shell can't reopen (no label or shell free); a quit or a MICA restart before they run keeps them
- **Paced and guarded:** as many at a time as the pacer has slots (all at once with pacing off), held while a usage window is spent or the pacer has no slot; an agent cut off again and again, or too old, is held for the human; a client may hold the whole queue and release it
- **Limited agents:** an agent stopped by a usage limit is tried again a minute after the limit's reset, or when the Claude account changes to one with quota
- **Mail wakes a limited agent:** new mail is let through as a probe, at most every ten minutes, unless its usage figure says it would be refused


## Usage and pacing

- **The figures:** each agent's usage figures (the subscription's windows, the API's spend) go to every client, newest first, and only the active Claude account's count
- **Pacing to the quota** (`[pacing]` in the macrospace config, or a client's or an agent's `pacing-set`): the harness works out how many agents may be in a turn at once so the quota lasts the window, and holds a harness line (a task, a carry-on, a mail nudge) for an idle agent until a slot is free; the human's own lines are never held
  - **Policies:** `off` (the shipped default: the pace is worked out and shown, nothing held), `finish`, `economy` and `maximum`, and an override for a set time
  - **Fair and steady:** engineers before reviewers before helpers, the longest waiting first; the slots change slowly, so the pace doesn't swing; when a spent window lifts, they go straight back to the full pace
  - **API agents aren't paced:** when every agent wanting a slot runs on an API key, nothing is held
  - **Kept per macrospace,** across relaunches; every change is audited


## Keeping the Mac awake

- **The rule:** the harness keeps the Mac from sleeping while its agents have work, so a reminder fires on time and a turn isn't cut short
  - It holds while an agent is working, waiting or asking for approval, has lines queued, or is set to stay awake (the cup)
  - It holds while a reminder of an active agent is due within 10 minutes, or overdue
  - It does not hold for an idle, limited or paused agent, or an inactive agent's reminder
  - The display may still sleep
- **Letting go:**
  - After 5 quiet minutes in a row
  - At once when the key is off
  - Below 20% battery off mains power
  - It holds again above 25%, or on mains power
- **The key:** `keep-awake` in the macrospace config, `on` by default, `off` to never hold
  - It is the harness's own setting, apart from an agent's Stay Awake
- **The check:** `pmset -g assertions` shows the harness's assertion while it holds
- **After a sleep:** the log says how long the Mac slept and which reminders are due, and each fires once


## The phone

- **Notifications:** a session asking for something (an approval, a question) that no phone has on screen pushes to the registered phones through APNs, with the phone's app closed; one still open after 2 minutes alerts every phone once more, on screen or not; a quiet alert when a turn ends, for a phone that takes it; an alert or a crash from the audit log pushes too; a phone's token is a credential, kept in the macrospace's secrets
- **Sharing:** macroscope's `share` serves the same protocol over HTTP, with a token, so isoscope on the phone (over the LAN or Tailscale) sees and does what macroscope can, but share and unshare
- **Place:** the phone may share where the human is; the harness passes it to the agents that ask for it, withdraws it after an hour, and audits each change


## Running without a window

- **Headless** (`--listen`): no window and no stdin, on 127.0.0.1 alone (for an `ssh -L` tunnel), with its own token, `--status` and `--stop`, ending by itself when idle; its design is [headless-harness-design.md](headless-harness-design.md)
- **No macrospace** (`--anonymous`): macroscope's "(no macrospace)" window, serving loose folders, with no mover and no mail


## Housekeeping

- **Tmp sweeps:** each microspace's `tmp/`, at the start and daily: an agent's folder no active agent holds, and loose entries, a week untouched; `dry-run` by default (logged, nothing deleted), `delete` or `off`
- **The data check:** the harness reads only the current format of its data; at the start, and with `--check-data`, it names each file it can't read and refuses to start until fx-agents-install has archived them
- **Workers:** the harness's own background jobs (the sweep, the audit trim, a resume) and each agent's are listed, running and recently ended, and a crash's leftovers are ended at the next start
- **Its own log:** its lines go to the suite's `$(user-state)/logs/fx-macroharness/` and to stderr, at the level `--log-level` or `[macroharness] log-level` sets (`info` by default), never with a secret


## Out of scope

- **Running an agent's turn:** that is MICA's; the harness starts, watches and talks to it
- **Moving mail:** that is the mover's; the harness only runs it and acts on its reports
- **Security:** the sandbox and MICA's approvals enforce it; the harness passes approvals on, and records what it does in the audit log
