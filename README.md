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

Normal mode (focus not in a text field):

| Key | Action |
|---|---|
| `o` / `O` | Command line: open in current tab / new tab |
| `go` | Command line prefilled with the current URL |
| `J` / `K`, `gt` | Next / previous tab, next tab |
| `x` / `X` | Close tab / reopen last closed (last 10 kept) |

Command line: Enter opens, Esc closes. Input that is a URL, `host.tld[/...]` or `localhost[:port]` is opened (`https://` added when there's no scheme); anything else is a Google search.

Menu:

| Key | Action |
|---|---|
| Cmd-T | Command line, new tab |
| Cmd-L | Command line prefilled with the current URL |
| Cmd-W | Close tab (quits on the last one) |
| Cmd-Q | Quit |
| Cmd-C / V / X / A, Cmd-Z | Edit |
| Ctrl-Cmd-F | Fullscreen |

Clicking a tab in the strip switches to it.

## Security

- Only `http`, `https` and `about:blank` navigations are allowed, in every frame; refusals are logged to stderr.
- Camera and microphone requests are denied.
- Web inspector is on in debug builds only.
