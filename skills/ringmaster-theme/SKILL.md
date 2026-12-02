---
name: ringmaster-theme
description: "Use when the user asks to make, change or install a color theme for the Ringmaster terminal (macOS): a theme file in ~/.config/ringmaster/themes, the `theme` setting, or `[colors]` overrides in config.toml."
---

# Ringmaster themes

Ringmaster is a terminal for macOS. A theme is a TOML file of colors.

## Where things live

- Config folder: `~/.config/ringmaster/` (or `$RING_CONFIG_DIR` if set).
- Your themes: `~/.config/ringmaster/themes/<name>.toml`.
- The active theme: `theme = "<name>"` in `~/.config/ringmaster/config.toml`.
- Built-in themes: `ring`, `ring-light`, `ember`, `graphite`, `gruvbox-dark`,
  `gruvbox-light`, `catppuccin-mocha`, `catppuccin-latte`, `tokyonight`,
  `dracula`, `nord`, `rose-pine`, `kanagawa`, `everforest`, `one-dark`,
  `solarized-dark`, `solarized-light`.
- `ring +list-themes` lists built-in themes and the user's own.

## Theme file

Every key is optional; a missing key comes from the `ring` theme. Colors
are `#rrggbb`. `palette` is the 16 ANSI colors: 0-7 normal (black, red,
green, yellow, blue, magenta, cyan, white), 8-15 bright.

```toml
background = "#120d0f"
foreground = "#e8dcdc"
cursor = "#e5383b"
cursor_text = "#120d0f"
selection_background = "#5c1a1f"
selection_foreground = "#ffffff"
split_divider = "#3a2a2e"
palette = [
  "#1c1517", "#e5383b", "#8fbf7f", "#e9b872", "#7f9fbf", "#c97fa9", "#7fbfb5", "#d8cccc",
  "#5a4a4e", "#ff5c5f", "#a8d898", "#ffd28f", "#9fbfe0", "#e5a0c8", "#a0e0d5", "#ffffff",
]
```

Unknown keys are an error (the theme then falls back to `ring`), so use
only the keys above.

The sidebar, tab row and agent marks take their colors from the theme:
the interface background is `background` mixed 5% toward `foreground`;
red alerts use palette 9, "done" palette 10, "working" palette 11. Keep
those three readable on the background.

## Small changes without a new theme

A `[colors]` table in `config.toml` overrides keys of the active theme:

```toml
theme = "nord"

[colors]
cursor = "#ff5c5f"
```

## Steps

1. Pick a short lowercase name (`my-dusk`), not one of the built-ins.
2. Write `~/.config/ringmaster/themes/<name>.toml`. Check that it parses
   (for example `python3 -c 'import tomllib,sys; tomllib.load(open(sys.argv[1],"rb"))' <file>`)
   and that `palette` has exactly 16 entries.
3. Only if the user wants it active: set `theme = "<name>"` in
   `config.toml`, changing that one line and nothing else.
4. Tell the user to reload with Cmd+Shift+, (or pick it in View > Theme,
   or in Settings with Cmd+,). Text contrast: foreground on background
   should stay clearly readable (aim for a contrast ratio of 7 or more).

Window transparency is not part of a theme: it is `background_opacity`
(0.9 by default) and `background_blur` in `config.toml`.
