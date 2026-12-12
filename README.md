# quill

A minimal, keyboard-driven browser for macOS (Apple Silicon), built on wry/tao (WKWebView).

## Build and run

    cargo build
    cargo run
    cargo run -- example.com     # optional start URL; https:// added when no scheme

Requires macOS 14+ (named persistent WebKit data store).

## Data

- `~/Library/Application Support/quill/`: quill's own files (history, control socket; later milestones).
- Cookies, localStorage etc. live in a fixed-UUID WebKit data store that WebKit manages under `~/Library/WebKit/`. macOS doesn't let a WKWebView keep them in a custom folder.

## Keybindings

| Key | Action |
|---|---|
| Cmd-Q | Quit |
| Cmd-W | Close tab (quits while there is only one) |
| Cmd-C / V / X / A, Cmd-Z | Edit |
| Ctrl-Cmd-F | Fullscreen |

## Security

- Only `http`, `https` and `about:blank` navigations are allowed, in every frame; refusals are logged to stderr.
- Camera and microphone requests are denied.
- Web inspector is on in debug builds only.
