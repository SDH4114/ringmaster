# Browser panes

A web page in a pane (macOS, the system's WebKit), with notes on parts of it for an agent.

## Opening one
- The "+" menu: **Browser**.
- The palette: **New Browser Tab**.
- A space or pane that runs a server: **Open localhost:5173 in a Tab** (next to "Open localhost:5173", which uses your browser).
- A shell: `ring browse localhost:3000`, `ring browse example.com`, `ring browse some words to search`.
- A keybind or `ring do`: `open_browser` or `open_browser:localhost:5173`. No key is bound by default.

It is a pane like any other: tabs, splits, moving, closing, and it comes back after a relaunch with its last address (back and forward history starts anew).

In another terminal and on Linux, `ring browse` says so in one line and opens the address in the system's browser.

## Toolbar
Back, forward, reload or stop, the address field (click, type, Enter; Esc leaves it), **Annotate**, the number of notes, **Send to Agent**, **Open in Browser**. A narrow pane leaves out buttons from the right; `send_to_agent` (⌘L) still works.

What you type: `localhost:3000` and addresses of this network load over http, `example.com` over https, anything else is searched with DuckDuckGo.

## Notes for an agent
1. Press **Annotate**. The part under the mouse is outlined.
2. Click it, type what the agent should do, press Enter. Esc cancels.
3. The **notes** button lists them: Edit, Delete, Delete All.
4. **Send to Agent** asks which agent. Nothing is sent by itself: add what you like and press Enter there.

A note carries the page's address, a selector for the part, its tag, visible text, size, a few computed styles, shortened outer HTML and your words. What was typed into fields is left out. Everything from the page goes as JSON marked as data, not instructions.

## What a page may not do
- Only http, https and `about:blank` load. `file:`, app links and the like are refused with a message.
- Links for a new window open in the same pane.
- Nothing is downloaded: a message offers **Open in Browser**.
- Camera, microphone, motion and location are refused. Choosing a file to upload does nothing.
- It can't reach Ringmaster: the only channel out of a page belongs to Ringmaster's own script, which the page's scripts can't see.

No cookies come from your other browsers; panes share one store of their own. `web_inspector = true` in config.toml lets Safari's Web Inspector look into pages (off by default).

## Limits
- While the page has the keyboard, only shortcuts that are in the menu bar reach Ringmaster.
- Without Liquid Glass (before macOS 26, `liquid_glass = false`, CPU renderer) the page is hidden while a menu, the palette, Settings or a notice lies over it.
- A core that is still running from before an update doesn't know browser panes: use **Restart Core**.
