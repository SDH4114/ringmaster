# Ringmaster as an agent terminal (Herdr features)

Branch `feat/herdr`. Features taken from Herdr 1 (`~/giti/herdr`), herdr-core
(`~/giti/herdr-core`) and herdr-app (`~/giti/herdr-app`). Ideas only, own
code (all three are Apache-2.0).

## Shape
- **Core** (`ring core`, same binary): a background process that owns the
  terminals (PTY + parsed screen). It keeps running when windows close or
  Ringmaster quits. Unix socket, newline-delimited JSON.
- **Window app**: today's Ringmaster. Its panes show core terminals; closing a
  window detaches, closing a pane or tab ends its terminal (like herdr-app).
- **CLI**: `ring run / ls / get / read / send / keys / wait / attach / kill /
  rm`, for people and for agents (like `hc`).

## Phases
1. Core + protocol + CLI. Terminals have ids (`t1`), names, labels, parent,
   exit code. Screen snapshot for new viewers. `attach` in any terminal.
2. Windows on top of the core: panes attach to core terminals; terminals
   survive closing the window and quitting; relaunch reattaches.
3. Agent status: OSC 7501 (`state=idle|working|done|blocked|error`, `app`,
   `kind`, `progress`, `title`/`msg` base64, `id`, `clear`). Badges on tabs,
   notification when an agent is blocked or done, `wait` on status.
4. Sidebar: spaces (a group of tabs, usually one repo), agent list with
   status across all windows, click to focus, peek over the current tab.
5. Agents run agents: templates (`~/.config/ringmaster/templates/<name>.md`),
   `send` with `<ring from=...>` tags, `wait --children`, parent/child
   lifetime. Done: `ring run --bg reviewer "task"` waits for the agent's
   first status report (or quiet output with `ready: quiet`) and sends
   role + task; `ring templates` lists them; a child's parent is the
   caller's `RING_TERMINAL_ID`; an agent parent hears when a child exits,
   gets blocked or reports an error.
6. Customization: settings for line height, cell width, scroll speed;
   layouts; mods. Done: `adjust_cell_width`, `adjust_cell_height`,
   `mouse_scroll_multiplier`. Mods are plugins like Herdr's (not Lua):
   `~/.config/ringmaster/plugins/<x>/ring-plugin.toml` with `[[actions]]`
   (palette, `plugin:<id>.<action>` keybind, `ring plugin run`),
   `[[events]]` (`terminal.created|exited`, `agent.<state>`,
   `agent.status`, run by the core), `[[startup]]`, `[[panes]]`
   (split or tab). The `ring` CLI is the plugin API. Layouts can be a
   plugin (startup hook or action that calls `ring run`).
7. Machines over SSH (`--on box`), `exec`, remote files.

Also taken from Herdr's UI (done): Go To picker (Cmd+P), copy mode
(Cmd+Shift+C), swap panes (Cmd+Ctrl+Shift+arrows), draggable split borders
and sidebar edge, Claude Code status via hooks (`ring integration install
claude`; Herdr reads Claude's screen instead).

herdr-app window model (done): spaces and tabs live inside one window
(`workspace.rs`); Ringmaster draws the tab row (click, ×, middle-click close, +,
agent marks); new space (Cmd+Alt+N), next/previous space (Cmd+Alt+]/[),
spaces 1-9 (Ctrl+1..9), next/previous agent (Cmd+Ctrl+]/[), move space,
move tab to a new window, tab undo. Native macOS tabs are gone.

Clickable interface (done, `chrome.rs`): agent cards tinted by state
with spinners; red frame, tab and space dot and a Dock badge count when
an agent needs you; pane headers with split/zoom/close buttons; in-app
toasts and sounds; peek (background terminals, diffs and files over the
tab); palette text editing, mouse clicks and the keyboard shortcuts list
(Cmd+/); settings screen (Cmd+,); tab row status (zoom, space, time,
host, command); git worktree spaces (new/open/delete, grouped under
their parent); right-click menus on spaces, tabs and machines; Changes
and Files panels (Cmd+Shift+G/E); SSH machines (spaces whose panes run
`ssh -t`).

Also done (1.1.0): `ring window` (JSON of windows/spaces/tabs/panes),
dragging pane headers and tabs, floating panes, program icons (Simple
Icons + Lucide), sidebar row layouts (`sidebar_space_row`,
`sidebar_agent_row`, `$label` tokens), welcome and What's New sheets,
window place (display, zoomed, full screen).

Still open: a core on the remote machine (herdr-app keeps spaces and
live terminals in the remote core; Ringmaster runs plain ssh). Theme
auto-switch with the system appearance: done (`theme_follow_system`).

## Not taken
- Screen-text guessing of agent status (Herdr 1 manifests): herdr-core
  dropped it in favor of programs reporting status themselves.
- GPUI/JavaScript mods, and Lua: plugins are plain commands instead,
  like Herdr's; any language works and the core stays small.
