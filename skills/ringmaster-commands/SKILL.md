---
name: ringmaster-commands
description: "Use when the user asks to add or change a command, shortcut or keybind in the Ringmaster terminal (macOS), a space preset (a space that opens in a folder with set tabs and agents), a command palette entry, a reusable agent template (ring run <template>), or the tab row status command."
---

# Ringmaster commands, keybinds and agent templates

Everything lives in `~/.config/ringmaster/` (or `$RING_CONFIG_DIR`). After a
change the user reloads with Cmd+Shift+, (`reload_config`).

## Keybinds: `~/.config/ringmaster/keybinds`

Ghostty syntax, one per line; later lines win; Ghostty's macOS defaults
are already active.

```
keybind = super+k=clear_screen
keybind = ctrl+a>n=new_tab                  # a sequence: Ctrl+A, then N
keybind = global:ctrl+alt+grave=toggle_quick_terminal   # works in the background
keybind = super+shift+1=start_agent:claude
keybind = super+d=unbind                    # remove one default
```

Modifiers: `shift`, `ctrl`, `alt` (Option), `super` (Cmd). Prefixes:
`performable:`, `unconsumed:`, `global:`. Keys work on any keyboard
layout (physical keys are tried too). Write only lines the user asked
for, append them, and keep the user's existing lines.

## Actions (what a keybind runs)

Ringmaster's own: `new_space`, `close_space`, `rename_space`,
`next_space` / `previous_space`, `goto_space:N`, `move_space:N`,
`next_agent` / `previous_agent`, `start_agent:<command>` (new tab that
runs the command in its shell), `toggle_panel:changes|files`,
`new_worktree`, `workspace_from` (a worktree for an issue, a pull request
or a branch: `workspace_from:issue/12`, `:pull/3`, `:branch/feat/x`),
`open_worktree`, `delete_worktree`, `clean_worktrees` (which can go; `:picked` what the automatic cleanup asked about, `:removed` its log),
`open_folder:<path>` (as a space), `review_changes` (the diff, with
comments for an agent), `review_conflicts` (of a stopped merge or rebase),
`pull_request[:<number>]`, `start_chat:<agent>`,
`agent_terminal:<agent>`, `toggle_chat`, `chat_history`,
`send_to_agent[:<terminal>|:<agent>]` (the selection or the last command's
output, unsent), `add_machine`,
`remove_machine:<target>`, `stop_terminal:<t>`, `peek_terminal:<t>`,
`goto_terminal:<t>` (shows it), `stop_background`,
`open_in` (a menu of apps for the space's folder, and its pages on the web;
`open_in:Zed` for one), `resources` (CPU and memory of the terminals), `resources:ports` (their
servers), `open_port:<number>` (in the browser), `spending` (what
chats used), `schedules` (agents that
get a prompt at a time), `extensions[:mcp|skills|plugins]` (what agents and
Ringmaster are extended with),
`keep_awake:off|agents|on` (when the computer may not sleep), `import_settings:ghostty|kitty` (takes over their settings, asks first), `open_agents` (agents.toml: agent profiles, `start_agent:<profile>` starts one), `toggle_space_pin` (keeps the space at the top of the sidebar), `toggle_space_sleep` (ends what runs in the space and keeps its tabs, or opens them again), `new_menu` (the "+" menu), `space_menu` (the SPACES "+" menu: new space, open or delete a saved one), `new_space_dialog`,
`connect_agent:claude`,
`toggle_sidebar`, `goto_picker`, `toggle_command_palette`,
`keybind_help`, `settings[:<section>]` (`settings:shortcuts`,
`settings:status_bar`), `copy_mode`, `swap_split:<dir>`,
`toggle_quick_terminal`, `inspector`, `undo`, `redo`,
`plugin:<plugin-id>.<action-id>`, `plugin_pane:<plugin-id>.<pane-id>`.

Most Ghostty actions also work: `new_tab`, `new_window`,
`new_split:right|down|left|up`, `goto_split:<dir>`,
`resize_split:<dir>,<pixels>`, `toggle_split_zoom`, `close_surface`,
`close_tab:this|other|right`, `goto_tab:<n>`, `next_tab`, `clear_screen`,
`start_search`, `jump_to_prompt:<+-n>`, `text:<string>` (types it),
`csi:<seq>`, `esc:<seq>`, `copy_to_clipboard`, `paste_from_clipboard`,
`increase_font_size:<n>`, `toggle_fullscreen`, `reload_config`, `quit`.
`keybind_help` (Cmd+/) in Ringmaster shows every binding.

