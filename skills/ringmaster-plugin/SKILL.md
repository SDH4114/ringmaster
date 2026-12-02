---
name: ringmaster-plugin
description: "Use when the user asks to make, change, install or debug a plugin for the Ringmaster terminal (macOS): a folder with ring-plugin.toml that adds command palette actions, panes, startup tasks or hooks on agent and terminal events."
---

# Ringmaster plugins

A plugin is a folder with a `ring-plugin.toml` manifest and commands in
any language. Ringmaster runs the commands; they talk back through the `ring`
CLI. There is no other plugin API.

## Where

- Installed plugins: `~/.config/ringmaster/plugins/<id>/` (or under
  `$RING_CONFIG_DIR`).
- Develop elsewhere and link it: `ring plugin link <folder>`;
  `ring plugin unlink <id>` removes the link.
- `ring plugin list` shows what Ringmaster found, and broken manifests with the
  error.
- `ring plugin run <id>.<action>` runs an action here, in the foreground,
  with its output: use it to test.

## Manifest

```toml
id = "me.tools"            # unique, also the folder name
name = "Tools"
version = "0.1.0"
description = "What it does"   # optional

[[actions]]                # in the command palette (Cmd+Shift+P);
id = "hello"               # keybind: plugin:me.tools.hello
title = "Say hello"
command = ["sh", "hello.sh"]

[[panes]]                  # a terminal running the command, opened from
id = "board"               # the palette; keybind: plugin_pane:me.tools.board
title = "Project board"
placement = "split"        # or "tab"
command = ["./board"]

[[events]]                 # the core runs these
on = "agent.blocked"
command = ["sh", "notify.sh"]

[[startup]]                # once, when the core starts
command = ["sh", "restore.sh"]
```

Unknown keys are an error. `command` is an argv list, run in the plugin
folder; use a shell (`["sh", "-c", "..."]`) for pipes.

Events (`on`): `terminal.created`, `terminal.exited`, `agent.status`
(every status report), `agent.<state>` with state one of `idle`,
`working`, `done`, `blocked`, `error`.

## Environment the commands get

- `RING_BIN_PATH`: the `ring` binary (call it, not `ring` from PATH).
- `RING_SOCKET`: the core's socket.
- `RING_PLUGIN_ID`, `RING_PLUGIN_ROOT` (the folder),
  `RING_PLUGIN_CONFIG_DIR`, `RING_PLUGIN_STATE_DIR` (made for you).
- Actions: `RING_PLUGIN_ACTION_ID`, `RING_PLUGIN_TERMINAL` (the focused
  terminal, if any), `RING_PLUGIN_CWD` (its folder).
- Events: `RING_PLUGIN_EVENT` (the name), `RING_PLUGIN_EVENT_JSON` (the
  whole event), `RING_PLUGIN_TERMINAL` (its terminal, like `t5`).
- Startup: `RING_PLUGIN_EVENT=startup`.

## What commands can do (the `ring` CLI)

`"$RING_BIN_PATH" --help` lists everything. Common:

- `ring ls` (JSON list of terminals), `ring get <t>`, `ring read <t>`
- `ring run --bg [--name N] [--cwd DIR] -- <cmd...>`: a terminal that
  keeps running. Always `--bg` in scripts: without it, `run` attaches and
  blocks.
- `ring send <t> <text>`, `ring keys <t> ...`, `ring wait <t> ...`
- `ring kill <t>`, `ring rm <t>`, `ring label <t> ...`
- `ring status <state> --t <t> --app A --msg M`: show an agent state on
  a terminal (badge, sidebar card, notification).
- `ring do <action> [--t T]`: run a window action in the open Ringmaster
  window (the window of terminal T, or of the calling terminal, else the
  front one): `new_tab`, `new_split:right`, `open_space:<preset>`,
  `start_agent:claude`, `toggle_panel:changes`, `goto_space:2`... Fails
  with "no Ringmaster window is open" when there is none.

## Steps

1. Make the folder and manifest; keep scripts small and executable
   (`chmod +x`), with a shebang.
2. Check it: `ring plugin list` must show it without "broken".
3. Try an action: `ring plugin run <id>.<action>`.
4. Tell the user to reload Ringmaster's config (Cmd+Shift+,) so the palette
   shows new actions. Event and startup hooks run in the core; they apply
   to events after the plugin exists.

Never write secrets into the manifest; read them from the environment or
`RING_PLUGIN_CONFIG_DIR`.
