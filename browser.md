# Browser (postponed)

Not part of the MVP. Notes for later.

## Why not Gecko / Firefox
- Gecko has no desktop embedding API anymore (Mozilla dropped embedding years ago). GeckoView exists, but only for Android.
- Using Gecko would mean forking Firefox's source: millions of lines of C++, multi-hour builds.
- Launching Firefox as a separate app is possible, but macOS does not let one app embed another app's window.

## Options when we get here
- **WKWebView** (macOS system WebKit) via the `wry` crate: works today, tiny binary cost, no Chromium.
- **Servo**: browser engine written in Rust and built for embedding. Fits the project, but less mature; some sites will break.

Decision: no Chromium. Start with WKWebView, keep an eye on Servo.
