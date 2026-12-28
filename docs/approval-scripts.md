# Approvals asked, and whether a script should do the job

One entry per job that needed the human's approval, with what it was for and his answer.

- 2026-12-03 10:26+08:00: **deleting branches on origin that landed by a rebase.**
  - What for: `git-branch-delete` refused origin/feat/folder-only-cases and origin/feat/follow-packages.
  - Why: their pre-rebase commits differ from what landed, since review changes came after.
  - What ran: `git push origin --delete` for both, unsandboxed, with a lease on each tip.
  - Script? Possibly: a way for `git-branch-delete` to accept a branch arch says landed by a rebase.
  - The human's answer: asked 2026-12-03.
