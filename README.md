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

Normal mode is when focus isn't in a text field. Focusing a text field (by click or by the page) switches to insert mode, shown as `[insert]` in the window title; Esc leaves it.

| Key | Action |
|---|---|
| `o` / `O` | Command line: open in current tab / new tab |
| `go` | Command line prefilled with the current URL |
| `J` / `K`, `gt` | Next / previous tab, next tab |
| `x` / `X` | Close tab / reopen last closed (last 10 kept) |
| `j` / `k` | Scroll down / up |
| `d` / `u` | Half page down / up |
| `gg` / `G` | Top / bottom |
| `H` / `L` | Back / forward |
| `r` | Reload |
| `yy` | Copy the current URL |
| `f` / `F` | Hints: click / open link in a background tab |

Space is the leader: it opens a popup listing its keys. Pausing half a second after `g` shows the `g` keys the same way. Esc closes the popup.

| Leader | Action |
|---|---|
| `SPC o` / `SPC O` | Open / tab open |
| `SPC e` | Edit URL |
| `SPC t` / `SPC T` | Next / previous tab |
| `SPC x` / `SPC u` | Close tab / reopen closed tab |
| `SPC h` / `SPC l` | Back / forward |
| `SPC r` | Reload |
| `SPC y` | Copy URL |
| `SPC f` / `SPC F` | Hints: click / background tab |

Command line: shows `open:` (current tab) or `tabOpen:` (new tab). Enter opens, Esc closes. Input that is a URL, `host.tld[/...]` or `localhost[:port]` is opened (`https://` added when there's no scheme); anything else is a Google search.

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

Hints are home-row labels (`asdfghjkl`); type one to follow it, Backspace to undo a letter, Esc to cancel. Links inside open shadow roots are included.

Links with `target=_blank` and `window.open()` open in a new tab.

## Security

- Only `http`, `https` and `about:blank` navigations are allowed, in every frame; refusals are logged to stderr.
- Camera and microphone requests are denied.
- Web inspector is on in debug builds only.
