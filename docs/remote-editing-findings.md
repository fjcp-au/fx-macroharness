# Remote editing: findings

What it would take to edit a file on another host in an editor session, found by reading the code (maha, mito, mitp, macs, isos and the design docs); nothing was run, built or tried on a real remote host. Asked for by arch (backlog item 20261026204056, remote file editing); arch designs it from this.

- **Written:** 2026-11-19, against maha v1.108.0, fx-microprotocol v4.8.0, and the macs, scopekit, mito and miha checkouts as they stand
- **Read-only:** no code, test, build, version or release came of it
- **Marked as such:** what I read in code is stated flat; what I infer is marked "inferred"; what I did not look at is under "Not checked"


## Decision (arch, 2026-11-19)

- **The route is option B:** a lasting far harness, reached over an `ssh -L` tunnel and the HTTP client protocol; not stdio over ssh (option A)
- **Why:** an agent turn must survive a dropped link, and this reuses what the phone already has (the resume log and the watcher grace)
- **The far host is a Mac only, for now** (mito's editor and viewer need macOS)
- **The design of the far harness** is in [headless-harness-design.md](headless-harness-design.md); the "path" below was written before this decision and still lists both options


## Verdict

- **Arch's hunch holds for the harness and the editor wire:** the harness runs everything it spawns on its own host, and the editor session is a process the harness spawns and relays; run the harness on the far host and its editor process reads and writes the far file. Nothing in maha or mitp has to change for that
- **The gap is macs:** a window's harness is always started locally, for a local folder, and every editor entry point takes a local file `URL`; the ssh plumbing macs still has (retired from the UI in v1.29.0) starts MICA and shells directly, never a harness
- **The one hard limit is mito's:** the editor process (and the viewer) needs macOS on the far host: it runs under `sandbox-exec` and watches with kqueue. A Linux host cannot run it today
- **The one design risk is the link's lifetime:** over plain ssh stdio, the harness lives as long as the ssh connection; a drop ends it, and every session on it, MICA conversations included


## How a remote microspace is reached today

- **A window is one macrospace, on this Mac:** macs starts one `fx-macroharness` per window (`WindowHarness`, over `HarnessProcess`'s stdin and stdout) for the window's root folder, or an anonymous one for a list of local folders; a window for another root replaces it. The harness knows no ssh, and no remote host: `docs/protocol.md` and `docs/technical-design.md` here have none
- **A remote microspace is outside that path.** `MicroSpace.Location` is `local(URL)` or `remote(SSHHost, path:)`; for a remote one `url` is nil, so `harnessChannel`, `openEditor`, `canOpenEditor` and the viewer path all decline it (they need `microspace.url` and the harness's `location(of:)`)
- **What a remote microspace gets instead is the direct path:** `LaunchCommand.remote(...)` runs `/usr/bin/ssh` (`-tt` for a terminal, `-T -o BatchMode=yes` for MICA) with `ServerAliveInterval=30` and `ServerAliveCountMax=4` and the host's own connection options, `-- destination "cd 'path' && exec env FX_MACS_CLIENT_HOST=... \"$SHELL\" -l -i -c 'exec fx-microharness \"$1\"' sh <conv>"`. So the far host runs MICA (`fx-microharness`) itself, with its tty carried by ssh; macs speaks to it directly, with no harness between
- **Files and folders go by one-off ssh and scp:** `RemoteDirectory` lists one folder per `ssh` exec (`ConnectTimeout=10`), `SCPBridge` copies, `RemoteCwdShim` follows the cwd. No `ControlMaster` or `ControlPath` is set anywhere, so each of these is a full ssh handshake
- **The UI is retired:** since macs v1.29.0 hosts are gone from the UI, `~/.ssh/config` import is out for good, and no credentials are stored (macs's functional design says remote macrospaces' return is deferred). The model and plumbing remain
- **The designs agree on the target:** the macro-harness design says the likely remote shape is `ssh host fx-macroharness` over the same stdio, so the harness never deals with ssh; remote file editing is deferred in the macro-harness, macrospace and editor-session designs to restructuring 9b and this backlog item

The session kinds, over the direct path that exists and over a remote harness that does not yet:

| Kind                         | Direct ssh path today                | Through a remote harness (inferred, from the code)                            |
| ---------------------------- | ------------------------------------ | ----------------------------------------------------------------------------- |
| conversation (agent)         | works: MICA over ssh, no harness     | works: the harness spawns MICA on the far host                                |
| shell (terminal)             | works: a tty over ssh                | works: the harness spawns the shell on the far host, in a pty                 |
| file viewer                  | no: no harness, so no viewer process | works if the far host is macOS (toolbox's kqueue and `sandbox-exec`)          |
| file editor                  | no: as the viewer                    | as the viewer                                                                 |
| mover, audit                 | not applicable                       | the mover would run for the far macrospace; mail is then the far macrospace's |
| file agent (file's own chat) | no                                   | works: the harness starts MICA in file mode on the far host                   |


## Would an editor session on a remote file work end to end

In principle yes, because every step runs on the far host: the front end only ever sees frames. Walking the steps:

- **Opening:**
  - `start` with `kind` `editor`, a `location` and a microspace-relative `path` (never an absolute path: `viewer::file` refuses one). The harness resolves it under its own root (or, anonymous, its listed folders), refuses a path that climbs out, canonicalises the folder, and spawns `fx-microtoolbox --open-file-editor PATH --microspace ROOT` in the microspace
  - the editor process loads the far host's `[toolbox]` rules chain (so the far microspace's own rules decide read-only or not), reads the file, and sends state and content in chunks of up to 1 MiB; the cap is 5 MiB
  - one editor per file per harness; a second start joins it (`attached`); the harness keeps no copy, so a late watcher sends `editor-refresh`
- **Saves:**
  - the writer's `editor-save` and the process's autosave (1 second after the last edit) are written on the far host: a temporary file beside the target (mode 0600, then the original's permissions set on it), `sync_all`, then `rename` over the target; or in place when the rules don't let it write the folder
  - **Kept:** permissions, line ends, BOM, final newline. **Not kept:** owner and group, hard links (a rename makes a new inode); inferred from the code, not tried
  - no network filesystem is in the picture (the process runs where the disk is), so none of the rename, watch and fsync worries of sshfs or NFS apply; that is a reason to prefer a remote process over mounting the folder
  - the link carries only frames: a save is a small `editor-saved`, and the file's bytes never cross it after the first content
- **A MICA agent editing the same file at the same time:**
  - the protocol's refresh and merge are all on the far host too: the process watches the file's folder (kqueue), tells its own saves from others' by SHA-256, and takes in a change from elsewhere as `editor-changes` with `origin` `disk` when nothing waits, or enters `merging` (with `editor-merge`) when edits wait; resolution is the front end's `editor-resolve`
  - a file's own conversation (a file agent) edits through the editor itself (`origin` `conversation`, never racing unsaved typing); any other MICA's `write-file` or `edit-file` lands as a change from disk
  - nothing in this depends on where the front end is; only the latency of the merge dialog does
- **The lock:**
  - **The editor has no lock of its own.** There is no flock or lock file on the file; consistency is the revision numbers, the SHA-256 on every save and the one writer per editor session. Two editors on one file (two harnesses, say a local one and a remote one) fall back on the merge: each sees the other's save as a change from elsewhere
  - **The conversation lock is MICA's `mica.lock`,** per conversation, in the microspace's `convos/`. The harness only probes it (`held-elsewhere`, rechecked every few seconds; `active_elsewhere`; `in-use` on delete) and never takes it. On a far microspace it lives on the far disk and is held by the far MICA, so a remote harness's MICA and a direct ssh MICA on the same conversation exclude each other as two local ones do; this works unchanged
  - **The writer role** is per editor session in one harness; a take-over saves first and then moves the role. Unchanged over a link
- **The link dropping, while typing:**
  - the front end's unconfirmed edits (the writer checks each off when its echo comes back as `editor-changes`) are lost to the process when the link is down. Over stdio the far harness stops with its stdin (below), the process saves what waits on its input closing, and a new harness reopens remembered editors with no writer until a watcher attaches; the old unconfirmed edits then have a stale `base_rev` and come back as `editor-edit-refused`. So no corruption, and at worst the last second of typing is not applied (inferred; not run)


## What is missing, repo by repo, smallest first

- **mitp (fx-microprotocol): nothing for the editor wire.** The editor, viewer and file-session frames carry microspace-relative paths, never absolute ones. Worth checking (not done): whether any frame carries a time that assumes the front end's time zone: `modified` comes from the far host's clock and local time zone (mito's `LocalTime`)
- **mito (fx-microtoolbox): nothing, if the far host is a Mac.** If a far host may be Linux, it is a real port, not a change:
  - `editor.rs` and `session.rs` run the child under `/usr/bin/sandbox-exec -p <profile>` (a seatbelt profile compiled from the `[toolbox]` rules, "the profile allows no network and no write but those two paths")
  - `viewer/watch.rs` is kqueue (`libc::kqueue`, `NOTE_*` vnode events) with a one-second poll when the watches don't cover everything
  - a Linux version needs inotify (or the poll alone) and a sandbox of equal strength (Landlock, or bubblewrap), plus the rules compiler. The same toolbox runs MICA's tools, so MICA itself is likely macOS-only today (inferred; not checked in miha)
- **maha (this repo): nothing for the stdio route.** The pieces are there:
  - `--root DIR` or `--anonymous --folder DIR` set what the far harness serves; an anonymous harness serves ad hoc folders with no macrospace, which suits "just this far folder"
  - `--mica`, `--toolbox` and `--shell` take absolute programs, which is how to start it where `~/.cargo/bin` isn't on the non-interactive ssh `PATH`
  - `hello` carries `host`, `root` and the `kinds` list; `microspaces`, `list-folders`, `make-microspace` and `list-dir` (browse) let a client that cannot read the far disk find the far microspaces, folders and files, so macs needs no ssh listing per folder
  - **For a link that can drop (the lifetime risk, below), one flag is missing:** a harness that stays up with no stdio client and shares over HTTP from the start (`--listen` or similar, with a token), because `share` and `unshare` are the local client's alone and the harness stops when its stdin closes. Only needed for the resumable route
- **isos (fx-isoscope): nothing needed, and no route.** Isoscope runs no ssh, terminal or MICA of its own; it reaches a Mac's harness over HTTP (a token, `GET /v1/stream`, `POST /v1/request`, 4 MiB resume log) and the phone has no editor yet ("the phone keeps the viewer for now"). A remote harness would be seen by isoscope only if macs shared it (`share` is the local client's request), so isos gets remote editing, if ever, by macs sharing a window whose harness is remote
- **macs (fx-macroscope, fx-scopekit): everything.** Smallest first:
  - **a transport for a remote harness:** `HarnessProcess` takes any executable and arguments and speaks stdio, so a `LaunchCommand` of `/usr/bin/ssh -T -o BatchMode=yes <options> -- host "<exec> fx-macroharness --root PATH --mica ... --toolbox ..."` fits mechanically; `HarnessClient.receive(line:)` takes the lines
  - **keep stdout clean:** macs's existing remote command runs the program through `"$SHELL" -l -i -c`, which can print login or interactive rc noise on stdout; the harness client reads stdout as JSON lines, so noise would break it (a risk; I did not check whether the client skips a non-JSON line). Absolute program paths in the harness's flags avoid needing a login shell at all
  - **put hosts back, and a remote macrospace window:** `SSHHost` and the host store exist; the retired UI and a window for a macrospace on a host do not. A window's root is a local `URL` (`harnessRootChanged(to: URL)`, `MicroSpace.url`, `harness.location(of:)`)
  - **the local assumptions in the editor's entry points:** `canOpenEditor(of: URL)` checks `FileManager.default.fileExists`, `openEditor(of:)` and `viewerPlace(of:)` map local URLs to locations, and the microspace walk (`refresh()`) is a local disk walk. For a remote window these become `location`/`path` strings and the harness's `microspaces`, `list-folders` and `list-dir`
  - **opening from the UI:** File › Open for Editing and the Finder service are local-file only; links and an agent's `open-file-editor` already come as paths, so the latter works as soon as the window's harness is the remote one
  - **recovery:** when the link drops, reconnect, start a new far harness (or resume, for the HTTP route), reattach, and reopen remembered editors
  - **ControlMaster:** see Latency


## Latency

- **The editor frames are small and few:** one `editor-edit` per step up, one `editor-changes` back to every watcher (the writer takes it as its confirmation, so a keystroke is a round trip but the writer has already applied it, so typing never waits on it); `editor-selection` as the selection moves; autosave and `editor-saved` about once a second at most while typing. The content crosses once, in chunks, when a watcher joins or after a merge. The merge frames carry whole texts, rarely
- **Typing is not blocked on the link:** the front end applies edits first and queues the unconfirmed ones against `base_rev`; the harness-side frames follow. So a slow link shows as a lagging "saved" mark and a slow merge, not as lag in typing (inferred from the protocol; I did not read the editor view's send path, so I have not seen how it batches keystrokes)
- **The viewer and large files:** a 5 MiB file is sent as up to a handful of 1 MiB chunks, once per open
- **Nothing is chatty in the sense of per-keystroke round trips that block;** a terminal session (the harness's pty frames) is the chatty kind, as over the direct path today, with the same shape
- **`ControlMaster` is not needed for one harness stdio connection:** one ssh process carries all the sessions of the window, multiplexed in the harness protocol, so one handshake per window and per reconnect. It is useful for what stays one-shot: `RemoteDirectory` and `SCPBridge` execs (a handshake each today) and a faster reconnect; and a direct per-pane ssh, if the direct path stays. With the harness doing the listing (`list-dir`), most of those execs go away
- **What is not measured:** real round-trip times; nothing was tried on a real host, by instruction


## Other things in the way

- **The harness lives as long as its ssh connection.** `stdio::serve` shuts the harness down when its stdin closes or its stdout breaks, and that ends every session: MICA conversations are stopped (a turn in progress is cut short, as by an `interrupt`), shells killed, editors saved and stopped. A dead link is noticed only after the keep-alive period (`ServerAliveInterval=30` times `ServerAliveCountMax=4`: about two minutes), and a laptop sleeping drops it at once. Compare the phone's route: `--watcher-grace` (two hours) keeps a silently dropped client's sessions, and HTTP resumes from a 4 MiB log; the stdio route has neither
  - **Option A, stdio over ssh:** simplest, nothing new in maha; a drop ends the far work. Tolerable for editing alone (the editor saves on close, the file is safe) and bad for a long agent turn
  - **Option B, a lasting far harness and HTTP over an ssh tunnel (`ssh -L`):** the far harness shares from the start (the missing flag above), its sessions outlive the link, and the client resumes with `GET /v1/stream?client=ID&received=N`. Needs a way to start and keep it up (launchd, tmux) and the token handled (macs keeps the sharing token in the Keychain). Transport in macs is then an HTTP client over a tunnel, which `HarnessTransport` already abstracts (it has the HTTP form for the phone)
  - **Inferred:** the two can share the macs window code, since both sit behind `HarnessClient`; B adds a tunnel and a far-side start
- **Both ends need the suite installed,** matching the protocol: `fx-macroharness`, `fx-microtoolbox` and `fx-microharness` on the far Mac, and the far microspace's config and rules there (the far host's `[toolbox]` rules decide what the editor may write; the human's local rules do not apply)
- **No credentials or approvals can flow:** ssh must work with `BatchMode=yes` (keys or an agent); a password or passkey prompt has no place on the stdio route
- **A far macrospace's own state is far:** its mail (`.microspace/mail/`), `harness.local.json` (remembered files and phone devices), its APNs config, and its conversations. A window on a far macrospace shows the far mail; local macromail and far macromail are separate. Phone notifications for a far window would come from the far Mac's harness, if it has an APNs config
- **Two windows on one far folder** (two harnesses, say an editor in each) is the merge case above; fine, not a collision, but not a single-writer editor either
- **A file in a far microspace opened from a link in a local transcript** has no meaning (paths are microspace-relative, per window); only the window whose harness is the far one can open it


## A path, smallest first

- **First:** macs only: a remote-harness transport over ssh stdio and a window for a remote anonymous or macrospace root, wired to the harness's own `microspaces`, `list-folders` and `list-dir`; far host a Mac; editors, viewers, file agents, conversations and shells then come for free. No change in maha, mitp or mito
- **Then,** if lost far work on a dropped link bites: option B, with maha's `--listen` (or similar) and a macs HTTP-over-tunnel transport
- **Later, if wanted:** Linux far hosts (mito's port) and `ControlMaster` for the leftover one-shot execs


## Not checked

- the editor view's send path in macs (keystroke batching, how it queues unconfirmed edits)
- whether the harness client skips a non-JSON line on stdout
- miha's own use of `sandbox-exec` (assumed from the toolbox it uses)
- anything about real timings, real ssh configurations or a far host's login shell
