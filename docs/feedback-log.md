# Feedback log

- **What it is:** where daily-use feedback on the macro harness lands as it arrives, newest first.
- **Open work** lives in the suite-wide backlog, the suite's design `product-backlog/` (items titled `[maha]`).
- **Released work** lives in git history and the tags.

- **30 Nov: unreleased, agents started by waiting mail at a relaunch stay in the resume queue (item 234044; on `fix/resume-mail-started-maha`, untested beyond the targeted tests):**
  - **The bug:** at the 07:39 relaunch, macs/engineer and isos/engineer were cut mid-turn. The `resume-queue` record was empty and macs showed no Resuming row.
  - **The cause:** while the queue is held (the load, a usage window), or its entry is held for the cap and a slot frees, waiting mail can start a cut agent first. The queue then dropped its entry without a word: not in the record, no carry-on line, and the lines the human had queued for it were lost.
  - **The fix:** such an entry stays in the queue as starting, until its turn has run. It goes in the record's `resumed` list, its cut is counted, and it gets the human's queued lines and the carry-on, as the queue's own start would give it.
  - **The log:** at start, `harness.log` now says how many agents the book holds and how many are mid-turn. Each mid-turn or stopped one the queue leaves out gets a `not queued:` line, with its state, stop and time.
  - **Reproduced first:** `a_cut_agent_mail_starts_while_the_queue_is_held_stays_in_it_and_is_recorded` failed on main (the entry left the queue) and passes now. So does `a_cut_agent_held_for_the_cap_that_mail_starts_stays_in_the_queue`, from the review. With the queue free, the agent was already recorded (`a_cut_agent_with_waiting_mail_is_resumed_by_the_queue_and_recorded`).
  - **Tests run (inside the sandbox):** the resume, mail, stopping and pacing tests, green.
