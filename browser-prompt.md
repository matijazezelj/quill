# Project: minimal keyboard-driven browser for macOS (Rust)

You are building a minimalist, qutebrowser-style web browser in Rust for macOS (Apple Silicon). It is a personal daily driver for a senior infra/security engineer. Keep it small, readable and boring. No extensions, no plugin system, no settings UI.

## Working rules (read first)

- **Ask before guessing.** If a requirement is ambiguous, two reasonable designs exist, or you are about to add a dependency not listed here, stop and ask me. Explain the tradeoff in 2–4 lines and recommend one option. Do not silently pick.
- **Before writing any code, ask me the questions in "Open questions" below** and wait for answers.
- **Do not write crate APIs from memory.** wry, tao, muda and especially objc2 / objc2-web-kit / objc2-app-kit have churned heavily between versions. Pin exact versions in Cargo.toml, then check docs.rs for *that* version before using an API. If a compile error points at an API mismatch, look it up rather than trial-and-error.
- Work milestone by milestone. At the end of each one: `cargo build`, `cargo clippy -- -D warnings` and `cargo fmt` all pass, I can manually check the acceptance criteria, and you commit with a clear message. Don't start the next milestone until I confirm.
- Keep `unsafe` minimal, isolated in a `macos/` module, with a `// SAFETY:` comment on each block.
- Prefer fewer files and fewer abstractions. No traits or generics "for later".
- Keep a short README.md up to date: build, run, keybindings, socket protocol.

## Stack

- **wry + tao** for windowing and WKWebView. One window; each tab is a child webview (`build_as_child`); switching tabs = visibility + bounds.
- **muda** for the native menu bar and Cmd-shortcuts (Cmd-Q, Cmd-W, Cmd-T, Cmd-L, Cmd-C/V/X/A, Cmd-+/-, fullscreen).
- **objc2 / objc2-web-kit / objc2-foundation / objc2-app-kit**, only where wry doesn't expose something. Reach the raw `WKWebView` via `WebViewExtMacOS`.
- **tokio** (current-thread runtime on its own thread) for the control socket. **serde / serde_json** for the protocol.
- **rusqlite** (bundled) for history.
- **directories** for paths. Data lives under `~/Library/Application Support/<name>/`.
- Nothing else without asking.

## Architecture constraints

- **WebKit objects are touched only on the main thread.** All external input (socket commands, IPC messages from injected JS) becomes a `UserEvent` enum, delivered through tao's `EventLoopProxy::send_event` and handled in the event loop. No locks around webviews.
- A single `Browser` struct owns the window, an ordered `Vec<Tab>` and the active index. Each `Tab` has a stable numeric id (monotonic, never reused), its webview, and its last known title and URL.
- Cookies, localStorage and so on persist across restarts (persistent data store under the app data dir), and the same store is shared by all tabs.
- The window resize handler re-lays-out every webview.

## Injected JS (one initialization script, in `assets/inject.js`, embedded with `include_str!`)

- **Mode tracking:** `normal` vs `insert`. Insert = focus is in an input, textarea, select or contenteditable (including inside open shadow roots). Esc in insert mode → blur and go to normal. Clicking into a field → insert. Report mode changes to Rust via the IPC handler.
- **Key capture in normal mode only:** handle single keys and short sequences (`gg`, `gt`) with a 1 s timeout. Don't capture keys that have Cmd/Ctrl modifiers; let the menu handle those. Send recognized commands to Rust via IPC as JSON `{ "cmd": "...", ... }`. Never block typing in insert mode.
- **Hint mode (`f` / `F`):** label visible clickable elements (a[href], button, input, [role=button], [onclick], summary, label) with home-row letter hints, as short as possible and drawn in a fixed-position overlay. Typing filters; a unique match clicks it (`f`) or opens it in a new background tab (`F`, via IPC → Rust). Esc cancels.
- Scrolling (`j k d u gg G`) is done in JS with `window.scrollBy` / `scrollTo`, smooth=off.
- Treat every IPC message as untrusted: page JS can call it. Validate the `cmd` against an allowlist in Rust, cap string lengths, and only accept `http(s)` / `about:blank` URLs for open commands.

## Keybindings (normal mode)

