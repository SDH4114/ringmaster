---
name: ringmaster-plugin
description: "Use when the user asks to make, change, install or debug a plugin (a mod) for the Ringmaster terminal (macOS): a folder with ring-plugin.toml that adds command palette actions, panes, startup tasks or hooks on agent and terminal events. Plugins extend Ringmaster without touching its code."
---

# Ringmaster plugins

A plugin is a folder with a `ring-plugin.toml` manifest and commands in
any language. Ringmaster runs the commands as separate processes; they talk
back through the `ring` CLI. That CLI is the whole plugin API: there is no
other way in, so a plugin can't break Ringmaster itself. At worst it is
listed as broken or its command fails.

## Rules

- Change only the plugin's own folder (and its `RING_PLUGIN_CONFIG_DIR` /
  `RING_PLUGIN_STATE_DIR`). Never edit Ringmaster's source, its app bundle,
  `config.toml`, other plugins or the core's files. If a wish needs a change
  to Ringmaster itself, say so and stop.
- Call `"$RING_BIN_PATH"`, not `ring` from PATH (it may be another
  version or missing).
- In scripts, always `ring run --bg ...`: without `--bg`, `run` attaches
  and blocks.
- Event hooks run for every matching event: keep them quick, never wait for
  input, start long work in the background (`ring run --bg`).
- Never `ring core stop`, `ring kill` or `ring rm` terminals the plugin
  didn't start (the user's agents run there).
- No secrets in the manifest or scripts: read them from the environment or
  a file in `RING_PLUGIN_CONFIG_DIR`.

## Workflow

1. **Make it**: `"$RING_BIN_PATH" plugin new <id>` makes a working plugin in
   `~/.config/ringmaster/plugins/<id>/` (one action, one event hook, both
   scripts executable). To develop elsewhere:
   `plugin new <id> --dir <folder>`, then `plugin link <folder>`.
   Ids: letters, digits, `. - _ :` (like `me.tools`).
2. **Edit** the manifest and scripts (below). Delete what the plugin
   doesn't need.
3. **Check**: `"$RING_BIN_PATH" plugin check <id>` must print `ok`. It
   names every problem: manifest errors, scripts that are missing, not
   executable or without a `#!` line, programs not on PATH, hooks on events
   that never come. Fix them all; don't hand over a plugin that fails it.
4. **Try**: `"$RING_BIN_PATH" plugin run <id>.<action>` runs an action in
   the foreground with its output. For hooks, run the script by hand with
   the environment set (`RING_PLUGIN_EVENT=agent.done ./on-done.sh`), then
   read what real events did with `"$RING_BIN_PATH" plugin log <id>`.
5. **Hand over**: a plugin you made or linked is off until the user turns
   it on: Window > MCP, Skills and Plugins… (`ring extensions plugins`). It
   shows them every command the plugin runs. Say what each one is for; don't
   turn it on yourself. Then the palette (Cmd+Shift+P) has its actions and
   panes and its hooks run; startup commands run when the core starts.

`plugin list` shows every plugin with its actions, panes and hooks, and
broken ones with the error. `plugin unlink <id>` removes a linked one.

## Manifest

```toml
id = "me.tools"            # unique; the folder name for installed ones
name = "Tools"
version = "0.1.0"
description = "What it does"   # optional

[[actions]]                # command palette; keybind: plugin:me.tools.hello
id = "hello"
title = "Tools: say hello"
command = ["./hello.sh"]

[[panes]]                  # a terminal running the command, from the palette;
id = "board"               # keybind: plugin_pane:me.tools.board
title = "Project board"
placement = "split"        # or "tab"
command = ["./board.py"]

[[events]]                 # the core runs these
on = "agent.blocked"
command = ["./notify.sh"]

[[startup]]                # once, when the core starts
command = ["./restore.sh"]
```

Unknown keys are an error. `command` is an argv list run in the plugin
folder: `./script` for the plugin's own files, a bare name (`python3`)
from PATH. Use `["sh", "-c", "..."]` for pipes.

Events (`on`): `terminal.created`, `terminal.exited`, `agent.status`
(every status report), `agent.idle`, `agent.working`, `agent.done`,
`agent.blocked`, `agent.error`.

