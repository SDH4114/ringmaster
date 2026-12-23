# BB → Ringmaster: a manager and its helpers

Plan from 2026-12-23. Source: the BB 0.52.0 overview in Haos's notes (ideas
only; nothing of BB was tried or copied). Why BB and not Herdr: almost all of
Herdr is built (`herdr.md`); what is left there needs a core on remote
machines. Schedules with a history, drafts, idle agents that stop, changed
files beside the chat and Keep Awake came with 1.7.0.

What Ringmaster has: `ring agent start|list|finish`, a worktree for each
helper, approvals, links, cards under their agent in the sidebar. What is
missing: a helper that is done says nothing to the agent that started it, a
person sees neither its task nor what came of it, and one helper too many is
an error.

1. **The result comes back.** Done. A helper that finishes a turn tells the
   agent above it: its last answer (shortened) and its branch. Not when that
   agent is just waiting for it with `ring wait`: that hands out the same.
   Helpers run as chats when `agent_view` says so, since only a chat knows
   its answer; of others the state is told, without guessing from the
   screen. Commits aren't counted in the message: `finish` checks them, and
   the core would run Git for every turn.
2. **Helpers in a pane** (`ring helpers`, the palette, the card's menu): the
   tree with task, state, result, branch; open, message, stop, review, merge,
   keep, drop, for the person too, not only for the agent. Done.
3. **A queue instead of an error**: over `agent_helpers_max` a helper waits
   for a place, says so, and can be taken back. It starts once. Done. It is
   a terminal of its agent and ends with it, so a restart of the core, which
   ends them all, takes back what waits (planned was that it survives that;
   nobody would be left to hear its answer).
4. **A reviewer**: `ring agent review <t> [agent]` looks at a helper's
   commits read-only and its findings go to the same agent. Done. Only
   Claude Code and Codex can be held to reading, so only they review; it
   works in the helper's own checkout (the project is set up there), when
   the helper isn't in the middle of a turn, so nobody writes meanwhile.
5. Warm worktrees only if measuring shows that starting is slow. Measured:
   0.1 s for this repository (350 files), 6.2 s for one of 49,000 files. The
   second is 2.1 s now, since Git writes with all cores
   (`checkout.workers=0`). Next to minutes of an agent's work that needs no
   worktrees kept ready. Not built.

Not now: browser notes, MCP, a plugin catalog, remote access, phones
(accounts, servers or a trust model of their own).
