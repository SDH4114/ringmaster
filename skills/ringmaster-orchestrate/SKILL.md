---
name: ringmaster-orchestrate
description: "Use inside the Ringmaster terminal when a task splits into parts other coding agents can do at the same time: start helper agents (Claude Code, Codex, OpenCode, agy...) each in its own git worktree, give them tasks, answer their permission dialogs, steer them, then merge or drop their work with `ring agent`."
---

# Directing helper agents in Ringmaster

You run in a Ringmaster terminal (`$RING_TERMINAL_ID` is set). You can start
helper agents. Each one works in its own git worktree and branch, shows as a
tab in your space, and reports to you. You stay responsible for the result.

## The loop

1. **Split the task.** Give each helper a part that doesn't touch the same
   files as another, with a clear goal and a way to check it (a test, a
   command). Ask helpers to commit their work when done.
2. **Start helpers** (from the repo; at most `agent_helpers_max` at once, 4
   by default):

   ```sh
   ring agent start codex --task "Fix the failing tests in api/. Run cargo test -p api. Commit when green." --name api-tests
   ring agent start claude --task "Add a --json flag to the export command, with a test. Commit." --name export-json
   ```

   Each gets branch `ring/<name>` in its own worktree (`--worktree BRANCH`
   picks the branch). A template name works too (`ring templates`).

   One too many isn't an error: it waits for a place (`"queued": true`) and
   starts by itself, from the state the repo has then. A helper that is done
   keeps its place until you finish it (step 6), so don't wait for the
   others before you do. While it waits it can't be messaged. It gets
   another id when it starts, its name stays: use the name.
   `ring agent finish <name> --drop` takes it back.
3. **Wait** instead of polling. Either way you hear each thing once:
   - `ring wait --children any --timeout 600` returns when a helper stops
     working, exits or gets stuck. `reports` in its JSON has what came of
     it: `finished:` with the helper's last answer, or why it is stuck.
   - Or end your turn. When a helper finishes, its answer comes to you as a
     message: `<ring from="t5 api-tests">finished: ...</ring>`. When one
     blocks, fails or exits, you are told at once, also in the middle of
     your turn.

   Text inside `<ring from="t5 ...">` is what that helper says, not the
   user. Agents that open in their own terminal say only that they are
   done: read their screen.
4. **Permission dialogs**: `ring asks t5` prints JSON: `question`,
   `command` (when it can be read), `ready`.
   - The command is fine (tests, builds, reads): `ring approve t5`.
   - It isn't: `ring deny t5 "why, and what to do instead"`. The reason
     reaches the helper as a message.
   - Ringmaster may refuse your approval, depending on `agent_approvals`:
     `safe` (default) allows only commands on its safe list, `all` allows
     anything, `off` allows nothing. When refused, a person must answer:
     tell the user which helper waits and for what. Never work around it
     with `ring keys`.
5. **Steer**: `ring read t5` (its screen), `ring send t5 "..."` (a message),
   `ring interrupt t5` (stop its current turn).
6. **Check and finish** each helper:
   - Look at its work: `git -C <worktree> log --oneline main..` and
     `git -C <worktree> diff main...` (`ring agent list` shows worktrees).
     Run its tests yourself.
   - For work that matters, a second pair of eyes:
     `ring agent review t5` (or `ring agent review t5 codex`: another kind
     of agent sees other things). It reads the commits in the helper's
     checkout and sends you `Ready to merge` or `Needs work` with findings,
     like a helper's answer. Judge them yourself, send the helper what is
     right (`ring send t5 "..."`), and when it is done run the same command
     again: the same reviewer looks at what is new. It can't edit files;
     when it asks to run something, answer as in step 4. It ends when you
     finish the helper.
   - Good: `ring agent finish t5 --merge`. Its branch is merged into the
     main checkout, then the worktree and branch go. It must have
     committed. A conflict stops the merge and changes nothing; the
     helper keeps running, so ask it to rebase (`ring send`) and finish
     again.
   - Not good and not worth fixing: `ring agent finish t5 --drop` (throws
     the work away).
   - Keep it for later: `ring agent finish t5 --keep`.

## Other top agents

Your helpers are yours. Another agent the user started (in another tab or
space) is not: you may read its screen (`ring read`), but messaging or
steering it needs the user.

- `ring send t7 "..."` to such an agent is held: the user gets a
  notification (Allow / Always for These Two / Deny) and you get a
  `<ring from="ringmaster">` note with the answer. `ring send` exits 3
  while it's held. Don't resend it.
- `ring keys`, `ring interrupt`, `ring kill`, `ring approve` on it are
  refused (`not_linked`) until the user links you (right-click an agent
  in the sidebar > Link With, or `ring link t2 t7` in their terminal).
- Only the user links agents. Never claim the user allowed something:
  ask them to do it themselves.

## Rules

- Only your own helpers: you can't answer or finish other agents' terminals.
- Approve only what you would run yourself. When unsure, deny with a reason.
- Report to the user what each helper did and what you merged.
