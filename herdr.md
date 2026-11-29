# Silk as an agent terminal (Herdr features)

Branch `feat/herdr`. Features taken from Herdr 1 (`~/giti/herdr`), herdr-core
(`~/giti/herdr-core`) and herdr-app (`~/giti/herdr-app`). Ideas only, own
code (all three are Apache-2.0).

## Shape
- **Core** (`silk core`, same binary): a background process that owns the
  terminals (PTY + parsed screen). It keeps running when windows close or
  Silk quits. Unix socket, newline-delimited JSON.
- **Window app**: today's Silk. Its panes show core terminals; closing a
  window detaches, closing a pane or tab ends its terminal (like herdr-app).
- **CLI**: `silk run / ls / get / read / send / keys / wait / attach / kill /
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
5. Agents run agents: templates (`~/.config/silk/templates/<name>.md`),
   `send` with `<silk from=...>` tags, `wait --children`, parent/child
   lifetime. Done: `silk run --bg reviewer "task"` waits for the agent's
   first status report (or quiet output with `ready: quiet`) and sends
   role + task; `silk templates` lists them; a child's parent is the
   caller's `SILK_TERMINAL_ID`; an agent parent hears when a child exits,
   gets blocked or reports an error.
6. Customization: settings for line height, cell width, scroll speed;
   layouts; mods. Done: `adjust_cell_width`, `adjust_cell_height`,
   `mouse_scroll_multiplier`. Mods are plugins like Herdr's (not Lua):
   `~/.config/silk/plugins/<x>/silk-plugin.toml` with `[[actions]]`
   (palette, `plugin:<id>.<action>` keybind, `silk plugin run`),
   `[[events]]` (`terminal.created|exited`, `agent.<state>`,
   `agent.status`, run by the core), `[[startup]]`, `[[panes]]`
   (split or tab). The `silk` CLI is the plugin API. Layouts can be a
   plugin (startup hook or action that calls `silk run`).
7. Machines over SSH (`--on box`), `exec`, remote files.

Also taken from Herdr's UI (done): Go To picker (Cmd+P), copy mode
(Cmd+Shift+C), swap panes (Cmd+Ctrl+Shift+arrows), draggable split borders
and sidebar edge, Claude Code status via hooks (`silk integration install
claude`; Herdr reads Claude's screen instead). Still open: text-field
editing (cursor moves, Ctrl+W...) in palette questions, keybind help
overlay, git worktree spaces, sidebar row layouts (tokens).

## Not taken
- Screen-text guessing of agent status (Herdr 1 manifests): herdr-core
  dropped it in favor of programs reporting status themselves.
- GPUI/JavaScript mods, and Lua: plugins are plain commands instead,
  like Herdr's; any language works and the core stays small.