## Running an action from a shell or script

`ring do <action>` runs any action above in the open window (inside a
Ringmaster terminal: that terminal's window and pane; `--t t5` picks another).
Example: `ring do open_space:ring`, `ring do new_split:down`.

## Reading what Ringmaster knows

These print and change nothing:

- `ring review list`: the comments the user left on lines of the diff.
- `ring pr status [NUMBER] [--json]`: the branch's pull request, its
  checks and what stands before the merge.
- `ring worktrees list [--all] [--json]`: the worktrees, what is only in
  them and which can go. Removing them is the user's to do, in
  `ring worktrees`.
- `ring top list [--json]`: CPU and memory of every terminal and its
  programs, who listens on which port. Look there before starting a dev
  server: it may already run.
- `ring spending list [--days N] [--json]`: what chats used, by project,
  agent and model
- `ring schedules list [--json]`, `ring schedules runs [NAME] [--json]`:
  agents that get a prompt at a time, and what came of it.
- `ring extensions list [mcp|skills|plugins] [--json]`: MCP servers and
  skills of the agents, Ringmaster's plugins; never the values of variables.
  Adding, turning on and removing is the user's: they do it in
  `ring extensions`.
- `ring window`: open windows, spaces, tabs and panes.

If the user wants something done regularly, write a schedule:
`ring schedules add NAME --when "weekdays 09:00" --agent claude --prompt "…"`
(`--worktree`, `--from REF`, `--check COMMAND`; `ring schedules --help`). From
an agent it is added off: tell the user to turn it on in `ring schedules`.

## A palette command that runs a script

The command palette (Cmd+Shift+P) lists Ringmaster's actions and plugin
actions. A custom command is a plugin action: see the `ringmaster-plugin`
skill (`[[actions]]` in `ring-plugin.toml`). Bind it with
`keybind = <keys>=plugin:<id>.<action>`.

## Quick commands: `~/.config/ringmaster/commands.toml`

A named shell command with an optional hotkey, folder and place to run.
Made in the Quick Command window ("+" menu > New Command…, `new_command`);
run from the "+" menu, the palette ("Run: <name>"), its hotkey or
`ring do run_command:<name>`; `edit_command:<name>`, `delete_command:<name>`.

```toml
[[command]]
name = "Tests"
command = "cargo test"
key = "super+shift+t"     # keybind syntax; global: works too; optional
dir = "~/giti/spidey"     # optional, else the current terminal's folder
open = "split"            # tab (default), split, current, background
```

`tab`/`split` type the command into a new shell (it stays a shell after);
`current` types `cd <dir> && <command>` into the focused terminal;
`background` runs it in the core (sidebar > Background). A hotkey here
wins over the same key in `keybinds`. Applied on save and on reload.

## Space presets: `~/.config/ringmaster/spaces/<name>.toml`

A space that opens in a folder with set tabs, splits and programs. Open
it from the "+" menu, the palette ("Open Space: <name>") or a keybind
`open_space:<name>`; `open_on_launch = true` opens it when Ringmaster starts.

```toml
name = "ring"              # optional, else the file name
dir = "~/giti/spidey"
open_on_launch = false
[[tabs]]
title = "agents"           # optional
split = "right"            # right or down
panes = ["claude", "codex"]   # typed into each pane's shell
[[tabs]]
panes = [""]               # "" = a plain shell
```

Unknown keys are an error; `dir` must exist.

## Agent templates: `~/.config/ringmaster/templates/<name>.md`

A saved agent: its command and the role it gets first.

```markdown
---
description: Read-only code review.
command: claude
ready: quiet          (optional: wait for quiet output, not a status report)
submit: enter         (optional keys that submit a message)
paste_gap_ms: 100     (optional pause before submitting)
---
You are a focused review agent. Read the diff, report problems, change nothing.
```

Run it: `ring run --bg --name review <name> "the task"` (always `--bg`
from scripts: without it `run` attaches and blocks). `ring templates`
lists them and shows broken ones.

## Tab row status command (config.toml)

```toml
tab_bar_status = "zoom space time command"
tab_bar_command = "git -C ~/project rev-parse --abbrev-ref HEAD"
tab_bar_command_interval = 5.0
```

The last line of the command's output shows at the right of the tab row.

## Rules

- Change one line per setting in `config.toml`; never rewrite the file.
- Don't bind keys that TUI programs need (bare letters, F-keys) unless
  asked.
- Check a keybind line by reloading and opening Cmd+/ to see it listed.
  The user can also change keys in Settings > Shortcuts, which writes the
  same file.
