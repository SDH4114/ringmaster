# Ringmaster feature roadmap

This is a development checklist. Unchecked items are proposals. They do not imply a release date or authorization to deploy services, connect accounts or publish builds.

## Local projects

- [x] Fixed project folders, worktree creation from a ref, trusted setup, presets, archive and restore.
- [x] Independent Files navigation, recursive path search, folder terminals and context menus.
- [x] Stage and unstage individual paths, distinguish staged and partially staged changes.
- [x] Search file contents, open results at a line, rank recently opened files and switch across worktrees.
- [x] File moves and copies, Finder drops into folders and Git indicators with Changes open.
- [x] Move to Trash with confirmation.
- [x] Safe worktree cleanup: what is merged, what would be lost, the Trash for files that are nowhere else.
- [x] CPU, memory and ports of every terminal; servers in the sidebar, opened from there; leftovers of closed terminals.
- [x] Pinned spaces, and a prefix for the branches Ringmaster makes.
- [x] Automatic cleanup of finished worktrees by rules, off by default, with a log.
- [x] Put a space to sleep and wake it; idle chat agents end by themselves.
- [x] Sparse checkout: a worktree with only some folders, sets of folders a project offers.
- [x] Workspace status and notes, nested repository discovery and opening folders as child spaces.
- [x] A task over several repositories: a worktree of each on one branch, one Changes, commit and push for all.

## Interface

- [x] Shortcuts screen: search by name or key, taken keys, recording, built-in keys back.
- [x] One picker over open tabs, files, sessions and agents (Go To).
- [x] Open a folder or file in another app; links to the issue and the pull request of a space.
- [x] Every screen reachable with the mouse: Tools in the sidebar, a sidebar that scrolls, tooltips on buttons that are only a symbol.
- [x] SIXEL and iTerm2 images in the terminal, Copy Image and Save Image As… in their right-click menu.

## Git and review

- [x] Separate staged and working diffs, file history, blame, branch and stash views.
- [x] Side-by-side review, comments on lines and staging selected hunks.
- [x] Commit message prompt, history graph, fetch, fast-forward pull and push.
- [x] Hand a paused merge, rebase or cherry-pick to an agent; draft commit subjects with an agent; ahead/behind in the sidebar.
- [x] Move tabs, panes and spaces between spaces and windows from menus; shells follow the space's folder; fork an agent into a new worktree; hand off to another agent; copy the last command output.
- [x] Pull requests: opening, checks with logs, comments and failed checks handed to an agent, merging; worktrees from issues, pull requests and branches.
- [x] Conflict review view.
- [x] Review agent changes by task, with a baseline and selective restore (chats: every turn).

## Editor and browser

- [x] Read-only Markdown preview in Files, Changes and the CLI.
- [x] Autosave and formatters in the editor, with buttons in its status row.
- [ ] Support more media formats and language services.
- [ ] Browser tabs, per-space profiles, local preview, page inspection and visual annotations.

## Agents and automation

- [x] Native chat, searchable session history, switching between chat and terminal with session continuity.
- [x] Diagrams (Mermaid) and charts in answers, drawn by Ringmaster.
- [ ] Class, entity and Gantt diagrams; telling agents that diagrams are drawn.
- [x] Searchable activity for open panes, unread events, attention queue and live CLI filters.
- [x] Keep the computer awake while agents work.
- [x] Chats go on by themselves when a usage limit resets.
- [x] Agent profiles: program, arguments, environment (another account), model and permissions.
- [x] A history of what chats used, by project, agent and model.
- [x] Going on with another account or agent at a usage limit (a click, never by itself).
- [x] Task schedules with run history; a setup script needs a yes, agents can only write schedules that are off.
- [ ] Event triggers.
- [x] Dictation into chats and terminals, on this Mac only (macOS).
- [x] GitLab like GitHub, through `glab`: merge requests with their jobs, chats' cards, worktrees from issues and merge requests. Not tried with the real program yet.
- [ ] GitHub, Linear, Jira and Slack integrations, with per-project permissions.
- [x] One screen for MCP servers and skills of the agents and for plugins: look, add, copy, turn on and off, remove.
- [ ] Plugin catalogs and declarative plugin interfaces.

## Remote work

- [ ] Remote core, reconnectable SSH sessions, remote file browsing and transfers.
- [ ] Remote worktrees, isolated development environments, suspend and resume.
- [ ] Device pairing, mobile notifications, review, approvals and replies.
- [x] Settings imported from Ghostty and Kitty.
- [ ] Windows and WSL support, managed configuration, migration tools.

Each item needs tests on the relevant platform. Remote access, external account connections and publishing require separate configuration.
