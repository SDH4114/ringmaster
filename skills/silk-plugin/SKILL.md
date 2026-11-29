---
name: silk-plugin
description: "Use when the user asks to make, change, install or debug a plugin for the Silk terminal (macOS): a folder with silk-plugin.toml that adds command palette actions, panes, startup tasks or hooks on agent and terminal events."
---

# Silk plugins

A plugin is a folder with a `silk-plugin.toml` manifest and commands in
any language. Silk runs the commands; they talk back through the `silk`
CLI. There is no other plugin API.

## Where

- Installed plugins: `~/.config/silk/plugins/<id>/` (or under
  `$SILK_CONFIG_DIR`).
- Develop elsewhere and link it: `silk plugin link <folder>`;
  `silk plugin unlink <id>` removes the link.
- `silk plugin list` shows what Silk found, and broken manifests with the
  error.
- `silk plugin run <id>.<action>` runs an action here, in the foreground,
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

- `SILK_BIN_PATH`: the `silk` binary (call it, not `silk` from PATH).
- `SILK_SOCKET`: the core's socket.
- `SILK_PLUGIN_ID`, `SILK_PLUGIN_ROOT` (the folder),
  `SILK_PLUGIN_CONFIG_DIR`, `SILK_PLUGIN_STATE_DIR` (made for you).
- Actions: `SILK_PLUGIN_ACTION_ID`, `SILK_PLUGIN_TERMINAL` (the focused
  terminal, if any), `SILK_PLUGIN_CWD` (its folder).
- Events: `SILK_PLUGIN_EVENT` (the name), `SILK_PLUGIN_EVENT_JSON` (the
  whole event), `SILK_PLUGIN_TERMINAL` (its terminal, like `t5`).
- Startup: `SILK_PLUGIN_EVENT=startup`.

## What commands can do (the `silk` CLI)

`"$SILK_BIN_PATH" --help` lists everything. Common:

- `silk ls` (JSON list of terminals), `silk get <t>`, `silk read <t>`
- `silk run --bg [--name N] [--cwd DIR] -- <cmd...>`: a terminal that
  keeps running. Always `--bg` in scripts: without it, `run` attaches and
  blocks.
- `silk send <t> <text>`, `silk keys <t> ...`, `silk wait <t> ...`
- `silk kill <t>`, `silk rm <t>`, `silk label <t> ...`
- `silk status <state> --t <t> --app A --msg M`: show an agent state on
  a terminal (badge, sidebar card, notification).
- `silk do <action> [--t T]`: run a window action in the open Silk
  window (the window of terminal T, or of the calling terminal, else the
  front one): `new_tab`, `new_split:right`, `open_space:<preset>`,
  `start_agent:claude`, `toggle_panel:changes`, `goto_space:2`... Fails
  with "no Silk window is open" when there is none.

## Steps

1. Make the folder and manifest; keep scripts small and executable
   (`chmod +x`), with a shebang.
2. Check it: `silk plugin list` must show it without "broken".
3. Try an action: `silk plugin run <id>.<action>`.
4. Tell the user to reload Silk's config (Cmd+Shift+,) so the palette
   shows new actions. Event and startup hooks run in the core; they apply
   to events after the plugin exists.

Never write secrets into the manifest; read them from the environment or
`SILK_PLUGIN_CONFIG_DIR`.
