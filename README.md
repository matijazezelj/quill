# quill

A minimal, keyboard-driven browser for macOS (Apple Silicon) and Linux, built on wry/tao (WKWebView on macOS, WebKitGTK on Linux).

[Feature overview](https://matijazezelj.github.io/quill/) · [Download quill 0.7.0](https://github.com/matijazezelj/quill/releases/tag/v0.7.0)

**New in 0.7.0** — Sign in with a [passkey on your phone or a USB security key](#passkeys-and-security-keys), off by default, and see each site's icon in the tab strip.

![Three tabs with yellow link hints on the Rust homepage](docs/screenshots/hints.png)

Press `f`, then type the letters on a link to follow it. [See more screenshots](https://matijazezelj.github.io/quill/#screenshots).

On Apple Silicon Macs running macOS 15 or later, install from the [Homebrew tap](https://github.com/matijazezelj/homebrew-tap) with

    brew install --cask matijazezelj/tap/quill

The cask and Mac ZIP both install the same Developer ID signed app, notarised by Apple. See the [release notes](https://github.com/matijazezelj/quill/releases/latest) for first-launch instructions.

**Upgrading from 0.3.0 or earlier on macOS?** Quit quill and replace the app with the copy from `quill-0.7.0-macos-arm64.zip`. Starting with 0.3.1, the release app checks for [updates](#releases) automatically. Linux users can choose a [package or AppImage](#linux).

## Build and run

    cargo build
    cargo run
    cargo run -- example.com     # optional start URL; https:// added when no scheme

Requires macOS 15+ (the certificate popup, `g s`, uses Security APIs added in macOS 15), or Linux with WebKitGTK 2.40+ (`webkit2gtk-4.1`), GTK 3, GLib 2.70+, libfido2 and libdbus. See [Linux](#linux) for what differs there.

On macOS, run `scripts/build-libfido2.sh` once before `cargo build`, with cmake and pkg-config installed. It builds libfido2, for USB security keys, and the libcbor and LibreSSL it needs into `target/libfido2`, and `build.rs` links them into quill. `scripts/bundle.sh` does it by itself.

Keep the core browser executable under 8 MB (8,000,000 bytes). CI and packaging check the release executable on macOS and the stripped executable on Linux using `scripts/check-size.sh`. The budget excludes bundled block lists, icons and the updater framework.

## App bundle

    scripts/bundle.sh            # builds target/release/quill.app
    scripts/bundle.sh install    # also installs it to ~/Applications

Local builds are signed ad hoc. The app has the bundle ID `dev.quill.browser` and registers for http and https, so it can be set as the default browser (System Settings → Desktop & Dock → Default web browser). URLs handed over by macOS (links in other apps, `open -a quill https://…`) open in a new tab at the front, reusing a blank start tab. Other schemes are refused.

WebKit keeps the bundled app's cookies and site data in `~/Library/WebKit/dev.quill.browser/`, while the bare binary (`cargo run`) uses `~/Library/WebKit/quill/`. On its first install the script copies the binary's store into the app's folder (only if that folder doesn't exist yet), so logins carry over once; after that the two are separate. History, session and the control socket are shared, so only one of them can run at a time.

WebKit's own passkeys need Apple's restricted browser entitlement, which quill doesn't have. [Passkeys on a phone and USB security keys](#passkeys-and-security-keys) work instead, as experiments.

## Linux

Choose one x86-64 download from [GitHub Releases](https://github.com/matijazezelj/quill/releases). For 0.7.0, run the matching command in the download folder.

| Format | Install or run |
|---|---|
| Ubuntu / Debian | `sudo apt install ./quill_0.7.0-1_amd64.deb` |
| Fedora | `sudo dnf install ./quill-0.7.0-1.x86_64.rpm` |
| Arch | `sudo pacman -U ./quill-0.7.0-1-x86_64.pkg.tar.zst` |
| AppImage | `chmod +x quill-0.7.0-x86_64.AppImage && ./quill-0.7.0-x86_64.AppImage` |

All four ship the pinned block lists and use system WebKitGTK. The AppImage needs glibc 2.34+, GTK 3, WebKitGTK 4.1 (2.40+), libfido2, libdbus and GStreamer’s good plugins installed separately. If FUSE is unavailable, pass `--appimage-extract-and-run`. The Arch `PKGBUILD` lets you run `makepkg -si` in a clean directory. It verifies and repackages the release DEB.

To build from source instead, install Rust, Bash, curl, Python 3 and the development libraries above, then run

    scripts/install-linux.sh     # release build into ~/.local/bin, launcher entry, icon, block lists

The native packages and source installer add a launcher. Its entry (`quill.desktop`) registers quill for http and https, so it can be made the default browser (`xdg-settings set default-web-browser quill.desktop`). While quill runs, a second `quill <url>` hands the URL to it over the control socket, where it opens in a new tab, and exits. Arguments that start with `-` are ignored, so a launcher's options for other browsers (such as `--incognito`) aren't searched as text. Use `SPC p` inside quill to open a private tab.

Everything in this README applies, with these differences:

- Data is in `~/.local/share/quill/` (or `$XDG_DATA_HOME/quill/`): the same files as on macOS, plus `webkit/` with cookies, site data and cache. Compiled block lists are in `~/.cache/quill/content-filters/`.
- There is no menu bar. Its shortcuts are Ctrl-, (edit config), Ctrl-T (new tab), Ctrl-L (open location), Ctrl-W (close tab) and Ctrl-Q (quit, keeping the session).
- Downloads go to the XDG downloads folder (or `~/Downloads` when unset) and aren't marked: there is no Gatekeeper to check them.
- The Raycast extension and Sparkle updates are macOS only.
- The WebKit code is `src/linux.rs`. WebKitGTK doesn't say which frame a navigation is for, so the table under [Security](#security) is applied in two steps: every navigation must pass the subframe column when it's requested, and the main frame's must also pass its own column when its load starts, is redirected and gets its response.
- Sound and video need GStreamer's plugins: on Arch `gst-plugins-good` (`sudo pacman -S gst-plugins-good`), plus `gst-plugins-base`, `gst-plugins-bad` and `gst-libav` for more formats. Without them WebKitGTK ends the page's process when an audio element plays (it prints `GStreamer element autoaudiosink not found` first), which takes down ordinary sites such as news front pages, and WebKit's switches for turning media off don't prevent that. `gst-inspect-1.0 --exists autoaudiosink` tells whether the plugin is there. quill loads a page whose process ended again once, and shows a blank page instead if it ends again within a minute.
- A page that navigates itself to a `blob:` WebKit can't show gets no download: WebKitGTK ends such a download without writing anything. `blob:` and `data:` links with a `download` attribute ("export CSV") are saved as on macOS.
- `gs` lists the certificates the server sent, so the root is usually missing, and names each by its common name.

## Passkeys and security keys

Both work on macOS and Linux, as experiments, and are off by default. Turn on what you need in `config.toml` (Cmd-, or Ctrl-, opens it). A file from before 0.7.0 doesn't have these sections yet, so add them. Otherwise change `false` to `true`:

```toml
[passkeys]
enabled = true

[security_keys]
enabled = true
```

Then press `SPC R` and open the site in a new tab. If both are on, quill asks which to use. Its prompts are in the command line and name the site's domain, and Esc cancels. After a request that got no answer, the site can't ask again until you do something in its page.

- **Passkeys on a phone:** scan the code quill shows and approve on the phone. The phone and this computer both need Bluetooth, which only proves the phone is nearby, and the internet: the phone maker's server passes the encrypted messages on, and sees your IP address but not the site. On macOS, allow quill to use Bluetooth when asked. A program of its own does this (`passkey-helper/`), installed with quill.
- **USB security keys** such as YubiKeys: enter the PIN if asked, then touch the key. With several plugged in, touch the one to use. Set a PIN with another tool first, as quill can't. It uses libfido2 (`src/security_key.rs`): the system's on Linux, a built-in one on macOS.

They work on sites opened over https themselves, not in iframes. There's no passkey autofill, and sites aren't told the key's model (attestation). WebKit's own passkeys aren't available to quill: on macOS they need Apple's restricted browser entitlement, and no released WebKitGTK supports WebAuthn ([bug 205350](https://bugs.webkit.org/show_bug.cgi?id=205350)). For everything else, `SPC B` hands the page to another browser.

## Releases

The macOS release app checks GitHub Releases in the background. Choose **quill → Check for Updates…** to check immediately. Click **Update to …** in the top-right of the title bar to download the update, then **Relaunch** when convenient. If you quit after the update is ready, Sparkle can install it on quit. Builds made with `cargo run`, `scripts/bundle.sh` or `scripts/bundle.sh install` stay on your local code.

`scripts/bundle.sh release` includes [Sparkle](https://sparkle-project.org/) and the public key. A separate signing job uses the `SPARKLE_PRIVATE_KEY` Actions secret to sign the ZIP and generate a signed `appcast.xml` for the release. The app verifies the feed and checks the archive signature before extraction. Keep the matching EdDSA key backed up for future releases.

After a successful release, `.github/workflows/homebrew.yml` verifies the latest stable Mac ZIP’s build attestation and updates the version and SHA-256 in the tap. The `HOMEBREW_TAP_DEPLOY_KEY` secret grants write access to the tap only. You can also run **Update Homebrew cask** manually in GitHub Actions.

Every push to `master` and every pull request runs `.github/workflows/ci.yml`: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` and `cargo test` on GitHub's macOS runner, and clippy, the tests, a release build and the integration tests (`tests/sessions.py`, `tests/icons.py`, `tests/security_keys.py`, `tests/phone_passkeys.py`) on its Ubuntu runner for the Linux side. The passkey helper is formatted, linted and tested on both.

For a hotfix, Cargo version `X.Y.Z+N` maps to release `X.Y.Z.N`. Pushing the tag `v$(scripts/version.sh)` runs `.github/workflows/release.yml`: it runs every check in `ci.yml` on the tagged commit, and builds the macOS ZIP and Linux packages in read-only jobs. Nothing is signed or published until the checks pass. A separate publish job checks the build digests, attests the downloads and publishes them. The release notes list the commit subjects since the previous tag (version bumps left out), so write subjects that read well there. To check that a download came from that workflow:

    gh attestation verify quill-0.7.0-macos-arm64.zip -R matijazezelj/quill

Starting with 0.3.2, a separate macOS job checks the build digest, signs Sparkle and quill with Developer ID, submits the app to Apple for notarisation and staples the ticket. Sparkle signs the final ZIP. A signing or notarisation failure blocks publication.

Run **release** manually on `master` to test Apple signing, notarisation, Gatekeeper assessment and the Linux packages without publishing or updating Homebrew. The signed app stays on the run's page for a day as the artifact `zip`, for testing. The job uses `APPLE_DEVELOPER_ID_P12` (base64), `APPLE_DEVELOPER_ID_P12_PASSWORD`, `APPLE_TEAM_ID`, `APPLE_API_KEY_ID`, `APPLE_API_ISSUER_ID` and `APPLE_API_KEY_P8` (raw PEM or base64) from GitHub Actions secrets.

## Data

- `~/Library/Application Support/quill/` (mode `0700`): `history.db`, `sessions.json`, `sessions.json.bak`, `bookmarks.json`, `zoom.json`, `ctl.sock` and `config.toml` (see [Search](#search)).
- Cookies, localStorage etc. live in a fixed-UUID WebKit data store that WebKit manages under `~/Library/WebKit/`. macOS doesn't let a WKWebView keep them in a custom folder.

## Keybindings

Normal mode is when focus isn't in a text field. Focusing a text field (by click or by the page) switches to insert mode, shown as `[insert]` in the window title; Esc leaves it. Keys keep working when focus is inside a same-origin frame; when it's inside a cross-origin frame (a video embed, say) the title shows `[iframe]` and quill's keys do nothing until you click the page outside the frame.

A key quill acts on never reaches the page: not its keydown, and not its keypress or keyup either, so Space for the leader doesn't also play or pause a YouTube video. More generally, a page only gets a key's keyup if it got its keydown, so a key pressed in another tab or the command line doesn't arrive half-way.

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
| `gp` / `gu` | Pin or unpin the tab / mute or unmute media |
| `<<` / `>>` | Move the tab left / right within its pinned or unpinned group |
| `gT` | Open another tab with the same URL, keeping private tabs private |
| `yy` / `ym` | Copy the current URL / copy the page as a Markdown link |
| `yp` | Copy the text of the last popup you opened on the page (`gh`, `gs`, `gr`, `gd`, `gm`, `SPC v`, `?`); text over about 16 KB is cut, and the confirmation says so |
| `gh` | Popup with the page's response headers (cookie values hidden); Esc closes it |
| `gr` | Popup with the server redirects that led to the page, first URL to last; Esc closes it |
| `gd` | Popup with the page's load timings: time until the request, first byte, download, dom ready, load, protocol, the document's size, and how many requests and bytes the page took until its load event |
| `gD` | Keep those timings in the tab strip, updated with every page you open, until `gD` again or quill quits (see [Timings and footprint](#timings-and-footprint)) |
| `gm` | Popup with the memory and CPU of this tab, all tabs and quill itself |
| `gs` | Popup with the page's TLS certificate chain: subjects, validity, the leaf's DNS names, whether WebKit trusted it, and whether all content came over https |
| `f` / `F` | Hints: click / open link in a background tab |
| `yf` | Hints: copy a link's URL |
| `/` | Find in page: command line that highlights matches as you type (see [Find in page](#find-in-page)) |
| `n` / `N` | Next / previous match of the last search, wrapping around |
| `zi` / `zo` / `zz` | Zoom in / out / back to 100%, remembered per site (see [Zoom](#zoom)) |
| `?` | Popup listing every key; Esc closes it |

Space is the leader: it opens a popup listing its keys. Pausing half a second after `g` shows the `g` keys the same way. Esc closes the popup.

| Leader | Action |
|---|---|
| `SPC o` / `SPC O` | Open / tab open |
| `SPC e` | Edit URL |
| `SPC p` | New private tab, with the command line open (see [Private tabs](#private-tabs)) |
| `SPC SPC` | Command palette: every action by name, with its keys (see [Lists](#lists)) |
| `SPC a` | Search tabs in the current session |
| `SPC A` | Search regular tabs across live and saved sessions by session name, title or URL |
| `SPC s m` | Move this tab to another session |
| `SPC s d` | Delete this session after typing its name |
| `SPC R` | Reload config.toml |
| `SPC i` | Return to the floating video's tab |
| `SPC k` | Pause or resume the floating video |
| `SPC d` | Dismiss the floating video and pause it |
| `SPC s` | [Sessions](#session) menu. Follow with `s` to switch, `n` to create, `l` for the previous session, `r` to rename or `c` to change colour |
| `SPC m` / `SPC M` / `SPC D` | Bookmark this page / open a bookmark / remove this page's bookmark (see [Bookmarks](#bookmarks)) |
| `SPC B` | Open this page in another browser |
| `SPC t` / `SPC T` | Next / previous tab |
| `SPC 1` … `SPC 9` / `SPC z` | Go to tab 1–9 (numbered as in the title's `[2/5]`) / back to the tab you were on before (again to return) |
| `SPC x` / `SPC u` | Close tab / reopen closed tab |
| `SPC h` / `SPC l` | Back / forward |
| `SPC r` | Reload |
| `SPC y` | Copy URL |
| `SPC b` | Turn content blocking off / on for this site |
| `SPC v` | Show the running quill version |
| `SPC f` / `SPC F` | Hints: click / background tab |

Command line: shows `open:` (current tab) or `tabOpen:` (new tab), and the engine a keyword search will use as you type (`open [gh]:`). Enter opens, Esc closes. What the input opens is described under [Search](#search).

As you type, up to 8 completions appear above the command line: open tabs whose title or URL contains every word you typed (marked `tab`), then bookmarks (marked `mark`), then pages from history, ranked by how often and how recently you visited them. Tab / Shift-Tab, the arrows or Ctrl-N / Ctrl-P move through them and put the URL in the line; Enter opens the selected page, or switches to the selected tab. With nothing selected, Enter opens what you typed. Completions come only from your local history and tabs; nothing you type is sent anywhere before you press Enter.

Menu:

| Key | Action |
|---|---|
| Cmd-, | Edit Config (Ctrl-, on Linux) |
| Cmd-T | Command line, new tab |
| Cmd-Shift-N | New private tab (macOS; `SPC p` everywhere) |
| Cmd-L | Command line prefilled with the current URL |
| Cmd-W | Close tab (see [Session](#session)) |
| Cmd-Q | Quit |
| Cmd-C / V / X / A, Cmd-Z | Edit |
| Cmd-= / Cmd-- / Cmd-0 | Zoom in / out / actual size |
| Ctrl-Cmd-F | Fullscreen |

Each tab in the strip shows its site's icon, once the tab has loaded. Icons are cached like the rest of a page, a private tab's only in memory. An icon that's only offered as SVG, or that's on another host that doesn't let the page read it, isn't shown. Clicking a tab in the strip switches to it. With a single tab the strip is hidden, so the page starts at the top of the window. It comes back while there is status to show: a download in progress, its result for 5 seconds, "updating block lists…" or a block-list error.

Hints are home-row labels (`asdfghjkl`); type one to follow it, Backspace to undo a letter, Esc to cancel. Links inside open shadow roots and same-origin iframes are included; `F` and `yf` resolve a frame's links against that frame's base URL.

Links with `target=_blank` and `window.open()` open in a new tab. A page can only open one in response to a click or key press; popups it opens on its own (on load, from a timer) are blocked.

## Lists

`SPC SPC`, `SPC a`, `SPC A`, `SPC M` and `SPC B` open a list above the command line. Typing filters it: every word has to match, but loosely, so `gh` finds "GitHub" and `clt` finds "close tab"; the best match comes first and is selected. Tab / Shift-Tab, the arrows or Ctrl-N / Ctrl-P move, Enter chooses, Esc closes.

- `SPC SPC`, the command palette, lists every action with its keys and runs the one you choose. The palette includes Edit Config alongside the page actions in `assets/actions.json`.
  ![Command palette showing actions and their shortcuts](docs/screenshots/commands.png)

- `SPC a` lists the open tabs by title and URL and switches to the one you choose.
  ![Tab switcher with the Rust tab selected above Go and Python](docs/screenshots/switcher.png)

- `SPC A` searches regular tabs across sessions. Matching considers the first 256 characters of the session name and title together and the first 256 of the URL separately.

- `SPC B` lists the other apps on this machine that open https links and hands them the current page: for a site that needs something quill doesn't have, such as passkeys kept on this computer. quill starts the browser itself (`open -a` on macOS, its desktop entry on Linux), so the link doesn't go through your default browser.

## Bookmarks

`SPC m` bookmarks the current page. The command line asks for a quickmark name: Enter with none just bookmarks the page, and a name (up to 32 characters, no spaces) makes it a quickmark, a page you open by typing that name in the command line, ahead of the search rules. `SPC m` on a bookmarked page shows its name to change or clear; giving a name another page has moves it here. `SPC M` lists the bookmarks to open one in the current tab; they also show up among the command line's completions, so `O` and a few letters opens one in a new tab. `SPC D` removes the current page's bookmark, and Ctrl-D in the `SPC M` list deletes the selected one, leaving the list open.

They are kept in `bookmarks.json` in the data folder, as a list of `{ "url", "title", "name" }` you can edit while quill isn't running. A file quill can't read is moved to `bookmarks.json.broken` rather than overwritten.

## Zoom

`zi` / `zo` (Cmd-= / Cmd-- on macOS, Ctrl-= / Ctrl-- on Linux) zoom the page in steps from 50% to 300%, and `zz` (Cmd-0, Ctrl-0) goes back to 100%. The level belongs to the site, as content blocking does: every tab showing that site changes with it, and it's applied again whenever a page of the site loads. Sites that aren't at 100% are listed in `zoom.json` in the data folder.

On macOS a trackpad pinch magnifies the part of the page under the pointer, and a two-finger double tap zooms to the block under it and back, as in Safari. That is a temporary close-up and isn't remembered: it's gone at the next page.

## Private tabs

`SPC p` opens a private tab: its tab is purple in the strip and the title says `[private]`. Private tabs keep their cookies, storage and cache in memory, apart from your normal tabs: you start signed out everywhere, and everything is gone when the last private tab closes. All private tabs open at the same time share that one session, so a login in one holds in the others.

![A purple private Rust tab next to a normal tab with load timings pinned](docs/screenshots/strip.png)

A private tab stays out of `history.db`, out of both session files (it isn't restored after a restart) and out of the closed tabs `X` reopens. Tabs it opens are private too: links with `target=_blank`, `F` hints and `O`. Its zoom changes apply to that tab only and aren't saved.

What is still kept, because you asked for it: downloads, bookmarks you add with `SPC m`, and a site you turn content blocking off for with `SPC b` (it's written to `unblocked-sites.txt`). Completions in a private tab still read your history and bookmarks. Private tabs hide nothing from the sites you visit or your network; they only keep this machine from remembering.

Links from other apps, the control socket's `open` and `X` always open normal tabs; `list_tabs` marks private ones with `"private": true`. On Linux each private session is an ephemeral WebKitGTK context.

## Timings and footprint

`gD` puts each page's load in the tab strip, for watching timings as you browse: `first byte 120 ms · dom 340 ms · load 513 ms · 34 requests, 1.2 MB`. Times count from the start of the navigation. The line belongs to the tab's current page, shows `loading…` until its load event, and stays as it is when a single-page app changes its URL without loading. While it's on, the strip shows with a single tab too.

The requests and bytes are what the page fetched until its load event: the document and every resource that had arrived by then, as WebKit's resource timing reports them. A `+` after the size means it's a lower bound: responses from other sites that don't allow timing (no `Timing-Allow-Origin`) report no size, and WebKit keeps only the first 250 entries. What came from the cache counts as a request of no bytes.

Press `gd` for the full breakdown.

![Page timings showing five requests and 2.1 MB transferred by the load event](docs/screenshots/load-details.png)

`gm` measures twice, half a second apart, and shows memory and how busy the processes were in between (100% is one core). On macOS that's this tab's web process, every tab's together, and quill itself; memory is the footprint Activity Monitor shows. WebKit's shared network and GPU processes aren't included, and the tab's process is found through a private WebKit call, so a row says `not known` if a macOS update takes it away. On Linux the rows are quill and all of WebKitGTK's processes together (resident memory), since it doesn't say which process serves which tab.

![Memory and CPU usage for this tab, all tabs and quill on macOS](docs/screenshots/processes.png)

## Find in page

`/` opens the command line with a `/` prompt. As you type, every match on the page is highlighted, the current one in orange and scrolled into view, and the command line shows where you are (`3/17`, `no matches`). It starts at the first match from the top of what's on screen. Enter closes the line and keeps the matches; Esc closes it and clears them. After Enter, and after each `n` / `N`, a popup shows the search and the position (`/needle 3/17`). Esc in normal mode clears the highlights (and that popup); when another popup or a key prefix is open, the first Esc closes that.

The query is plain text, not a regular expression, and smartcase: without a capital letter case is ignored, with one it must match exactly. Only text you can see is searched: not scripts, styles, text areas or hidden elements. Counting stops at 1000 matches (`1/1000+`).

The query is typed in quill's own command line and handed to quill's isolated script, so page scripts don't get your keystrokes. The highlights use the CSS Custom Highlight API, which leaves the page's DOM alone, but they live in the page's document (`quill-find`): a page's script can read which text is highlighted, and so work out what you're searching for as you type, or remove the highlights. The last search belongs to the page: after a navigation `n` has nothing to repeat. Switching tabs while the line is open cancels the search.

## Search

The command line, the control socket's `open` (and so Raycast's Open URL) and `quill <arg>` all turn input into a URL the same way, in this order:

1. If the input has more than one word and the first word is exactly (case-sensitive) an engine key, the rest is searched with that engine: `gh tokio UnixListener`. A key on its own (`gh`) is not a keyword search.
2. Otherwise a URL with a scheme, or a single word that is `host.tld[/...]`, `localhost[:port]` or an IPv4 address, is opened (`https://` added when there's no scheme). Only http(s) and `about:blank` are allowed; `file:`, `javascript://` etc. are refused, and `javascript:alert(1)` (no `//`) is searched as text. A URL macOS can't parse (`https://a b.com/`, `https://example.com:badport`) is refused too.
3. Anything else is searched with the default engine, DuckDuckGo unless configured.

Choose **Edit Config** from the command palette (`SPC SPC`), press `Cmd-,` on macOS or `Ctrl-,` on Linux. Save the file in your text editor and press `SPC R` to apply the changes. A failed reload keeps your previous settings.

On first launch quill creates [config.toml](config.toml) in its data folder. On macOS this is `~/Library/Application Support/quill/config.toml`. On Linux it is `$XDG_DATA_HOME/quill/config.toml` (normally `~/.local/share/quill/config.toml`). If you already have a valid `config.json`, quill imports your search settings when creating the TOML file and leaves the JSON file untouched.

The default file has commented examples. Remove the leading `#` to enable a keyword or add your own.

```toml
[search]
default = "https://duckduckgo.com/?q={}"

[search.engines]
g = "https://www.google.com/search?q={}"
gh = "https://github.com/search?q={}&type=code"
w = "https://en.wikipedia.org/w/index.php?search={}"
```

`{}` is replaced by the percent-encoded query. A template must contain exactly one `{}` and start with `http://` or `https://`; keys must be one word. At startup, invalid entries are dropped with a warning on stderr (an invalid `default` falls back to DuckDuckGo). Invalid TOML or a malformed settings table produces a warning on stderr. Quill uses the defaults and leaves the file alone.

## Floating video

Switch tabs while a video is playing to keep watching in the bottom-right corner of the window. Hover over the player for controls. Returning to the source tab restores the page. Switching sessions or moving between private and regular tabs hides the player.

This works with standard HTML video in the main page. Embedded frames and custom players may not work. To disable it, set `auto_pip = false` under `[video]` in `config.toml` and press `SPC R`.

## Session

Pinned tabs stay on the left. Pinning changes the order and leaves the usual close shortcuts available. Muting lasts for the life of a tab and covers the whole web view, including embedded players and Web Audio. On macOS this uses a private WebKit API. If it is unavailable, only audio and video elements in the main document are muted.

`SPC A` activates the selected tab directly, loading only that tab when opening a saved session. `SPC s m` moves the live page, including unsaved edits, and leaves you in the source session. The moved tab will be active when you switch to its destination. Moving a tab into a saved session leaves the other pages unopened. `SPC s d` closes every tab in the current session, including private tabs, after you type its name and press Enter. Escape cancels. The last session cannot be deleted.

Click a tab’s title to switch to it or its **×** to close it. Closing a background tab keeps the current tab active. Press `X` to reopen the last closed tab.

Press `SPC s n` and enter a name to start an empty session. Use `SPC s s` to filter sessions by name and Enter to switch. `SPC s l` toggles between the two most recent sessions, even after a restart. Rename the current session with `SPC s r` or change its colour with `SPC s c` (for example, `#64d6ac`). Names are unique regardless of case. The window title and tab strip show the session name. With one tab, the session name briefly overlays the page without resizing it.

The picker marks the current session **active**, other open sessions **live**, and sessions on disk **saved**. Switching keeps live pages in memory, including unfinished forms. Downloads continue and hidden pages can still use memory and CPU. WebKit or a site can still suspend a page or disconnect a terminal. Sessions share logins, history, bookmarks and settings. Private tabs stay live across switches but are excluded from saved tabs and picker counts. The tab switcher, closed tabs and control socket tab commands apply to the current session.

Quitting keeps the sessions. Closing the last tab leaves an empty session when other sessions exist or a download is running. Otherwise it clears that session and quits. At launch quill loads the active page of the last session. Other sessions wait until you choose them, and their other tabs wait until selected. `quill <url>` opens an additional tab. Quill restores URLs, titles, pins, tab order and the active tab. It batches routine changes for one second and writes the session files in the background. Session edits, switches, tab transfers and quitting wait for the files to be saved. A crash can lose the latest changes. Save drafts before quitting. Form contents, terminal connections and back/forward history do not survive restart.

On first launch the old `session.json` becomes the Default session. The original file stays untouched. If its JSON is damaged, the Default session starts empty. quill atomically replaces `sessions.json` and keeps the previous validated snapshot in `sessions.json.bak`. If the main file is missing or corrupt, quill restores the backup. If neither copy can be decoded, startup stops to preserve the files. Invalid or disallowed URLs are skipped during restore.

## Downloads

Saved to `~/Downloads` without asking, including files a page makes itself (`blob:` and `data:` links, e.g. "export CSV" or a saved canvas). An existing file is never overwritten (` (1)` is added), and the target must be a plain, visible file directly inside `~/Downloads`: a suggested name with `..`, a path, a leading dot or a NUL is refused. Finished files get the `com.apple.quarantine` flag so Gatekeeper checks them when opened; if that fails, the result says `✓ name (not quarantined)`. Progress and the result (`↓`, `✓`, `✗`) show at the right of the tab strip; the result clears after 5 seconds. A download carries on, and is still tracked and quarantined, after you close the tab that started it.

## Content blocking

Ads and trackers are blocked with WebKit content rule lists: EasyList, EasyPrivacy, Peter Lowe's list and uBlock's filters and badware lists, as converted to WebKit's format by [bnema/ublock-webkit-filters](https://github.com/bnema/ublock-webkit-filters).

The lists are pinned to one upstream release in `blocklists.lock`, which holds the release tag and a SHA-256 for each list. Downloads are checked against those hashes, not against checksums from the same release, so a changed upstream file is refused. `scripts/bundle.sh` puts the pinned lists inside `quill.app`, and Linux packages put them under `usr/share/quill/blocklists`. Lists installed in the user data directory take precedence on both platforms.

    scripts/bump-blocklists.sh v2026.12.12   # pin another release: prints rules gained and lost per list, rewrites the lock
    scripts/fetch-blocklists.sh              # install the pinned lists into the data dir

Moving to newer lists is a reviewed commit of `blocklists.lock`, followed by a release.

The fetch script drops element-hiding rules that apply to every site: WebKit turns them into one large stylesheet in every tab's process, which cost about 50 MB per tab. Request blocking and per-site hiding rules are kept, so an emptied ad slot may stay visible on sites without per-site rules.

quill uses the lists in `~/Library/Application Support/quill/blocklists/` when there are any (handy with `cargo run`), and otherwise the ones in the app. It picks up changes at its next start. Compiling them takes a few seconds and happens only when a list or the allowlist changes; WebKit keeps the compiled lists, so a normal start loads them in milliseconds. Pages loaded while lists are still compiling aren't blocked yet.

`SPC b` turns blocking off for the current site (and its subdomains), or back on. The sites are kept in `unblocked-sites.txt` in the data dir, one per line, and the title (and the tab strip, when it's shown) says `unblocked` on them. Each list gets one extra rule that lifts it on those sites, so WebKit decides per request from the address of the page you're on. The catch is that a toggle recompiles the lists: meanwhile the tab strip shows "updating block lists…" and the old lists stay in effect, then the tab reloads.

If a list fails to compile, the tab strip says so and the lists already in use stay in effect.

## Control socket

`~/Library/Application Support/quill/ctl.sock`: a unix socket (mode `0600`, never TCP), removed when quill quits. A second instance refuses to start while one is listening.

Newline-delimited JSON: one request per line, one response per line. Every request has an `id` (number or string); the response echoes it with `"ok": true` and `data`, or `"ok": false` and `error`.

| Command | Fields | `data` |
|---|---|---|
| `open` | `url`, `new_tab` (default false) | `{id}` of the tab. Same URL/search rule as the command line |
| `list_tabs` | | `[{id, title, url, active, private, pinned, muted}]` |
| `focus_tab` | `tab` | `null`; also brings quill to the front |
| `close_tab` | `tab` | `null`; see [Session](#session) for last-tab behaviour |
| `back` / `forward` / `reload` | | `null`; act on the active tab |
| `history_search` | `query` (default ""), `limit` (default 20, max 500) | `[{url, title, visited_at}]`, newest first, one per URL |

`tab` is a tab id from `list_tabs`. Tab ids are never reused.

```sh
SOCK="$HOME/Library/Application Support/quill/ctl.sock"
echo '{"id":1,"cmd":"list_tabs"}' | nc -U "$SOCK"
echo '{"id":2,"cmd":"open","url":"example.com","new_tab":true}' | nc -U "$SOCK"
echo '{"id":3,"cmd":"focus_tab","tab":1}' | socat - UNIX-CONNECT:"$SOCK"
echo '{"id":4,"cmd":"history_search","query":"rust","limit":5}' | nc -U "$SOCK"
```

## Raycast extension

In `raycast/`: TypeScript on `@raycast/api`, talking to the control socket with Node's `net` module.

| Command | What it does |
|---|---|
| Open URL | Argument or form (URL or search, "New tab" on by default); opens in quill and brings that tab to the front |
| Search Tabs | Lists regular tabs in the current session. Private tabs stay hidden. Enter switches to the tab, ⌘⌫ closes it |
| Search History | Searches history as you type. Enter opens the page in a new tab |

When quill isn't running the commands say so instead of failing.

```sh
cd raycast
npm install
npm run dev      # loads the extension into Raycast
npm run lint
```

## History

`~/Library/Application Support/quill/history.db` (SQLite), table `visits(url, title, visited_at)` with `visited_at` in unix seconds. A row is added when a navigation commits (not for `about:blank`) and receives the latest title in the next batch. Searching history and quitting flush pending titles. Nothing else is recorded.

## Security

- Page JavaScript can't reach quill's bridge. `assets/inject.js` runs in an isolated WebKit content world (`quill`), and its message handler is registered only in that world, so page scripts can't see or call it, and can't see or change inject.js. Tabs have no `window.ipc`. Messages are accepted only from the main frame. inject.js runs only there too; it reads same-origin frames' DOM from the main frame (for hints) and adds its key listeners to a same-origin frame when focus enters it, still in the isolated world. Synthetic key events dispatched by the page are ignored (`isTrusted`). The `unsafe` code for this lives in `src/macos.rs`.
- Rust still treats every message from a page as untrusted: commands are checked against an allowlist (serde enums), lengths are capped, URLs must be `http(s)` or `about:blank`, and commands from background tabs are ignored.

- What a page may load depends on where it loads (refusals are logged to stderr with the target):

  | Scheme | Main frame / new window | Subframe | Download |
  |---|---|---|---|
  | `http`, `https` | allow | allow | allow |
  | `about:blank` | allow | allow | refuse |
  | `about:srcdoc` | refuse | allow | refuse |
  | `blob:` | only if it becomes a download | allow | allow |
  | `data:` | refuse | allow | allow |
  | anything else | refuse | refuse | refuse |

  The command line, the control socket, URLs opened by macOS, hints, new windows and the restored session accept only `http(s)` and `about:blank`. wry's navigation handler only sees the URL, so `src/macos.rs` puts a small delegate in front of wry's that also knows the frame and whether it's a download, and passes everything else on to wry.
- `javascript:` URLs (in a link, an iframe `src` or `location`) are run by WebKit as the page's own script without asking the navigation delegate, so quill can't refuse them there; they're refused everywhere a URL is typed or passed in.
- Camera and microphone requests are denied.
- Web inspector is on in debug builds only.

## Known limitations

- Find in page (`/`) searches the main document only: not iframes (even same-origin ones) or shadow roots. Matches can span inline formatting such as `nee<b>dle</b>`, but stop at block boundaries and line breaks.
- Hints don't reach into cross-origin iframes: their DOM can't be read from the main frame, and inject.js isn't injected into frames. While focus is in one, the title shows `[iframe]` and keys go to the frame; click the page to get them back.
- `gh` shows the headers of the response quill saw when the page loaded; they're kept in memory only. A page restored from WebKit's back/forward cache has none until you reload it.
- `gr` lists URLs only: WebKit doesn't tell the app each hop's status code (301, 302…). Only server redirects of the main frame are recorded, not client-side ones (meta refresh, `location =` in a script). The chain is that of the load quill saw and is kept in memory only: a page restored from the back/forward cache has none, and a reload loads the final URL directly, so the earlier hops are gone.
- `gd` shows WebKit's Navigation Timing for the page's load, not now. WebKit left the redirect fields empty even for a same-origin redirect, so redirect time only shows in "until request", dom ready and load. On https it can leave dns, connect and TLS unsplit even for a new connection (it did on Wikipedia); the popup then shows only "until request", which holds that setup time. Separate dns / connect / tls rows appear when WebKit reports them.
- `gs` can't show the TLS version or cipher: WebKit doesn't give them to apps. A page whose certificate WebKit refuses (expired, self-signed, wrong host) never loads, so `gs` keeps showing the previous page's. Mixed content reads "still loading" until the page has loaded, and WebKit upgrades much http content to https, so a page may count as all-https in quill even if it links http resources.

## Licence

quill and its passkey helper are under the [MIT licence](LICENSE). The helper uses a changed copy of [pxp](passkey-helper/vendor/pxp), which is under the LGPL 2.1 or later. The packages also contain other people's libraries and block lists under their own licences, listed in `THIRD-PARTY.txt` in each package (`scripts/licenses.py` writes it). One of the block lists, Peter Lowe's, may not be used commercially.
