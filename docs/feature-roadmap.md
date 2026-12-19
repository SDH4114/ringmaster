# Ringmaster feature roadmap

This is a development checklist. Unchecked items are proposals. They do not imply a release date or authorization to deploy services, connect accounts or publish builds.

## Local projects

- [x] Fixed project folders, worktree creation from a ref, trusted setup, presets, archive and restore.
- [x] Independent Files navigation, recursive path search, folder terminals and context menus.
- [x] Stage and unstage individual paths, distinguish staged and partially staged changes.
- [x] Search file contents, open results at a line, rank recently opened files and switch across worktrees.
- [x] File moves and copies, Finder drops into folders and Git indicators with Changes open.
- [x] Move to Trash with confirmation.
- [ ] Sparse checkout controls.
- [x] Workspace status and notes, nested repository discovery and opening folders as child spaces.
- [ ] Coordinated multi-repository worktrees, unified Changes and project import.

## Git and review

- [x] Separate staged and working diffs, file history, blame, branch and stash views.
- [ ] Side-by-side review, comments on lines and staging selected hunks.
- [x] Commit message prompt, history graph, fetch, fast-forward pull and push.
- [x] Hand a paused merge, rebase or cherry-pick to an agent; draft commit subjects with an agent; ahead/behind in the sidebar.
- [x] Move tabs, panes and spaces between spaces and windows from menus; shells follow the space's folder; fork an agent into a new worktree; hand off to another agent; copy the last command output.
- [ ] Conflict review view and PR actions.
- [ ] Review agent changes by task, with a baseline and selective restore.

## Editor and browser

- [x] Read-only Markdown preview in Files, Changes and the CLI.
- [ ] Support more media formats, configurable autosave and language services.
- [ ] Browser tabs, per-space profiles, local preview, page inspection and visual annotations.

## Agents and automation

- [ ] Native chat, searchable session history, switching between chat and terminal with session continuity.
- [x] Searchable activity for open panes, unread events, attention queue and live CLI filters.
- [ ] Agent profiles, account switching, persistent session and usage history.
- [ ] Task schedules, event triggers, run history and approval controls.
- [ ] GitHub, Linear, Jira and Slack integrations, with per-project permissions.
- [ ] Manage skills, tools, MCP servers, plugin catalogs and declarative plugin interfaces.

## Remote work

- [ ] Remote core, reconnectable SSH sessions, remote file browsing and transfers.
- [ ] Remote worktrees, isolated development environments, suspend and resume.
- [ ] Device pairing, mobile notifications, review, approvals and replies.
- [ ] Windows and WSL support, managed configuration, import and migration tools.

Each item needs tests on the relevant platform. Remote access, external account connections and publishing require separate configuration.
