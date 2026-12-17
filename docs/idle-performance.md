# Idle performance investigation — 2026-12-17

## Live baseline

Inspected the existing `/Applications/Ringmaster.app` 1.5.0, PID 83563,
without launching another GUI, signalling it, attaching a debugger, or
changing its configuration. Commands:

```sh
sample 83563 5 -file /tmp/ring-perf-before.sample.txt
footprint 83563
top -l 2 -pid 83563 -stats pid,cpu,idlew,mem
```

- `footprint`: 530 MB, peak 646 MB. IOSurface 207 MB, unmapped graphics
  footprint 113 MB, IOAccelerator graphics 25 MB. Malloc Small 132 MB,
  Malloc Large 25 MB. This does not establish a scrollback leak: graphics
  account for about 345 MB. No allocation ownership beyond these categories
  was measured.
- The non-initial `top` interval reported 4.2% CPU, 530 MB, IDLEW 414.
  A later `top -l 4` on the **same unmodified installed app** reported
  5.9%, 6.5%, 8.3% CPU and 533, 533, 523 MB; IDLEW remained 462 across
  those samples. These raw IDLEW values are not a measured wakeup rate
  reduction. Activity and machine load were not controlled.
- `sample`: `ring-render` blocked in `pthread_cond_wait` in 3267 of 3351
  samples. Main-thread stacks include full terminal rendering, glyph/scene
  construction, sidebar rebuilding and filesystem/process lookups. The
  usage poller slept throughout all 3351 samples.

The user's Activity Monitor observation (10.4% CPU, 215 idle wakeups,
Energy Impact 163, 524 MB, App Nap No) describes another observation window.
The measurements above reproduce recurring idle work but cannot establish
an App Nap or energy-impact change.

## Causes and changes

1. `anything_spins` considered every pane, including hidden tabs, then
   requested redraws of every open window at 10 Hz. The whole terminal
   and sidebar were rebuilt even if the animated mark was elsewhere.
   `Win.spins` now records marks in the drawn headers/tab row and sidebar
   agent cards that fit the viewport. Only visible windows with marks
   request animation redraws. Visible spinner cadence remains 10 Hz.
2. Cursor and kitty animation timers could remain active for covered
   windows. Appearance frames also requested a wake after occlusion made
   drawing a no-op. Covered windows now suspend these animation wakes;
   exposing a window requests a fresh frame and settles elapsed animation.
   The pure `animation_due` scheduler clears inactive deadlines, does not
   postpone deadlines on unrelated events and does not catch up missed frames.
3. A visible spinner still requires chrome redraws. `Renderer::draw` now
   compares the exact visible cells and rendering inputs and reuses the
   terminal primitives when unchanged. No hash collision can produce stale
   text. Font metrics, theme, selection, search, cursor, viewport, geometry,
   opacity and layer changes invalidate the drawing. CPU frames, kitty
   images and transformed frames use the existing drawing path. Up to four
   text-pane drawings are retained, with at most 4 MiB of vector payload per
   renderer; glyph masks/pictures are shared rather than copied.
4. Every output chunk previously scheduled a delayed permission check,
   including shell prompts and panes kept only for Undo. Only live window
   panes now schedule checks, and known shell prompts skip them unless an
   agent status or an earlier screen dialog needs checking. Programs without
   shell integration retain detection. Checks still coalesce output at
   200 ms; foreground-process lookup stays in the delayed check. The shared
   `find_dialog` scanner now borrows lines and iterates choices instead of
   allocating strings and a choice vector for every scan. This also reduces
   allocations in the core's helper checks without changing approval rules.

The Metal thread already waits on a condition variable and has one pending
scene per window. Scene clones share mask/picture pixels through `Arc`.
Neither was an unbounded per-frame pixel copy. No change to Metal's thread,
atlases or scrollback limits was justified by this sample. Theme (2 s),
sidebar/core (3 s), and usage (5 s loop; actual reads 30/60/300 s) polling
remain; these are much slower than the unnecessary animation redraws.

## Headless comparison and checks

`repeated_terminal_redraw_cost` compares the old uncached terminal drawing
path with repeated cached drawing, using the same warmed renderer and a
160×50 text grid. It creates no window and performs no presentation.
In the project's test profile (`opt-level = 1`, optimized dependencies):

| 200 text-pane redraws | Uncached | Cached |
| --- | ---: | ---: |
| Focused test run | 60.67 ms | 4.98 ms |
| During the full suite | 66.98 ms | 5.29 ms |

This is approximately 12× less time for the **terminal drawing portion**,
not a 12× app-wide CPU or energy reduction. The benchmark asserts no timing
threshold, so load does not make correctness tests flaky.

Regression tests compare every primitive field against the uncached path
through selections, search/link highlights, cursor changes, alternate-screen
switches, scrolling, themes, scaling, resizing, opacity, layers and motion.
Additional checks cover image bypass, cache bounds, shell-prompt scheduling,
and inactive/late animation deadlines.

Verified on macOS: `cargo fmt`, `cargo clippy --all-targets -- -D warnings`,
and `cargo test` all passed (415 passed, zero failed or ignored).

Run the checks with temporary configuration and a short isolated socket:

```sh
export CLAUDE_CONFIG_DIR=/tmp/rP/claude CODEX_HOME=/tmp/rP/codex
export RING_CONFIG_DIR=/tmp/rP/config RING_STATE_DIR=/tmp/rP/state
export RING_SOCKET=/tmp/rP/c.sock
cargo fmt
cargo clippy --all-targets -- -D warnings
cargo test
cargo test repeated_terminal_redraw_cost -- --nocapture
```

There is **no live after measurement**: PID 83563 continues running its
original binary. A comparable after CPU/wakeup/footprint measurement needs
a user-controlled restart into the patched build with the same windows,
agents and screen state. No app-wide memory decrease is claimed; the new
bounded text cache trades a small amount of memory for less redraw work.
