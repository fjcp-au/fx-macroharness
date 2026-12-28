# Microspace-level instructions for AI agents

The program developed in this microspace is 'fx-macroharness', the macro harness: the process behind each fx-macroscope window that runs the window's sessions (agent and terminal) and serves them to every watcher (fx-macroscope, and fx-isoscope when the window is shared).

This repo is built with fx-microharness (MICA), the micro harness; don't confuse the two: MICA runs one agent's conversation, the macro harness runs a macrospace window's sessions, MICA among them.


## The design

- The design and the plan of execution are in fx-agents-arch: `$/../fx-agents-arch/docs/macro-harness-design.md` (readable from here); arch (`fx-agents-arch`) owns it
- Work comes as macromail requests from `arch`, one step at a time; if the design is unclear or wrong for what you find, stop and ask arch rather than guess
- Keep this repo's own docs (`README.md`, `docs/`) in sync with the code


## Language and layout

- Rust, as a cargo workspace with its crates under `crates/` (the sandbox lets you write `crates/`, `docs/`, `tmp/`, `Cargo.toml`, `Cargo.lock`, `README.md` and `.gitignore`)
- The shared crates (fx-microprotocol's and fx-microharness's) are git dependencies pinned to their release tags in the workspace `Cargo.toml`
- A new release of one means moving the tag on every crate from that repo
- Look at fx-microharness (`$/../fx-microharness/`, read-only) for the suite's conventions: crate layout, tests, versioning, tags and the release gate
- "Ship it" here is: test (the release gate: `mode` `quick` by default, for daytime releases, testing only the packages changed since the last tag and their dependents, plus an optional `filter`; `full`, with coverage, only when arch sends the end-of-day regression run), commit, tag, push, publish, install; publishing builds `fx-macroharness-<version>-aarch64-apple-darwin.tar.gz` into a fresh `tmp/release/<version>/` and calls `publish-release`, and installing is the `install-release` tool with that version, as the README's "Release" section shows; `install-binaries` is for development builds only, never a release
- **Where the tests run:** inside the sandbox, all but the ones outside it (a name starting `outside_`: a PTY or a TCP listener; the list and the reasons are in `docs/technical-design.md`, "Tests"); run `release-gate` (the inside suite, no prompt) before a release; run `release-gate` with `unsandboxed: true` (the outside suite, the human's y/N) only when a change touches what the tests outside the sandbox cover, and for the end-of-day full run
- **A new test** runs inside the sandbox: a Unix socket under a temporary folder, not TCP; no PTY; never a self-skip where the sandbox refuses something; only a test that can't run there with any reasonable effort gets an `outside_` name, and its reason in the docs' list
