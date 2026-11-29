# Ideas (not in the MVP)

Silk = fixed core + user layer. Users change everything outside the core through plain files in `~/.config/silk/`.

## Customization
- **Mods**: done as plugins (feat/herdr, `silk-plugin.toml`). Still open: `on_key`/`on_output` hooks inside the window, which would need an in-process language (Lua via `mlua`).
- **Theme gallery** + `silk +list-themes`; auto light/dark switch with macOS appearance.
- **Layouts**: saved tabs/splits per project, opened with one command.
- **Status bar segments** defined in config: git branch, time, battery, current dir.
- **Command palette** (`super+shift+p`): entries come from built-in Actions, user Actions and mods.
- **`~/.config/silk/AGENTS.md`** so the user's AI agent knows how to edit their config.

## Agents
- Agent status per tab (working / done / waiting on you), reported through an escape sequence.
- Notifications when a long command or agent finishes.

## Terminal features (phase 2)
- Done in v0.4: tabs, windows in one process, search, jump to prompt, mouse reporting, links.
- Done in v0.5: command palette, quick terminal, undo/redo close, key sequences, global hotkeys, kitty keyboard.
- Done in v1.0: key tables, confirm close, window restore, real italic, ligatures, color emoji, kitty graphics, background opacity/blur, inspector.
- Kitty graphics extras: shared memory (`t=s`), zlib (`o=z`), animation, unicode placeholders, images below text (`z<0`).
- Emoji sequences (ZWJ families, flags, skin tones) and combining characters: needs grapheme clusters in cells.
- Kitty images and reflow: when a pane gets narrower or wider, image placements stay on their old absolute lines; move them with the text they belong to.
- GPU rendering with `wgpu`.
- Shell integration for fish/nu; cursor shape at the prompt; ssh wrapper like Ghostty.
