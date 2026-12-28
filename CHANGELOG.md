# Changelog

What changes in each release of fx-macroharness, newest first.


## 1.237.0 --- the move to public GitHub (050514)

- **Changed, the shared crates:** one pin per repo: fx-microprotocol's crates at v8.59.2, fx-microharness's at v3.117.1; the second copies of `microprotocol-util`, `microprotocol-sandbox` and `microharness-convos` are gone
- **Changed, wording only:** the human's name is gone from comments, docs, tests and the text maha puts in prompts; no wire value changes
- **Added:** `.github/workflows/ci.yml` (hand-started, both nextest profiles on a macOS runner), `LICENSE` (MIT), and this changelog
- **Not in the tree any more:** `.microspace/mail/` and `tmp/.gitkeep`; `.gitignore` gains `/.microspace/mail/`, `/tmp/` and `/worktrees/`
- **Tracked:** each agent's `agent.json`, archived agents' included; `conversation/` stays ignored