| Key | Action |
|---|---|
| `o` / `O` | Open the command line (address bar overlay): current tab / new tab |
| `go` | Command line prefilled with the current URL |
| `J` / `K` | Next / previous tab |
| `gt` | Next tab (alias) |
| `d` / `u` | Half page down / up |
| `j` / `k` | Scroll down / up |
| `gg` / `G` | Top / bottom |
| `H` / `L` | Back / forward |
| `r` | Reload |
| `x` | Close tab |
| `X` | Reopen last closed tab (keep a stack of the last 10 URLs) |
| `f` / `F` | Hints: click / open in background tab |
| `yy` | Copy the current URL to the clipboard |
| `/` | Find in page (stretch, ask me before implementing) |

**Command line overlay:** a minimal input bar at the bottom of the window, drawn as its own small child webview over the active tab, so it never lives inside page DOM. Enter navigates; Esc closes. Input rule: if it parses as a URL or looks like `host.tld[/...]` or `localhost[:port]`, open it (adding `https://` when there's no scheme); otherwise search with the configured search engine.

## Control socket (for Raycast)

- Unix socket at `~/Library/Application Support/<name>/ctl.sock`, created with mode `0600`. Delete a stale socket on start and remove it on clean exit.
- Newline-delimited JSON: one request per line, one response per line. Every request has an `id`; every response echoes it with either `ok: true` and data, or `ok: false` and an `error`.
- Commands:
  - `open {url, new_tab: bool}`: same URL/search rule as the command line
  - `list_tabs` → `[{id, title, url, active}]`
  - `focus_tab {id}`: also activate the app and bring the window to the front
  - `close_tab {id}`
  - `back`, `forward`, `reload`: act on the active tab
  - `history_search {query, limit}`: optional; Raycast may read SQLite directly instead (ask me)
- Document the protocol in the README with example `socat` / `nc -U` calls.

## History

- SQLite at `<data dir>/history.db`, table `visits(url, title, visited_at)`, inserted on navigation commit (title updated when it changes). Index on `visited_at` and `url`. No other tracking.

## Security requirements

- Only `http`, `https` and `about:blank` navigations go through. Refuse `file://`, `javascript:` and custom schemes, and log refusals to stderr.
- No remote content in the browser's own UI (command line, hints).
- The socket is unix-only, `0600`, and never TCP.
- Permission prompts (camera, mic, geolocation, notifications) default to **deny** until a later milestone adds a prompt.
- Developer tools are enabled only in debug builds.

## Milestones

1. **Skeleton:** one window, one webview loading a start page, the menu bar with Cmd-Q / Cmd-W, persistent data store. *Accept:* log into a site, quit, relaunch, still logged in.
2. **Tabs + command line:** tab model, `o O go J K x X`, the command-line overlay with the URL/search rule, and the window title showing `[n/total] page title`. *Accept:* open 5 tabs, cycle, close, reopen.
3. **Modes + navigation keys:** inject.js with mode tracking and scroll/history keys, plus `yy`. *Accept:* typing in a GitHub search box never triggers bindings; Esc returns to normal.
4. **Hints:** `f` / `F`. *Accept:* works on HN, GitHub and Wikipedia, including links inside open shadow DOM.
5. **Control socket + history.** *Accept:* every command works via `nc -U`; history rows appear.
6. **Raycast extension:** in `raycast/`, TypeScript using `@raycast/api`. Commands: *Open URL* (form or argument → `open`), *Search Tabs* (List from `list_tabs`, Enter = `focus_tab`, ⌘⌫ = `close_tab`), *Search History* (List). Use Node's `net` module to talk to the socket and handle "browser not running" gracefully. *Accept:* `npm run dev` loads it in Raycast and all commands work.
7. **App bundle:** `cargo-bundle` or a small script producing `<name>.app` with a bundle ID and `CFBundleURLTypes` for http/https so it can be the default browser. Handle URLs opened by macOS (Apple Event / `open -a`) → new tab. Ask me about signing.
8. **Later (ask before starting each one):** content blocking via `WKContentRuleList` (compile EasyList-converted JSON at startup), downloads via `WKDownload` to ~/Downloads, permission prompts, find in page, session restore.

## Open questions (ask me these before starting)

1. Browser name (used for the binary, bundle ID and data dir)?
2. Default search engine and start page (blank vs. a URL)?
3. Should the visible tab bar be hidden entirely (Raycast + window title only), shown as a minimal text strip, or replaced by macOS native window tabbing (one NSWindow per tab)? This changes the M2 design.
4. Should the Raycast extension read history.db directly with `useSQL` or go through the socket?
5. Session restore on launch: yes/no for v1?
6. Any keybinding changes from the table above?
