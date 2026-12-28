# Crate boundaries

How fx-macroharness is split into crates, why, what each holds, and how the split is measured. Written first, as the proposal; the steps below are done in order, each its own commit, and the measurements are recorded in the last section.


## Why

- **Boundaries and smaller runs, not speed alone:** the whole suite takes about 34 s, so the aim is that a change to a leaf (terminal, agent, shells, push, editor) builds and tests without the hub, and that each part's owner is clear
- **Before:** one `macroharness-core` crate held everything: the hub (with its slow timer tests, and most of the test lines), every session kind, the on-disk side, the wire, the push sender, and the HTTP link
- **The seam that makes it possible:** the hub depends on everything, and nothing depends on the hub (once two back edges are cut, see below)


## The crates

From the bottom of the dependency graph up; a crate depends only on those above it in this list.

| Crate                   | Holds                                                                                                                                | Depends on          |
| ----------------------- | ------------------------------------------------------------------------------------------------------------------------------------ | ------------------- |
| `macroharness-push`     | `push`: phone notifications through APNs (the tokens, the key, the sender)                                                           | none of ours        |
| `macroharness-process`  | `process` (instances as processes, `Events`, `Spawner`), `pty` (a terminal's shell on a PTY)                                         | none of ours        |
| `macroharness-wire`     | `wire` (the harness's own protocol), `kind` (what a session kind gives the hub), `host`                                              | push                |
| `macroharness-terminal` | `terminal` (a shell on a PTY, and its emulator), `shells` (a folder session's shells)                                                | wire, process       |
| `macroharness-sessions` | `agent`, `audit`, `mover`, `resume`, `viewer`, `editor`: the other session kinds; `old_reports` (since 1.135.0, when `reports` went) | wire, process, push |
| `macroharness-spaces`   | `config`, `sweep`, `microspaces`, `make`, `scratch`, `conversations`, `files`, `browse`, `convo_delete`: the disk                    | wire                |
| `macroharness-prompts`  | `idle` (the on-idle queue), `mail` (mail prompting's state and rules)                                                                | wire, spaces        |
| `macroharness-core`     | `hub` and its parts (the registry, watchers, fan-out, and each request's handling)                                                   | all of the above    |
| `macroharness-links`    | `net` (sharing over HTTP) and `stdio` (the link to macroscope)                                                                       | core, wire, process |
| `macroharness`          | the binary, and the binary-level tests                                                                                               | links, core         |

- **No cycles:** the graph above is a DAG, with `macroharness-push` and `macroharness-process` the only crates with no dependency of ours
- **Third-party dependencies follow their users:** `reqwest` and `p256` only in `macroharness-push`; `vt100` and `base64` only in `macroharness-terminal` (and `base64` in the crates that use it); `toml` and `libc` where used; each crate lists only what it uses
- **No facade:** `macroharness-core` holds the hub and re-exports nothing; the hub and the binary name each module by its own crate (`macroharness_wire::wire` and so on)


## The two back edges to cut

- **`process` named the hub's message type:** `Events` held a `Sender<HubMsg>`
  - the fix: `Events` holds a sink (`Arc<dyn Fn(Event) + Send + Sync>`) and a session id string; `process` defines `Event` (`Output`, `Stderr`, `Exited`)
  - the hub builds its `Events` with a sink that sends the matching `HubMsg`, through one helper
  - no change to what the hub or a kind hears
- **`wire` named `push::Environment`:** `wire` depends on `push`, not the other way round
  - why that way: `wire` changes with every new request, `push` rarely, so the one that changes often sits higher and doesn't rebuild the other


## What becomes `pub` across crates

- **Only what a crate above uses:** `pub(crate)` items that cross a new boundary become `pub`, found by the compiler as each module moves
- **Known ones:**
  - `process`: `Events::new`, `kill_group`, `signal_group`, `read_lines`
  - `pty`: `PtyProcess` (used by `process::ProcessSpawner` inside its own crate: stays `pub(crate)`)
  - `viewer`: `toolbox_launch`, `tag_up`, `tag_down` (used by `editor`: the same crate, stays `pub(crate)`)
  - `microspaces`: `patterns`, `find_under`, `excluded`, `is_real_dir` (used by the hub)
- **Test helpers:** a hub test that reaches into a moved module's `#[cfg(test)]` items gets the item in a small `pub` function, or the test moves with the module, whichever keeps the boundary


## The steps

Each step is one commit: move the module(s), fix the paths, keep the tests with the code, run the moved crates' tests, measure, record.

- **1. `macroharness-push`:** `push` moves; `wire` and `viewer` and the hub name it
- **2. `macroharness-process`:** cut the `Events` back edge; `process` and `pty` move
- **3. `macroharness-wire`:** `wire`, `kind`, `host` move
- **4. `macroharness-terminal`:** `terminal` and `shells` move
- **5. `macroharness-sessions`:** `agent`, `mover`, `reports` (gone since 1.135.0), `viewer`, `editor` move
- **6. `macroharness-spaces`:** the disk modules move
- **7. `macroharness-prompts`:** `idle` and `mail` move
- **8. `macroharness-links`:** `net` and `stdio` move out of core, above the hub
- **9. docs:** `README.md`, `docs/technical-design.md` (module table, test layout, pins) in step with the layout


## How it is measured

- **What:** wall seconds for `cargo build --tests` (the whole workspace) after a body-only change and after an added internal (a `pub(crate)` item) to a file in the crate being measured, and the same for `cargo test --no-run -p <crate>` (the crate alone)
- **How:** `tmp/measure.py FILE OLD NEW -- CMD`: it builds once unmeasured, applies the change, times the build, then does it again for the other kind of change, and restores the file
- **When:** load average under 10, before the first step (the baseline) and after each step
- **A step is kept for its boundary** even when it saves little: the measurement records what it cost or saved, it doesn't decide the step


## Measurements

Taken on 2026-11-16, 15:54 to 16:03+11:00, after the split (HEAD of step 8) and, for the before, on the proposal's commit `46a8805` checked out into a scratch directory with its own `target/`; load average 6 to 8, from the measuring builds themselves and other agents' work (rows noted below were taken above 20 and are left out). Each figure is the wall seconds of one build after a one-file change; a body-only change and an added `pub(crate)` item gave the same time unless two figures are shown.

**What the figures say:**

- **A leaf change no longer builds or tests the hub:** `cargo test -p <leaf> --no-run` takes under a second, where the one-crate layout needed 1.2 to 2.5 s (incremental) or about 6 to 7 s (not incremental) for any file
- **The tests are the larger gain:** `cargo test -p <leaf>` runs that crate's tests alone (about a second at most, except `push`'s about 4 s), where `cargo test -p macroharness-core` ran everything, about 35 s, because the hub's timer tests were in the same crate
- **A workspace `cargo build --tests` after a leaf change is no faster, and for the low crates a little slower:** the crates above the changed one are rebuilt, and incremental builds were already 1.4 to 2 s; a change to `push` costs the most (about 3 s, against 1.5 s) as every crate sits above it
- **A clean (not incremental) rebuild after a change in the top crates is much faster:** `hub.rs` 2.7 s against 6.0 to 7.9 s, `terminal.rs` 3.1 s against 6.6 s, because the hub and the terminal no longer compile with everything else

Incremental, `cargo build --tests` for the workspace (seconds):

| File changed                    | Before   | After |
| ------------------------------- | -------- | ----- |
| `push`                          | 1.5      | 3.1   |
| `process`                       | 1.4      | 1.6   |
| `wire`                          | 1.6      | 2.1   |
| `terminal`                      | 1.5      | 1.5   |
| `agent`                         | 1.4      | 1.4   |
| `scratch`                       | 1.4      | 1.7   |
| `mail`                          | 1.6      | 1.8   |
| `net`                           | 1.4      | 0.8   |
| `hub` (body, `pub(crate)` item) | 1.7, 2.5 | 1.2   |

Incremental, the crate alone, `cargo test -p <crate> --no-run` (before: `-p macroharness-core`; seconds):

| File changed | Before   | After |
| ------------ | -------- | ----- |
| `push`       | 1.8, 2.5 | 0.5   |
| `process`    | 1.3      | 0.3   |
| `wire`       | 1.4      | 0.5   |
| `terminal`   | 1.4      | 0.5   |
| `agent`      | 1.2      | 0.5   |
| `scratch`    | 1.3      | 0.5   |
| `mail`       | 1.4      | 0.5   |
| `net`        | 1.5, 1.7 | 0.5   |
| `hub`        | 1.9      | 0.8   |

Not incremental (`CARGO_INCREMENTAL=0`; seconds):

| File changed | `cargo build --tests` before | after | `-p <crate> --no-run` before | after |
| ------------ | ---------------------------- | ----- | ---------------------------- | ----- |
| `push`       | 6.2, 5.9                     | 5.4   | 5.9                          | 0.7   |
| `terminal`   | 6.6, 6.7                     | 3.1   | 6.8, 7.3                     | 0.7   |
| `hub`        | 7.9                          | 2.7   | about 7 (taken at load 20)   | 2.3   |

- **Left out:** a `hub` internal-item rebuild before, 19.8 s and 30.1 s, was taken while other agents' builds ran; it is not a figure for the layout
- **Why the workspace build is not faster after a low-crate change:** a crate above the changed one is rebuilt once the changed one's interface does; incremental builds rebuild little of it, so the cost is small but not nil
- **What the split is for:** the boundaries (a crate's owner and its public items are plain), and the test runs, which now pay only for the crate being worked on