A user's keybind can run an action or open a pane:
`keybind = super+shift+h=plugin:me.tools.hello` in config.toml (the user
adds it; see the ringmaster-commands skill).

## Environment the commands get

- Always: `RING_BIN_PATH` (the `ring` binary), `RING_SOCKET`,
  `RING_PLUGIN_ID`, `RING_PLUGIN_ROOT` (the folder),
  `RING_PLUGIN_CONFIG_DIR`, `RING_PLUGIN_STATE_DIR` (both made for you).
- Actions: `RING_PLUGIN_ACTION_ID`, `RING_PLUGIN_TERMINAL` (the focused
  terminal, like `t5`, if any), `RING_PLUGIN_CWD` (its folder).
- Events: `RING_PLUGIN_EVENT` (the name), `RING_PLUGIN_EVENT_JSON` (the
  whole event), `RING_PLUGIN_TERMINAL` (its terminal).
- Startup: `RING_PLUGIN_EVENT=startup`.

Hook and startup output goes to the plugin's log (`plugin log <id>`).

## What commands can do (the `ring` CLI)

`"$RING_BIN_PATH" --help` lists everything. The useful parts:

| Want | Command |
| --- | --- |
| list terminals / one terminal | `ring ls` (JSON), `ring get <t>` |
| read a screen | `ring read <t> [--lines N]` |
| start something that keeps running | `ring run --bg [--name N] [--cwd DIR] -- cmd...` |
| start an agent from a template | `ring run --bg --name N <template> "task"` |
| type into a terminal | `ring send <t> <text>`, `ring keys <t> enter` |
| wait for a terminal | `ring wait <t> [--output TEXT] [--timeout S]` |
| stop an agent's turn | `ring interrupt <t>` |
| tag a terminal (shown in the sidebar) | `ring label <t> key=value` |
| show a state: badge, sidebar card, toast | `ring status done --t <t> --app A --msg M` |
| do anything a keybind can, in the window | `ring do <action> [--t T]` |
| see windows, spaces, tabs, panes | `ring window` (JSON) |
| follow every change | `ring events` (JSON lines) |

`ring do` takes keybind actions: `new_tab`, `new_split:right`,
`open_space:<preset>`, `start_agent:claude`, `toggle_panel:changes`,
`goto_space:2`, `toggle_sidebar`... It fails with "no Ringmaster window is
open" when there is none.

## Recipes

Say when an agent needs you, in a log you can grep:

```sh
#!/bin/sh
# [[events]] on = "agent.blocked", command = ["./blocked.sh"]
set -u
msg=$(printf '%s' "$RING_PLUGIN_EVENT_JSON" | python3 -c 'import json,sys; print(json.load(sys.stdin).get("status",{}).get("msg",""))')
echo "$(date '+%F %T') ${RING_PLUGIN_TERMINAL:-?} $msg" >> "$RING_PLUGIN_STATE_DIR/blocked.log"
```

A palette action that runs tests next to the focused terminal:

```sh
#!/bin/sh
# [[actions]] id = "test", command = ["./test.sh"]
set -eu
cd "${RING_PLUGIN_CWD:-$PWD}"
"$RING_BIN_PATH" run --bg --name tests --cwd "$PWD" -- sh -c 'cargo test; exec $SHELL'
"$RING_BIN_PATH" do new_split:right >/dev/null 2>&1 || true
```

A pane with a live view (any program that draws in a terminal):

```toml
[[panes]]
id = "agents"
title = "Agents"
placement = "split"
command = ["sh", "-c", "while true; do clear; \"$RING_BIN_PATH\" ls; sleep 2; done"]
```

## When it doesn't work

- Not in `plugin list`: the folder isn't in `~/.config/ringmaster/plugins/`
  (or `$RING_CONFIG_DIR/plugins/`), or its manifest isn't named
  `ring-plugin.toml`.
- "broken" in the list: read the error; `plugin check` says more.
- Action missing from the palette: the user hasn't reloaded (Cmd+Shift+,).
- Hook never runs: check the `on` name (`plugin check`), then
  `plugin log <id>`; hooks need the core (`ring core status`).
