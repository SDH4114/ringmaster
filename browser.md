# Browser

Built (asked for after being postponed): `ring browse`, a page in a pane with notes for an agent. See [docs/browser.md](docs/browser.md).

Engine: **WKWebView** (the system's WebKit) through `objc2-web-kit`, not `wry` (the window is winit's; only a subview was needed). Never Chromium.

## Why not Gecko / Firefox
- Gecko has no desktop embedding API anymore (Mozilla dropped embedding years ago). GeckoView exists, but only for Android.
- Using Gecko would mean forking Firefox's source: millions of lines of C++, multi-hour builds.
- Launching Firefox as a separate app is possible, but macOS does not let one app embed another app's window.

## Later, maybe
- **Servo**: written in Rust and built for embedding, but less mature; some sites would break.
- Linux (WebKitGTK would add GTK; today `ring browse` opens the system's browser there).
- Screenshots in notes, find in page, zoom, file uploads, history in the address field.
