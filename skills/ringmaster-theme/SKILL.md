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

Every key is optional; a missing key comes from the `ringmaster` theme. Colors
are `#rrggbb`. `palette` is the 16 ANSI colors: 0-7 normal (black, red,
green, yellow, blue, magenta, cyan, white), 8-15 bright.

```toml
background = "#0d0c0a"
foreground = "#efe7d4"
cursor = "#f2c14e"
cursor_text = "#0d0c0a"
selection_background = "#4d3d12"
selection_foreground = "#fff8e6"
split_divider = "#2f2a1f"
accent = "#eab843"
palette = [
  "#1c1a15", "#e5584f", "#9fc46b", "#f2c14e", "#7aa2d6", "#c993d8", "#6fc3b8", "#d9d0bc",
  "#5e5749", "#ff6e64", "#b8dc84", "#ffd772", "#9cbcec", "#dcaef0", "#8fdccf", "#ffffff",
]
```

Unknown keys are an error (the theme then falls back to `ringmaster`), so use
only the keys above.

The sidebar, tab row and agent marks take their colors from the theme:
the interface background is `background` mixed 5% toward `foreground`;
red alerts use palette 9, "done" palette 10, "working" palette 11. Keep
those three readable on the background. `accent` colors selections,
switches and default buttons (text on it turns black or white by its
brightness); leave it out to follow the macOS accent color.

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
