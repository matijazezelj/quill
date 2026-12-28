mod blocking;
mod bookmarks;
mod browsing;
mod config;
mod control;
mod downloads;
mod external;
mod fuzzy;
mod history;
mod icon;
mod key_job;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
mod phone;
mod security_key;
mod session;
mod usage;
mod web;
mod webauthn;
mod zoom;

#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(target_os = "macos")]
use macos as platform;

use session::{NamedSession, Sessions, Uuid};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use browsing::{LiveSession, SessionEdit};
#[cfg(target_os = "macos")]
use muda::{Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use serde::Deserialize;
use tao::dpi::{LogicalPosition, LogicalSize};
#[cfg(target_os = "macos")]
use tao::event::StartCause;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoop, EventLoopBuilder, EventLoopProxy};
use tao::window::{Window, WindowBuilder};
use wry::{NewWindowResponse, PageLoadEvent, PermissionResponse, Rect, WebView, WebViewBuilder};
#[cfg(target_os = "macos")]
use wry::{WebViewBuilderExtMacos, WebViewExtMacOS};
#[cfg(target_os = "linux")]
use wry::{WebViewBuilderExtUnix, WebViewExtUnix};

const APP_NAME: &str = "quill";
const START_URL: &str = "about:blank";
// Fixed so every launch and every tab opens the same persistent WebKit store.
#[cfg(target_os = "macos")]
const DATA_STORE_ID: [u8; 16] = [
    0x7a, 0x51, 0x2c, 0x0e, 0x93, 0x4b, 0x4f, 0x1d, 0xa6, 0x38, 0x5e, 0xc2, 0x81, 0x0b, 0xd4, 0x6f,
];
const STRIP_HEIGHT: f64 = 24.0;
const CMDLINE_HEIGHT: f64 = 30.0;
const COMPLETION_ROWS: usize = 8;
const COMPLETION_ROW_HEIGHT: f64 = 24.0;
/// The height of a QR code: 7 pixels a square for the usual 33 and the border.
const QR_ROWS: usize = 12;
/// Rows a list (`SPC SPC`, `SPC a`, …) shows at once, and how many it holds to scroll through.
const PICK_ROWS: usize = 12;
const MAX_PICKS: usize = 100;
const MAX_CLOSED: usize = 10;
// inject.js trims what `yp` copies to fit: MAX_MESSAGE_BYTES there.
const MAX_IPC_LEN: usize = 16 * 1024;
const MAX_URL_LEN: usize = 8 * 1024;
// In characters, not bytes: a find query is user text, and multibyte
// scripts (CJK, emoji) would otherwise hit the cap a fraction of the way in.
const MAX_FIND_LEN: usize = 1024;

const INJECT_JS: &str = concat!(
    "const quillVersion = '",
    env!("CARGO_PKG_VERSION"),
    "'.replace('+', '.');\n",
    "const quillActions = ",
    include_str!("../assets/actions.json"),
    ";\n",
    include_str!("../assets/pip.js"),
    include_str!("../assets/inject.js")
);
/// Every action with a name, and its keys: inject.js binds them and the palette lists them.
const ACTIONS_JSON: &str = include_str!("../assets/actions.json");
/// `navigator.credentials` for pages, and what connects it to quill.
const WEBAUTHN_JS: &str = include_str!("../assets/webauthn.js");
const WEBAUTHN_BRIDGE_JS: &str = include_str!("../assets/webauthn-bridge.js");
const CMDLINE_HTML: &str = include_str!("../assets/cmdline.html");
const TABSTRIP_HTML: &str = include_str!("../assets/tabstrip.html");

#[derive(Debug)]
enum UserEvent {
    SessionSaved,
    Control(control::Command, control::ReplySender),
    Quit,
    /// A set of content-blocking rule lists is ready (see `Browser::load_blocking`).
    RulesReady,
    Committed {
        tab: u64,
        url: String,
    },
    DownloadStarted {
        tab: u64,
    },
    DownloadDone {
        path: PathBuf,
        ok: bool,
    },
    /// Clears a finished download's result, unless the status changed since.
    ClearDownloadStatus(u64),
    /// A menu item (macOS) or its shortcut key (Linux), by id.
    Menu(String),
    Page {
        tab: u64,
        msg: String,
    },
    CmdLine(String),
    Strip(String),
    Title {
        tab: u64,
        title: String,
    },
    Url {
        tab: u64,
        url: String,
    },
    /// The page's icon as a data: URL, or empty when it has none.
    Icon {
        tab: u64,
        icon: String,
    },
    /// The web view's URL changed, same-document navigations included.
    UrlChanged {
        tab: u64,
        url: String,
    },
    NewWindow {
        tab: u64,
        url: String,
    },
    /// The rows `gm` asked for, measured off the main thread.
    Usage {
        tab: u64,
        rows: Vec<(&'static str, String)>,
    },
    /// A step of the passkey or security key request with this token.
    Key {
        token: u64,
        step: webauthn::Progress,
    },
}

// Page messages come from untrusted page JS: anything that doesn't parse into
// one of these variants is dropped.
#[derive(Debug, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum PageCmd {
    OpenCmdline { new_tab: bool, prefill: bool },
    VideoPlaying { playing: bool },
    PipReturn,
    PipToggle,
    PipClose,
    PipEnded,
    NextTab,
    PrevTab,
    GoToTab { number: usize },
    LastTab,
    CloseTab,
    ReopenTab,
    Back,
    Forward,
    Reload,
    YankUrl,
    CopyText { text: String },
    ToggleBlocking,
    ShowHeaders,
    ShowRedirects,
    ShowCertificate,
    Mode { mode: Mode },
    OpenBackground { url: String },
    OpenFind,
    FindCount(FindCount),
    OpenPalette,
    OpenTabs,
    AllTabs,
    PinTab,
    MuteTab,
    MoveLeft,
    MoveRight,
    SessionMove,
    SessionDelete,
    ReloadConfig,
    DuplicateTab,
    YankMarkdown,
    Bookmark,
    Unbookmark,
    OpenBookmarks,
    OpenElsewhere,
    Zoom { step: ZoomStep },
    PinTimings,
    ShowUsage,
    OpenPrivate,
    Sessions,
    SessionNew,
    SessionLast,
    SessionRename,
    SessionColor,
    LoadStats(LoadStats),
    Webauthn(webauthn::Request),
    WebauthnAbort { id: String },
    WebauthnUser,
}

/// How a page's load went, sent once its load event is over.
#[derive(Debug, Deserialize)]
struct LoadStats {
    first_byte: f64,
    dom_ready: f64,
    load: f64,
    requests: u32,
    bytes: f64,
    partial: bool,
}

#[derive(Debug, Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum ZoomStep {
    In,
    Out,
    Reset,
}

#[derive(Debug, Deserialize)]
struct Action {
    id: String,
    desc: String,
    keys: Vec<String>,
}

/// A row of the list the command line is showing, and what choosing it does.
struct Pick {
    kind: String,
    title: String,
    detail: String,
    action: PickAction,
}

enum TabTarget {
    Live(u64),
    Saved(usize),
}

enum PickAction {
    EditConfig,
    /// An action of inject.js, by its id in actions.json.
    Run(String),
    Tab(u64),
    Session(Uuid),
    MoveTo(Uuid, u64),
    GlobalTab(Uuid, TabTarget),
    /// Loads a bookmark, which Ctrl-D in the list deletes instead.
    Bookmark(String),
    OpenIn(external::App, String),
    /// One of the accounts a security key has for the site.
    Account(usize),
    /// A phone (or else a security key) for the page's request.
    KeyOnPhone(bool),
}

/// What's answering a page's request.
enum Running {
    /// Nothing yet: the user is choosing between a security key and a phone.
    Choosing(Box<(key_job::Job, webauthn::Request)>),
    Key(security_key::Running),
    /// Only held: dropping it cancels.
    Phone(#[expect(dead_code)] phone::Running),
}

/// The passkey or security key request being answered, one at a time.
struct KeyRequest {
    token: u64,
    tab: u64,
    /// The page's own name for it.
    id: String,
    /// Where the page is from: the answer goes nowhere else.
    origin: String,
    /// The domain whose credentials it uses, as shown to the user; empty until
    /// that's been checked.
    site: String,
    creates: bool,
    /// The user did something in its page meanwhile.
    user_acted: bool,
    /// The prompt is waiting for a PIN.
    asks_pin: bool,
    running: Running,
}

/// Where a search stands; `done` once the command line is closed (Enter, `n`, `N`).
#[derive(Debug, Deserialize)]
struct FindCount {
    current: usize,
    total: usize,
    capped: bool,
    done: bool,
}

#[derive(Debug, Deserialize, PartialEq, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum Mode {
    Normal,
    Insert,
    /// Focus is in a cross-origin frame, where quill's keys don't reach.
    Iframe,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum CmdLineMsg {
    Submit { text: String },
    Complete { text: String },
    Find { text: String },
    SwitchTab { tab: u64 },
    Pick { index: usize },
    Delete { index: usize, text: String },
    Pin { token: u64, text: String },
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum CmdTarget {
    Open {
        new_tab: bool,
    },
    /// Searching the page of this tab.
    Find {
        tab: u64,
    },
    /// Choosing from `Browser::picks`.
    Pick,
    Session(SessionEdit),
    /// Naming the bookmark of this tab's page.
    Bookmark {
        tab: u64,
    },
    /// What a passkey or security key request is waiting for, or how it ended.
    Key,
    /// Choosing an account on a security key, or between it and a phone, from `Browser::picks`.
    KeyAccount,
}

impl CmdTarget {
    /// Shows a list to choose from (`Browser::picks`).
    fn picks(self) -> bool {
        if self == CmdTarget::KeyAccount {
            return true;
        }
        self == CmdTarget::Pick
    }

    fn is_key(self) -> bool {
        if self == CmdTarget::KeyAccount {
            return true;
        }
        self == CmdTarget::Key
    }
}

#[derive(Debug, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum StripMsg {
    Ready,
    Focus { index: usize },
    Close { tab: u64 },
}

/// Exits with a message on stderr; a panic launched from Finder leaves no trace.
fn fail(message: &str) -> ! {
    eprintln!("{APP_NAME}: {message}");
    std::process::exit(1)
}

fn data_dir() -> PathBuf {
    let Some(base) = directories::BaseDirs::new() else {
        fail("no home directory");
    };
    let dir = base.data_dir().join(APP_NAME);
    // Holds history and the control socket.
    if let Err(e) = std::fs::create_dir_all(&dir)
        .and_then(|()| std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)))
    {
        fail(&format!("cannot set up data folder {}: {e}", dir.display()));
    }
    dir
}

fn is_allowed_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    (lower.starts_with("http://") || lower.starts_with("https://") || lower == "about:blank")
        && platform::parses_as_url(url)
}

fn has_scheme(text: &str) -> bool {
    match text.split_once("://") {
        Some((scheme, _)) => {
            scheme.starts_with(|c: char| c.is_ascii_alphabetic())
                && scheme
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
        }
        None => false,
    }
}

fn looks_like_host(text: &str) -> bool {
    let authority = text.split(['/', '?', '#']).next().unwrap_or("");
    let host = match authority.rsplit_once(':') {
        Some((host, port)) if !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()) => host,
        Some(_) => return false,
        None => authority,
    };
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    let valid_labels = labels
        .iter()
        .all(|l| !l.is_empty() && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
    let tld = labels[labels.len() - 1];
    let is_ipv4 = labels.len() == 4 && labels.iter().all(|l| l.parse::<u8>().is_ok());
    // An internationalised TLD in its ASCII form has digits and hyphens: xn--p1ai.
    let is_tld = tld.len() >= 2 && tld.chars().all(|c| c.is_ascii_alphabetic())
        || tld
            .get(..4)
            .is_some_and(|start| start.eq_ignore_ascii_case("xn--") && tld.len() > 4);
    valid_labels && (is_ipv4 || is_tld)
}

fn percent_encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// The engine key an input searches with: its first word, when that's an engine
/// key and more text follows.
fn keyword_search<'a>(text: &'a str, search: &config::Search) -> Option<(&'a str, &'a str)> {
    let (key, rest) = text.split_once(char::is_whitespace)?;
    let rest = rest.trim_start();
    (!rest.is_empty() && search.engines.contains_key(key)).then_some((key, rest))
}

/// The command-line rule: a keyword search (`gh tokio`), else a URL or
/// host-looking input is opened (https:// added when there's no scheme), else
/// it's searched with the default engine. None if the result isn't an allowed URL.
fn resolve_input(text: &str, search: &config::Search) -> Option<String> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let url = if let Some((key, query)) = keyword_search(text, search) {
        search.engines[key].replace("{}", &percent_encode(query))
    } else if has_scheme(text) || text.eq_ignore_ascii_case("about:blank") {
        text.to_string()
    } else if !text.contains(char::is_whitespace) && looks_like_host(text) {
        format!("https://{text}")
    } else {
        search.default.replace("{}", &percent_encode(text))
    };
    if is_allowed_url(&url) {
        Some(url)
    } else {
        eprintln!("{APP_NAME}: refused URL {url}");
        None
    }
}

/// The URL or search text quill was started with: its first argument that
/// isn't an option. Launchers pass options meant for other browsers (a
/// private window's `--incognito`), which must not end up searched as text.
fn start_input(args: impl Iterator<Item = String>) -> Option<String> {
    args.skip(1).find(|arg| !arg.starts_with('-'))
}

fn arg_url(search: &config::Search) -> Option<String> {
    start_input(std::env::args()).and_then(|arg| resolve_input(&arg, search))
}

#[cfg(target_os = "macos")]
fn build_menu() -> Menu {
    let item = |id: &str, text: &str, accel: &str| {
        MenuItem::with_id(id, text, true, Some(accel.parse().unwrap()))
    };
    let app = Submenu::with_items(
        APP_NAME,
        true,
        &[
            &PredefinedMenuItem::about(None, None),
            &item("edit_config", "Edit Config…", "CmdOrCtrl+Comma"),
            &PredefinedMenuItem::separator(),
            &PredefinedMenuItem::hide(None),
            &PredefinedMenuItem::hide_others(None),
            &PredefinedMenuItem::show_all(None),
            &PredefinedMenuItem::separator(),
            &PredefinedMenuItem::quit(None),
        ],
    )
    .unwrap();
    let file = Submenu::with_items(
        "File",
        true,
        &[
            &item("new_tab", "New Tab", "CmdOrCtrl+T"),
            &item("private_tab", "New Private Tab", "CmdOrCtrl+Shift+N"),
            &item("open_location", "Open Location", "CmdOrCtrl+L"),
            &PredefinedMenuItem::separator(),
            &item("close_tab", "Close Tab", "CmdOrCtrl+W"),
        ],
    )
    .unwrap();
    let edit = Submenu::with_items(
        "Edit",
        true,
        &[
            &PredefinedMenuItem::undo(None),
            &PredefinedMenuItem::redo(None),
            &PredefinedMenuItem::separator(),
            &PredefinedMenuItem::cut(None),
            &PredefinedMenuItem::copy(None),
            &PredefinedMenuItem::paste(None),
            &PredefinedMenuItem::select_all(None),
        ],
    )
    .unwrap();
    let view = Submenu::with_items(
        "View",
        true,
        &[
            &item("zoom_in", "Zoom In", "CmdOrCtrl+="),
            &item("zoom_out", "Zoom Out", "CmdOrCtrl+-"),
            &item("zoom_reset", "Actual Size", "CmdOrCtrl+0"),
            &PredefinedMenuItem::separator(),
            &PredefinedMenuItem::fullscreen(None),
        ],
    )
    .unwrap();
    let window =
        Submenu::with_items("Window", true, &[&PredefinedMenuItem::minimize(None)]).unwrap();
    Menu::with_items(&[&app, &file, &edit, &view, &window]).unwrap()
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> Rect {
    Rect {
        position: LogicalPosition::new(x, y).into(),
        size: LogicalSize::new(w, h).into(),
    }
}

fn window_size(window: &Window) -> (f64, f64) {
    let size = window.inner_size().to_logical::<f64>(window.scale_factor());
    (size.width, size.height)
}

fn tab_bounds(window: &Window, strip_shown: bool) -> Rect {
    let (w, h) = window_size(window);
    let top = if strip_shown { STRIP_HEIGHT } else { 0.0 };
    rect(0.0, top, w, (h - top).max(0.0))
}

fn pip_bounds(window: &Window) -> Rect {
    let (w, h) = window_size(window);
    let width = (w * 0.32)
        .clamp(260.0, 480.0)
        .min(w - 32.0)
        .min((h - STRIP_HEIGHT - 32.0) * 16.0 / 9.0)
        .max(1.0);
    let height = width * 9.0 / 16.0;
    rect(
        (w - width - 16.0).max(0.0),
        (h - height - 16.0).max(0.0),
        width,
        height,
    )
}

fn strip_bounds(window: &Window) -> Rect {
    let (w, _) = window_size(window);
    rect(0.0, 0.0, w, STRIP_HEIGHT)
}

/// The command line grows upward by one row per completion shown.
fn cmdline_bounds(window: &Window, rows: usize) -> Rect {
    let (w, h) = window_size(window);
    let height = (CMDLINE_HEIGHT + rows as f64 * COMPLETION_ROW_HEIGHT).min(h);
    rect(0.0, h - height, w, height)
}

/// Where a search stands, e.g. `3/17`; `current` counts from 1.
fn find_label(current: usize, total: usize, capped: bool) -> String {
    match total {
        0 => "no matches".into(),
        _ if capped => format!("{current}/{total}+"),
        _ => format!("{current}/{total}"),
    }
}

/// A page's load for the tab strip: `first byte 120 ms · dom 340 ms · load 512 ms · 34 requests, 1.2 MB`.
/// None for numbers no load produces, as the page's script sent them.
fn load_stats_label(stats: &LoadStats) -> Option<String> {
    let times = [stats.first_byte, stats.dom_ready, stats.load];
    let sane = |v: f64| v.is_finite() && (0.0..1e12).contains(&v);
    if !times.iter().all(|&v| sane(v)) || !sane(stats.bytes) {
        return None;
    }
    let size = match stats.bytes {
        b if b < 1024.0 => format!("{b:.0} B"),
        b if b < 1024.0 * 1024.0 => format!("{:.0} KB", b / 1024.0),
        b => format!("{:.1} MB", b / 1024.0 / 1024.0),
    };
    Some(format!(
        "first byte {:.0} ms · dom {:.0} ms · load {:.0} ms · {} request{}, {size}{}",
        stats.first_byte,
        stats.dom_ready,
        stats.load,
        stats.requests,
        if stats.requests == 1 { "" } else { "s" },
        if stats.partial { "+" } else { "" }
    ))
}

/// A key sequence as the popups write it: `SPC a`, `gg`.
fn key_name(keys: &str) -> String {
    match keys.strip_prefix(' ') {
        Some(" ") => "SPC SPC".into(),
        Some(rest) => format!(
            "SPC {}",
            rest.chars()
                .map(|c| c.to_string())
                .collect::<Vec<_>>()
                .join(" ")
        ),
        None => keys.into(),
    }
}

/// A bookmark's row title: its quickmark name, when it has one, before the page's.
fn bookmark_label(bookmark: &bookmarks::Bookmark) -> String {
    match &bookmark.name {
        Some(name) if bookmark.title.is_empty() => name.clone(),
        Some(name) => format!("{name} · {}", bookmark.title),
        None => bookmark.title.clone(),
    }
}

/// Whether every (lowercase) word appears in the title or the URL.
fn matches_words(words: &[String], title: &str, url: &str) -> bool {
    let (title, url) = (title.to_lowercase(), url.to_lowercase());
    words
        .iter()
        .all(|w| title.contains(w.as_str()) || url.contains(w.as_str()))
}

/// `text` cut to `max` characters, with "…" added when cut.
fn clip(text: &str, max: usize) -> String {
    if text.chars().count() > max {
        text.chars().take(max).chain(['…']).collect()
    } else {
        text.to_string()
    }
}

/// The script that gives pages `navigator.credentials`. On macOS it replaces
/// WebKit's own, which refuses everything without Apple's browser entitlement.
fn webauthn_js(phones: bool) -> String {
    let set = |js: String, name: &str, on: bool| {
        js.replacen(
            &format!("const {name} = false;"),
            &format!("const {name} = {on};"),
            1,
        )
    };
    let js = set(WEBAUTHN_JS.into(), "phones", phones);
    set(js, "replace", cfg!(target_os = "macos"))
}

/// A site's domain as a prompt shows it: when it's too long, its end stays,
/// which says whose it is.
fn site_label(domain: &str) -> String {
    const MAX: usize = 48;
    let skip = domain.chars().count().saturating_sub(MAX);
    if skip == 0 {
        return domain.to_string();
    }
    ['…'].into_iter().chain(domain.chars().skip(skip)).collect()
}

/// Longest header value the popup shows; a CSP can run to kilobytes.
const MAX_HEADER_VALUE: usize = 300;

/// Cookie names from a Set-Cookie value (WebKit joins several with ", "),
/// values hidden: they can be session tokens pages can't read.
fn cookie_names(value: &str) -> String {
    let is_token = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(c))
    };
    value
        .split(',')
        // Commas also appear in Expires dates, whose pieces have no "name=".
        .filter_map(|part| part.split(';').next()?.trim().split_once('='))
        .filter(|(name, _)| is_token(name))
        .map(|(name, _)| format!("{name}=…"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// What `g h` shows: the headers of the page in the tab, if quill saw its response.
fn headers_view(saved: Option<&platform::PageHeaders>, committed_url: &str) -> serde_json::Value {
    let Some(page) = saved.filter(|p| p.url == committed_url) else {
        return serde_json::json!({ "note": "no headers saved for this page; reload (r) to see them" });
    };
    let mut headers: Vec<_> = page
        .headers
        .iter()
        .map(|(name, value)| {
            let value = if name.eq_ignore_ascii_case("set-cookie") {
                cookie_names(value)
            } else {
                clip(value, MAX_HEADER_VALUE)
            };
            (name.to_lowercase(), value)
        })
        .collect();
    headers.sort();
    serde_json::json!({ "status": page.status, "headers": headers })
}

/// Longest URL the redirect popup shows; tracking redirects carry long query strings.
const MAX_REDIRECT_URL: usize = 300;

/// What `g r` shows: the server redirects that led to the page in the tab.
fn redirects_view(chain: &[String], committed_url: &str) -> serde_json::Value {
    if chain.last().map(String::as_str) != Some(committed_url) {
        return serde_json::json!({ "note": "no redirect chain saved for this page; a reload would load only its final URL" });
    }
    let hops: Vec<String> = chain
        .iter()
        .map(|url| clip(url, MAX_REDIRECT_URL))
        .collect();
    serde_json::json!({ "hops": hops })
}

/// Most DNS names `g s` lists; a CDN's shared certificate can carry hundreds.
const MAX_DNS_NAMES: usize = 20;
/// Longest subject or name the popup shows.
const MAX_CERT_TEXT: usize = 200;

/// What `g s` shows for the page committed at `committed_url`, `now` in unix seconds.
fn certificate_view(
    trust: Option<&platform::PageTrust>,
    committed_url: &str,
    now: f64,
) -> serde_json::Value {
    let Some(rest) = committed_url.strip_prefix("https://") else {
        return serde_json::json!({ "note": "this page didn't come over https" });
    };
    let Some(trust) = trust else {
        return serde_json::json!({ "note": "WebKit has no certificate for this page" });
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = host.rsplit('@').next().unwrap_or(host);
    let last = trust.chain.len().saturating_sub(1);
    let certs: Vec<_> = trust
        .chain
        .iter()
        .enumerate()
        .map(|(i, cert)| {
            let role = match i {
                0 => "leaf",
                _ if i == last && cert.self_issued => "root",
                _ => "issuer",
            };
            let days = |t: f64| ((t - now) / 86_400.0).floor() as i64;
            let state = match (cert.not_before, cert.not_after) {
                _ if i > 0 => String::new(),
                (Some(from), _) if now < from => "not valid yet".to_string(),
                (_, Some(to)) if to <= now => format!("expired {} days ago", -days(to)),
                (_, Some(to)) => format!("{} days left", days(to)),
                _ => String::new(),
            };
            serde_json::json!({
                "role": role,
                "subject": clip(&cert.subject, MAX_CERT_TEXT),
                "self_issued": cert.self_issued,
                "from": cert.not_before,
                "to": cert.not_after,
                "state": state,
            })
        })
        .collect();
    let mut names: Vec<_> = trust
        .dns_names
        .iter()
        .take(MAX_DNS_NAMES)
        .map(|n| clip(n, MAX_CERT_TEXT))
        .collect();
    if trust.dns_names.len() > MAX_DNS_NAMES {
        names.push(format!("… {} more", trust.dns_names.len() - MAX_DNS_NAMES));
    }
    let verdict = match trust.trusted {
        Some(true) => "trusted",
        Some(false) => "NOT trusted",
        None => "not evaluated",
    };
    serde_json::json!({
        "host": clip(host, MAX_CERT_TEXT),
        "verdict": verdict,
        "secure": trust.only_secure_content,
        "certs": certs,
        "names": names.join(", "),
    })
}

#[cfg(target_os = "linux")]
use platform::copy_to_clipboard;

fn markdown_link(title: &str, url: &str) -> String {
    let title = if title.is_empty() { url } else { title };
    let title = title
        .replace('\\', "\\\\")
        .replace('[', "\\[")
        .replace(']', "\\]")
        .replace(['\n', '\r'], " ");
    let url = url.replace('(', "%28").replace(')', "%29");
    format!("[{title}]({url})")
}

#[cfg(target_os = "macos")]
fn copy_to_clipboard(text: &str) {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let child = Command::new("/usr/bin/pbcopy")
        .stdin(Stdio::piped())
        .spawn();
    let result = child.and_then(|mut child| {
        child.stdin.take().unwrap().write_all(text.as_bytes())?;
        child.wait()
    });
    if let Err(e) = result {
        eprintln!("{APP_NAME}: cannot copy to clipboard: {e}");
    }
}

/// What pages may load, per target. User-entered and external URLs go through
/// `is_allowed_url` instead and never get blob: or data:.
fn navigation_verdict(url: &str, target: platform::Target) -> platform::Verdict {
    use platform::{Target, Verdict};
    let lower = url.to_ascii_lowercase();
    let web = lower.starts_with("http://") || lower.starts_with("https://");
    let (blob, data) = (lower.starts_with("blob:"), lower.starts_with("data:"));
    let allowed = match target {
        Target::MainFrame | Target::NewWindow if blob => return Verdict::DownloadOnly,
        Target::MainFrame | Target::NewWindow => web || lower == "about:blank",
        Target::Subframe => {
            web || blob || data || lower == "about:blank" || lower == "about:srcdoc"
        }
        Target::Download => web || blob || data,
    };
    if allowed {
        Verdict::Allow
    } else {
        eprintln!("{APP_NAME}: refused navigation to {url} ({target:?})");
        Verdict::Refuse
    }
}

fn allow_navigation(url: &str) -> bool {
    let ok = is_allowed_url(url);
    if !ok {
        eprintln!("{APP_NAME}: refused navigation to {url}");
    }
    ok
}

/// What web views are created in: the window itself on macOS, a GTK
/// container inside it on Linux, where wry can't put a view straight into a
/// Wayland window.
#[cfg(target_os = "macos")]
type Host = Window;
#[cfg(target_os = "linux")]
type Host = platform::Container;

fn build_in<'a>(builder: WebViewBuilder<'a>, host: &'a Host) -> wry::Result<WebView> {
    #[cfg(target_os = "macos")]
    return builder.build_as_child(host);
    #[cfg(target_os = "linux")]
    return builder.build_gtk(host);
}

/// Our own UI pages: local HTML only, never navigates anywhere.
fn build_ui_webview(
    host: &Host,
    html: &str,
    bounds: Rect,
    visible: bool,
    on_msg: impl Fn(String) + 'static,
) -> wry::Result<WebView> {
    let builder = WebViewBuilder::new()
        .with_html(html)
        // Keeps WebKitGTK from making a second data store on disk for these two.
        .with_incognito(cfg!(target_os = "linux"))
        .with_bounds(bounds)
        .with_visible(visible)
        .with_devtools(cfg!(debug_assertions))
        .with_navigation_handler(|url| url == "about:blank")
        .with_ipc_handler(move |req| on_msg(req.into_body()));
    build_in(builder, host)
}

struct Tab {
    id: u64,
    /// Declared before `webview` so it stops observing before the web view goes.
    _url_watch: platform::UrlWatch,
    webview: WebView,
    /// Declared after `webview` so they're dropped after it.
    _nav_guard: platform::NavGuard,
    dialogs: platform::Dialogs,
    /// The response its main frame last showed, kept by the navigation guard.
    headers: platform::HeadersSlot,
    /// The server redirects its main frame last went through, kept by the navigation guard.
    redirects: platform::RedirectsSlot,
    content: platform::ContentController,
    key_replies: webauthn::Replies,
    title: String,
    /// The site's icon as a data: URL, or empty.
    icon: String,
    url: String,
    /// Loaded once the initial about:blank has committed, so the tab already has
    /// a document with inject.js while a slow or failing first load is pending.
    pending_url: Option<String>,
    /// The initial about:blank has finished loading.
    blank_ready: bool,
    /// URL of the page actually shown (last committed navigation).
    committed_url: String,
    /// Restored but not yet shown: `pending_url` waits until the tab is activated.
    lazy: bool,
    playing_video: bool,
    pinned: bool,
    muted: bool,
    mode: Mode,
    /// History row of the current page, for filling in its title later.
    visit: Option<i64>,
    /// How the current page's load went, once it has (see `load_stats_label`).
    load_stats: Option<String>,
    /// Shares the private tabs' in-memory store, and leaves no history,
    /// session entry or closed tab behind.
    private: bool,
    /// A private tab's own zoom, once changed: nothing about its sites is saved.
    zoom: Option<f64>,
    /// A passkey or security key request ended without an answer: its pages can't
    /// ask again until the user does something in one or goes elsewhere.
    key_needs_user: bool,
}

/// A loaded set of block lists: (generation, identifiers, the lists that loaded, why others failed).
type StagedRules = (u64, Vec<String>, Vec<platform::RuleList>, Option<String>);

struct Browser {
    window: Window,
    /// Holds every web view.
    #[cfg(target_os = "linux")]
    container: platform::Container,
    /// The persistent WebKit session all tabs share.
    #[cfg(target_os = "linux")]
    web_context: wry::WebContext,
    proxy: EventLoopProxy<UserEvent>,
    current: LiveSession,
    detached: HashMap<Uuid, LiveSession>,
    next_id: u64,
    save_due: Option<Instant>,
    session_until: Option<Instant>,
    strip: WebView,
    /// The strip hides with a single tab unless it has status to show.
    strip_shown: Cell<bool>,
    /// Tabs whose current icon the strip already has.
    strip_icons: HashSet<u64>,
    /// Bumped whenever `download_status` changes.
    download_generation: u64,
    cmdline: WebView,
    /// What the command line is open for, if it is.
    cmdline_target: Option<CmdTarget>,
    /// The command line shows a passkey or security key request.
    key_prompt: Rc<Cell<bool>>,
    /// Completion rows the command line is showing.
    cmdline_rows: usize,
    history: history::History,
    sessions: session::Store,
    /// Destinations of the downloads in progress, oldest first.
    in_flight: Rc<RefCell<Vec<PathBuf>>>,
    downloads: platform::Downloads,
    download_status: String,
    /// Installed block lists: (identifier without the allowlist tag, file).
    blocklists: Vec<(String, PathBuf)>,
    /// The rule lists every tab uses.
    rule_lists: Vec<platform::RuleList>,
    unblocked: blocking::Allowlist,
    /// Bumped by every `load_blocking`; only the latest set of lists is used.
    blocking_generation: u64,
    /// A loaded set of lists waiting for `UserEvent::RulesReady`.
    staged_rules: Rc<RefCell<Option<StagedRules>>>,
    /// The tab to reload once the lists being loaded are in use.
    reload_after_rules: Option<u64>,
    blocking_status: String,
    config: config::Config,
    pip: Option<u64>,
    bookmarks: bookmarks::Bookmarks,
    zoom: zoom::Zoom,
    actions: Vec<Action>,
    /// What the list in the command line chooses from (`CmdTarget::Pick`).
    picks: Vec<Pick>,
    /// `gD`: the tab strip shows each page's load timings, until quill quits.
    timings_pinned: bool,
    key: Option<KeyRequest>,
    /// Bumped for each passkey or security key request.
    key_token: u64,
    /// What the private tabs share, while there are any.
    #[cfg(target_os = "macos")]
    private_store: Option<platform::PrivateStore>,
}

impl Browser {
    fn new(
        window: Window,
        proxy: EventLoopProxy<UserEvent>,
        history: history::History,
        sessions: session::Store,
        blocklists: Vec<(String, PathBuf)>,
        unblocked: blocking::Allowlist,
        config: config::Config,
    ) -> Self {
        #[cfg(target_os = "linux")]
        let container = platform::container(&window);
        #[cfg(target_os = "linux")]
        let host = &container;
        #[cfg(target_os = "macos")]
        let host = &window;
        let p = proxy.clone();
        let strip = build_ui_webview(host, TABSTRIP_HTML, strip_bounds(&window), true, move |m| {
            let _ = p.send_event(UserEvent::Strip(m));
        })
        .expect("cannot create tab strip");
        let p = proxy.clone();
        let cmdline = build_ui_webview(
            host,
            CMDLINE_HTML,
            cmdline_bounds(&window, 0),
            false,
            move |m| {
                let _ = p.send_event(UserEvent::CmdLine(m));
            },
        )
        .expect("cannot create command line");
        let key_prompt = Rc::default();
        #[cfg(target_os = "macos")]
        platform::keep_keyboard(&cmdline.webview(), Rc::clone(&key_prompt));
        let user_dirs = directories::UserDirs::new().unwrap_or_else(|| fail("no home folder"));
        let downloads_dir = user_dirs
            .download_dir()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| user_dirs.home_dir().join("Downloads"));
        let in_flight: Rc<RefCell<Vec<PathBuf>>> = Rc::default();
        let (taken, p1, p2) = (in_flight.clone(), proxy.clone(), proxy.clone());
        let downloads = platform::downloads(
            move |tab, url, name| {
                let path = downloads_dir.join(name);
                if !downloads::is_safe_destination(&path, &downloads_dir) {
                    eprintln!(
                        "{APP_NAME}: refused download of {url} to {}",
                        path.display()
                    );
                    return None;
                }
                #[cfg(target_os = "linux")]
                std::fs::create_dir_all(&downloads_dir).ok()?;
                let mut taken = taken.borrow_mut();
                let path = downloads::unique_destination(&path, &taken);
                taken.push(path.clone());
                let _ = p1.send_event(UserEvent::DownloadStarted { tab });
                Some(path)
            },
            move |path, ok| {
                let _ = p2.send_event(UserEvent::DownloadDone { path, ok });
            },
        );
        Browser {
            window,
            #[cfg(target_os = "linux")]
            container,
            #[cfg(target_os = "linux")]
            web_context: platform::web_context(&data_dir()),
            proxy,
            strip_shown: Cell::new(true),
            strip_icons: HashSet::new(),
            download_generation: 0,
            current: LiveSession::default(),
            detached: HashMap::new(),
            next_id: 1,
            save_due: None,
            session_until: None,
            strip,
            cmdline,
            cmdline_target: None,
            key_prompt,
            cmdline_rows: 0,
            history,
            sessions,
            in_flight,
            downloads,
            download_status: String::new(),
            blocklists,
            rule_lists: Vec::new(),
            unblocked,
            blocking_generation: 0,
            staged_rules: Rc::default(),
            reload_after_rules: None,
            blocking_status: String::new(),
            config,
            pip: None,
            bookmarks: bookmarks::Bookmarks::load(data_dir().join("bookmarks.json")),
            zoom: zoom::Zoom::load(data_dir().join("zoom.json")),
            actions: serde_json::from_str(ACTIONS_JSON).expect("assets/actions.json"),
            picks: Vec::new(),
            timings_pinned: false,
            key: None,
            key_token: 0,
            #[cfg(target_os = "macos")]
            private_store: None,
        }
    }

    fn build_tab(&mut self, url: &str, private: bool) -> Tab {
        let id = self.next_id;
        self.next_id += 1;
        let (p1, p2, p3, p4, p5, p6) = (
            self.proxy.clone(),
            self.proxy.clone(),
            self.proxy.clone(),
            self.proxy.clone(),
            self.proxy.clone(),
            self.proxy.clone(),
        );
        let on_page_msg = move |msg| {
            let _ = p1.send_event(UserEvent::Page { tab: id, msg });
        };
        #[cfg(target_os = "macos")]
        let (builder, content, key_replies, host) = {
            let store = private.then(|| {
                &*self
                    .private_store
                    .get_or_insert_with(platform::private_store)
            });
            let (config, content) =
                platform::tab_configuration(DATA_STORE_ID, store, INJECT_JS, on_page_msg);
            let key_replies = self.add_webauthn(id, &content);
            let builder = WebViewBuilder::new()
                .with_webview_configuration(config)
                .with_url(START_URL)
                // Only a fallback: the navigation guard decides first.
                .with_navigation_handler(|url| allow_navigation(&url))
                // Having a handler makes wry turn attachments into downloads; the
                // navigation guard then hands them to `self.downloads`, so wry's own
                // download delegate never sees one, and would refuse it if it did.
                .with_download_started_handler(|_, _| false);
            (builder, content, key_replies, &self.window)
        };
        // wry's navigation and download handlers stay out on Linux, where they
        // would answer before the navigation guard, which does both jobs there.
        // The first load waits until inject.js is in place, below.
        // A private tab gets an ephemeral context of its own from wry, unless
        // there's a private tab already: related views share one.
        #[cfg(target_os = "linux")]
        let (builder, host) = (
            if !private {
                WebViewBuilder::new_with_web_context(&mut self.web_context)
            } else if let Some(other) = self.all_tabs().find(|t| t.private) {
                WebViewBuilder::new()
                    .with_incognito(true)
                    .with_related_view(other.webview.webview())
            } else {
                WebViewBuilder::new().with_incognito(true)
            },
            &self.container,
        );
        let builder = builder
            .with_bounds(tab_bounds(&self.window, self.strip_shown.get()))
            .with_visible(false)
            .with_devtools(cfg!(debug_assertions))
            .with_permission_handler(|kind| {
                eprintln!("{APP_NAME}: denied permission request: {kind:?}");
                PermissionResponse::Deny
            })
            // target=_blank and window.open become a new tab in this window.
            .with_new_window_req_handler(move |url, _| {
                let _ = p4.send_event(UserEvent::NewWindow { tab: id, url });
                NewWindowResponse::Deny
            })
            .with_document_title_changed_handler(move |title| {
                let _ = p2.send_event(UserEvent::Title { tab: id, title });
            })
            .with_on_page_load_handler(move |event, url| {
                let _ = p3.send_event(match event {
                    PageLoadEvent::Started => UserEvent::Committed { tab: id, url },
                    PageLoadEvent::Finished => UserEvent::Url { tab: id, url },
                });
            });
        let webview = build_in(builder, host).expect("cannot create webview");
        #[cfg(target_os = "macos")]
        platform::allow_pinch_zoom(&webview.webview());
        let dialogs = platform::hold_dialogs(&webview.webview(), self.key_prompt.clone());
        #[cfg(target_os = "linux")]
        let content = platform::tab_content(&webview.webview(), INJECT_JS, on_page_msg);
        #[cfg(target_os = "linux")]
        let key_replies = self.add_webauthn(id, &content);
        let headers = platform::HeadersSlot::default();
        let redirects = platform::RedirectsSlot::default();
        let nav_guard = platform::guard_navigation(
            &webview.webview(),
            navigation_verdict,
            headers.clone(),
            redirects.clone(),
            &self.downloads,
            id,
        );
        platform::set_rule_lists(&content, &self.rule_lists);
        let url_watch = platform::watch_url(&webview.webview(), move |url| {
            let _ = p5.send_event(UserEvent::UrlChanged { tab: id, url });
        });
        platform::watch_icon(&webview.webview(), move |icon| {
            let _ = p6.send_event(UserEvent::Icon { tab: id, icon });
        });
        #[cfg(target_os = "linux")]
        let _ = webview.load_url(START_URL);
        Tab {
            id,
            _url_watch: url_watch,
            webview,
            _nav_guard: nav_guard,
            dialogs,
            headers,
            redirects,
            content,
            key_replies,
            title: String::new(),
            icon: String::new(),
            url: url.to_string(),
            pending_url: (url != START_URL).then(|| url.to_string()),
            blank_ready: false,
            committed_url: START_URL.to_string(),
            lazy: false,
            key_needs_user: false,
            playing_video: false,
            pinned: false,
            muted: false,
            mode: Mode::Normal,
            visit: None,
            load_stats: None,
            private,
            zoom: None,
        }
    }

    /// Whether a tab opened from the active one is private: links, hints and
    /// `O` in a private tab stay private.
    fn in_private(&self) -> bool {
        self.current
            .tabs
            .get(self.current.active)
            .is_some_and(|t| t.private)
    }

    fn open_tab(&mut self, url: &str, private: bool) {
        let tab = self.build_tab(url, private);
        let index = if self.current.tabs.is_empty() {
            0
        } else {
            (self.current.active + 1).max(self.current.pinned_count())
        };
        self.current.tabs.insert(index, tab);
        self.activate(index);
    }

    /// Opens a URL handed over by macOS. A blank tab that was never navigated is reused,
    /// so a cold launch with a URL doesn't leave an empty start tab behind.
    fn open_external(&mut self, url: &str) {
        let tab = &mut self.current.tabs[self.current.active];
        if tab.url == START_URL && tab.pending_url.is_none() && !tab.lazy && !tab.private {
            if tab.blank_ready {
                let _ = tab.webview.load_url(url);
                // Stop it looking blank, so a second URL in the same batch gets its own tab.
                tab.url = url.to_string();
            } else {
                tab.pending_url = Some(url.to_string());
            }
        } else {
            self.open_tab(url, false);
        }
        self.window.set_focus();
    }

    fn navigate(&mut self, url: String) {
        let tab = &mut self.current.tabs[self.current.active];
        tab.key_needs_user = false;
        if tab.blank_ready {
            let _ = tab.webview.load_url(&url);
        } else {
            tab.pending_url = Some(url);
            self.schedule_save();
        }
    }

    fn open_background_tab(&mut self, url: &str) {
        let tab = self.build_tab(url, self.in_private());
        let index = (self.current.active + 1).max(self.current.pinned_count());
        self.current.tabs.insert(index, tab);
        self.refresh_chrome();
    }

    fn raise(&self, view: &WebView) {
        // Re-adding the view moves it above tabs created after it.
        #[cfg(target_os = "macos")]
        {
            let ns_window = view.ns_window();
            let _ = view.reparent(&*ns_window as *const _ as *mut _);
        }
        #[cfg(target_os = "linux")]
        let _ = view.reparent(&self.container);
    }

    fn pip_tab(&self) -> Option<&Tab> {
        self.current.tabs.iter().find(|t| self.pip == Some(t.id))
    }

    fn stop_pip(&mut self, pause: bool) {
        if let Some(tab) = self.pip_tab() {
            let js = if pause {
                "window.quillPip?.('close')"
            } else {
                "window.quillPip?.('leave')"
            };
            platform::run_in_quill_world(&tab.webview.webview(), js);
            let _ = tab
                .webview
                .set_bounds(tab_bounds(&self.window, self.strip_shown.get()));
        }
        self.pip = None;
    }

    fn hide_pip(&mut self, pause: bool) {
        if let Some(tab) = self.pip_tab() {
            let _ = tab.webview.set_visible(false);
        }
        self.stop_pip(pause);
    }

    fn switch_pip(&mut self, index: usize) {
        let next = &self.current.tabs[index];
        let old = &self.current.tabs[self.current.active];
        let candidate = if self.pip == Some(next.id)
            || old.private != next.private
            || self
                .pip_tab()
                .is_some_and(|tab| tab.private != next.private)
        {
            None
        } else if old.id != next.id && old.playing_video && self.config.video.auto_pip {
            Some(old.id)
        } else {
            self.pip
        };
        if candidate != self.pip {
            self.stop_pip(false);
            self.pip = candidate;
            if let Some(tab) = self.pip_tab() {
                platform::run_in_quill_world(&tab.webview.webview(), "window.quillPip?.('enter')");
            }
        }
    }

    fn activate(&mut self, index: usize) {
        if self.cmdline_target
            != Some(CmdTarget::Find {
                tab: self.current.tabs[index].id,
            })
        {
            self.cancel_find();
        }
        if (self.key.as_ref()).is_some_and(|k| k.tab != self.current.tabs[index].id) {
            self.leave_key();
        }
        self.switch_pip(index);
        for (i, tab) in self.current.tabs.iter().enumerate() {
            if i != index && self.pip != Some(tab.id) {
                let _ = tab.webview.set_visible(false);
            }
        }
        if index != self.current.active
            && let Some(tab) = self.current.tabs.get(self.current.active)
        {
            self.current.previous = Some(tab.id);
        }
        self.current.active = index;
        let tab = &mut self.current.tabs[index];
        if tab.lazy {
            tab.lazy = false;
            if tab.blank_ready
                && let Some(url) = tab.pending_url.take()
            {
                let _ = tab.webview.load_url(&url);
            }
        }
        let tab = &self.current.tabs[index];
        let _ = tab.webview.set_visible(true);
        if let Some(video) = self.pip_tab() {
            self.raise(&video.webview);
            let _ = video.webview.set_bounds(pip_bounds(&self.window));
            let _ = video.webview.set_visible(true);
        }
        if self.cmdline_target.is_none() {
            let _ = tab.webview.focus();
        } else {
            // A tab opened from outside (another app, the control socket) while the
            // command line is open would cover it and take its keys.
            self.raise(&self.cmdline);
            let _ = self.cmdline.focus();
        }
        self.refresh_chrome();
    }

    /// Returns false when the last tab was closed.
    fn close_tab(&mut self, index: usize) -> bool {
        let tab = self.current.tabs.remove(index);
        #[cfg(target_os = "macos")]
        macos::suspend_media(&tab.webview.webview());
        if self.pip == Some(tab.id) {
            self.pip = None;
        }
        // A tab whose first load hasn't started (a lazy restored one) still shows about:blank.
        let url = match tab.pending_url {
            Some(url) => url,
            None => tab.webview.url().unwrap_or(tab.url),
        };
        if !tab.private {
            self.current.closed.push(url);
            if self.current.closed.len() > MAX_CLOSED {
                self.current.closed.remove(0);
            }
        }
        #[cfg(target_os = "macos")]
        if !self.all_tabs().any(|t| t.private) {
            self.private_store = None;
        }
        if self.current.tabs.is_empty() {
            self.current.active = 0;
            if self.can_quit_on_close() {
                self.save_session();
                return false;
            }
            self.open_tab(START_URL, false);
            return true;
        }
        if index < self.current.active || self.current.active >= self.current.tabs.len() {
            self.current.active -= 1;
        }
        self.activate(self.current.active);
        true
    }

    fn cycle(&mut self, forward: bool) {
        let n = self.current.tabs.len();
        let next = if forward {
            (self.current.active + 1) % n
        } else {
            (self.current.active + n - 1) % n
        };
        self.activate(next);
    }

    /// Loads the block lists with the current allowlist's exception rule appended,
    /// compiling them when that combination isn't in WebKit's store yet (seconds).
    fn load_blocking(&mut self) {
        self.blocking_generation += 1;
        let generation = self.blocking_generation;
        let tag = self.unblocked.tag();
        let rule = self.unblocked.exception_rule();
        let lists: Vec<(String, PathBuf)> = self
            .blocklists
            .iter()
            .map(|(id, path)| (format!("{id}-{tag}"), path.clone()))
            .collect();
        let ids: Vec<String> = lists.iter().map(|(id, _)| id.clone()).collect();
        let remaining = Rc::new(std::cell::Cell::new(lists.len()));
        let loaded: Rc<RefCell<Vec<platform::RuleList>>> = Rc::default();
        let failed: Rc<RefCell<Vec<String>>> = Rc::default();
        let (staged, proxy, staged_ids) =
            (self.staged_rules.clone(), self.proxy.clone(), ids.clone());
        platform::load_rule_lists(
            ids,
            move |id| {
                let (_, path) = lists.iter().find(|(l, _)| l == id)?;
                let json = std::fs::read_to_string(path).ok()?;
                blocking::with_rule(&json, rule.as_deref())
            },
            move |result| {
                match result {
                    Ok(list) => loaded.borrow_mut().push(list),
                    Err(e) => {
                        eprintln!("{APP_NAME}: blocking: {e}");
                        failed.borrow_mut().push(e);
                    }
                }
                remaining.set(remaining.get() - 1);
                if remaining.get() == 0 {
                    let failed = failed.take();
                    let error = (!failed.is_empty()).then(|| failed.join("; "));
                    *staged.borrow_mut() =
                        Some((generation, staged_ids.clone(), loaded.take(), error));
                    let _ = proxy.send_event(UserEvent::RulesReady);
                }
            },
        );
    }

    fn rules_ready(&mut self) {
        let Some((generation, ids, lists, error)) = self.staged_rules.borrow_mut().take() else {
            return;
        };
        if generation != self.blocking_generation {
            return;
        }
        let reload = self.reload_after_rules.take();
        // After a failure keep the lists in use rather than block less than before,
        // unless nothing is in use yet.
        if error.is_none() || self.rule_lists.is_empty() {
            for tab in self.all_tabs() {
                platform::set_rule_lists(&tab.content, &lists);
            }
            self.rule_lists = lists;
            if let Some(tab) = reload.and_then(|id| self.all_tabs().find(|t| t.id == id)) {
                let _ = tab.webview.reload();
            }
        }
        match error {
            Some(e) => self.blocking_status = format!("block lists failed: {e}"),
            None => {
                platform::prune_rule_lists(blocking::ID_PREFIX, ids);
                self.blocking_status.clear();
            }
        }
        self.refresh_chrome();
    }

    fn toggle_blocking(&mut self) {
        let Some(site) = blocking::site_of(&self.current.tabs[self.current.active].committed_url)
        else {
            return;
        };
        if let Err(e) = self.unblocked.toggle(&site) {
            eprintln!("{APP_NAME}: saving unblocked sites: {e}");
            return;
        }
        if !self.blocklists.is_empty() {
            self.blocking_status = "updating block lists…".into();
            self.reload_after_rules = Some(self.current.tabs[self.current.active].id);
            self.load_blocking();
        }
        self.refresh_chrome();
    }

    fn active_url(&self) -> String {
        let tab = &self.current.tabs[self.current.active];
        tab.webview.url().unwrap_or_else(|_| tab.url.clone())
    }

    fn open_cmdline(&mut self, new_tab: bool, prefill: bool) {
        let text = if prefill {
            self.active_url()
        } else {
            String::new()
        };
        let prompt = if new_tab { "tabOpen" } else { "open" };
        let keys: Vec<&String> = self.config.search.engines.keys().collect();
        let js = format!(
            "openCmd({}, {}, {})",
            serde_json::to_string(prompt).unwrap(),
            serde_json::to_string(&text).unwrap(),
            serde_json::to_string(&keys).unwrap()
        );
        self.show_cmdline(CmdTarget::Open { new_tab }, &js);
    }

    /// Shows `picks` as a list in the command line, to filter by typing and choose from.
    fn open_pick(&mut self, prompt: &str, picks: Vec<Pick>) {
        self.picks = picks;
        self.show_picks(CmdTarget::Pick, prompt);
    }

    fn show_picks(&mut self, target: CmdTarget, prompt: &str) {
        self.show_cmdline(target, "");
        let rows = self.pick_rows("");
        let js = format!(
            "openPick({}, {rows}, {})",
            serde_json::to_string(prompt).unwrap(),
            target.is_key()
        );
        let _ = self.cmdline.evaluate_script(&js);
    }

    /// The picks matching `text`, best first, as rows for the command line, which
    /// is resized to fit them.
    fn pick_rows(&mut self, text: &str) -> serde_json::Value {
        let mut matches: Vec<(i64, usize)> = Vec::new();
        if text.chars().count() <= MAX_FIND_LEN {
            for (i, pick) in self.picks.iter().enumerate() {
                if let Some(score) = fuzzy::score_row(text, &pick.title, &pick.detail) {
                    matches.push((score, i));
                }
            }
        }
        // Stable, so equal scores (and an empty query) keep the list's own order.
        matches.sort_by_key(|&(score, _)| std::cmp::Reverse(score));
        matches.truncate(MAX_PICKS);
        self.cmdline_rows = matches.len().min(PICK_ROWS);
        let _ = self
            .cmdline
            .set_bounds(cmdline_bounds(&self.window, self.cmdline_rows));
        matches
            .iter()
            .map(|&(_, i)| {
                let pick = &self.picks[i];
                let color = match pick.action {
                    PickAction::Session(id) | PickAction::MoveTo(id, _) | PickAction::GlobalTab(id, _) => self.sessions.data.sessions.iter().find(|s| s.id == id).map(|s| &s.color),
                    _ => None,
                };
                serde_json::json!({ "pick": i, "kind": pick.kind, "title": pick.title, "url": pick.detail, "color": color })
            })
            .collect()
    }

    fn edit_config(&self) {
        match config::edit(&data_dir().join("config.toml")) {
            Ok(()) => self.note("SPC R to reload config"),
            Err(e) => {
                eprintln!("quill: cannot edit config: {e}");
                self.note("could not open config.toml in a text editor");
            }
        }
    }

    fn open_palette(&mut self) {
        let mut picks: Vec<_> = self
            .actions
            .iter()
            .filter(|a| a.id != "palette")
            .map(|a| Pick {
                kind: String::new(),
                title: a.desc.clone(),
                detail: a
                    .keys
                    .iter()
                    .map(|k| key_name(k))
                    .collect::<Vec<_>>()
                    .join(", "),
                action: PickAction::Run(a.id.clone()),
            })
            .collect();
        picks.push(Pick {
            kind: String::new(),
            title: "edit config".into(),
            detail: if cfg!(target_os = "macos") {
                "Cmd-,"
            } else {
                "Ctrl-,"
            }
            .into(),
            action: PickAction::EditConfig,
        });
        self.open_pick("run", picks);
    }

    fn open_tabs(&mut self) {
        let picks = self
            .current
            .tabs
            .iter()
            .enumerate()
            .map(|(i, tab)| Pick {
                kind: (i + 1).to_string(),
                title: tab.title.clone(),
                detail: tab.url.clone(),
                action: PickAction::Tab(tab.id),
            })
            .collect();
        self.open_pick("tab", picks);
    }

    fn open_bookmarks(&mut self) {
        if self.bookmarks.all().is_empty() {
            return self.note("no bookmarks yet: SPC m adds this page");
        }
        let picks = self
            .bookmarks
            .all()
            .iter()
            .map(|b| Pick {
                kind: String::new(),
                title: bookmark_label(b),
                detail: b.url.clone(),
                action: PickAction::Bookmark(b.url.clone()),
            })
            .collect();
        self.open_pick("bookmark (Ctrl-D deletes)", picks);
    }

    /// The page a tab shows, when it's one to bookmark or hand to another browser.
    /// WebKit's own URL, which follows a single-page app's pushState as `yy` does;
    /// never one from the page's messages.
    fn page_of(&self, index: usize) -> Option<String> {
        let tab = &self.current.tabs[index];
        let url = tab.webview.url().unwrap_or_else(|_| tab.url.clone());
        (url != START_URL && is_allowed_url(&url)).then_some(url)
    }

    fn open_elsewhere(&mut self) {
        let Some(url) = self.page_of(self.current.active) else {
            return self.note("no page to open elsewhere");
        };
        let apps = external::browsers();
        if apps.is_empty() {
            return self.note("no other browser found");
        }
        let picks = apps
            .into_iter()
            .map(|app| Pick {
                kind: String::new(),
                title: app.name.clone(),
                detail: String::new(),
                action: PickAction::OpenIn(app, url.clone()),
            })
            .collect();
        self.open_pick("open in", picks);
    }

    fn pick(&mut self, index: usize) {
        let picks = std::mem::take(&mut self.picks);
        self.close_cmdline();
        let Some(pick) = picks.into_iter().nth(index) else {
            return;
        };
        match pick.action {
            PickAction::EditConfig => self.edit_config(),
            PickAction::Run(id) => {
                let js = format!("window.quillRun?.({})", serde_json::to_string(&id).unwrap());
                platform::run_in_quill_world(
                    &self.current.tabs[self.current.active].webview.webview(),
                    &js,
                );
            }
            PickAction::Session(id) => self.switch_session(id),
            PickAction::GlobalTab(id, target) => self.focus_global(id, target),
            PickAction::MoveTo(id, tab) => self.move_to_session(id, tab),
            PickAction::Tab(tab) => {
                if let Some(index) = self.index_of(tab) {
                    self.activate(index);
                }
            }
            PickAction::Bookmark(url) => {
                if is_allowed_url(&url) {
                    self.navigate(url);
                } else {
                    eprintln!("{APP_NAME}: refused URL {url}");
                }
            }
            PickAction::OpenIn(app, url) => {
                if let Err(e) = external::open(&app, &url) {
                    eprintln!("{APP_NAME}: {e}");
                    self.note(&format!("cannot open in {}", app.name));
                }
            }
            PickAction::Account(i) => {
                if let Some(KeyRequest {
                    running: Running::Key(key),
                    ..
                }) = &self.key
                {
                    key.answer(webauthn::Answer::Account(i));
                }
            }
            PickAction::KeyOnPhone(phone) => self.choose_key(phone),
        }
    }

    /// Deletes the bookmark at a row of the bookmark list, which stays open
    /// (filtered by `text`, as it was) while it has rows left.
    fn delete_pick(&mut self, index: usize, text: &str) {
        let Some(PickAction::Bookmark(url)) = self.picks.get(index).map(|p| &p.action) else {
            return;
        };
        self.bookmarks.remove(url);
        self.picks.remove(index);
        if self.picks.is_empty() {
            self.close_cmdline();
            return self.note("bookmark removed");
        }
        let rows = self.pick_rows(text);
        let js = format!(
            "showCompletions({rows}, {})",
            serde_json::to_string(text).unwrap()
        );
        let _ = self.cmdline.evaluate_script(&js);
    }

    /// Asks for the quickmark name of the active page's bookmark; Enter saves it.
    fn open_bookmark(&mut self) {
        let Some(url) = self.page_of(self.current.active) else {
            return self.note("no page to bookmark");
        };
        let name = self
            .bookmarks
            .get(&url)
            .and_then(|b| b.name.clone())
            .unwrap_or_default();
        let js = format!(
            "openCmd(\"bookmark as (name, or none)\", {}, [])",
            serde_json::to_string(&name).unwrap()
        );
        let tab = self.current.tabs[self.current.active].id;
        self.show_cmdline(CmdTarget::Bookmark { tab }, &js);
    }

    fn save_bookmark(&mut self, tab: u64, name: &str) {
        let Some(index) = self.index_of(tab) else {
            return;
        };
        let Some(url) = self.page_of(index) else {
            return;
        };
        let name = name.trim();
        let title = self.current.tabs[index].title.clone();
        match self.bookmarks.set(&url, &title, Some(name)) {
            Ok(()) if name.is_empty() => self.note("bookmarked"),
            Ok(()) => self.note(&format!("bookmarked as {name}")),
            Err(e) => self.note(&format!("not bookmarked: {e}")),
        }
    }

    fn unbookmark(&mut self) {
        let removed = self
            .page_of(self.current.active)
            .is_some_and(|url| self.bookmarks.remove(&url));
        self.note(if removed {
            "bookmark removed"
        } else {
            "this page isn't bookmarked"
        });
    }

    /// `SPC p`: a private tab with the command line open on it.
    fn open_private(&mut self) {
        self.open_tab(START_URL, true);
        self.open_cmdline(false, false);
    }

    /// Zooms the active page's site, in every tab showing it. A private tab
    /// zooms alone, so its site isn't written down.
    fn step_zoom(&mut self, step: ZoomStep) {
        let Some(site) = blocking::site_of(&self.current.tabs[self.current.active].committed_url)
        else {
            return self.note("no site to zoom");
        };
        let step = match step {
            ZoomStep::In => zoom::Step::In,
            ZoomStep::Out => zoom::Step::Out,
            ZoomStep::Reset => zoom::Step::Reset,
        };
        let tab = &mut self.current.tabs[self.current.active];
        if tab.private {
            let level = zoom::stepped(tab.zoom.unwrap_or_else(|| self.zoom.level(&site)), step);
            tab.zoom = Some(level);
            let _ = tab.webview.zoom(level);
            return self.note(&format!(
                "zoom {} (this private tab only)",
                zoom::percent(level)
            ));
        }
        let level = self.zoom.step(&site, step);
        for tab in self.all_tabs() {
            if !tab.private && blocking::site_of(&tab.committed_url).as_deref() == Some(&site) {
                let _ = tab.webview.zoom(level);
            }
        }
        self.note(&format!("zoom {}", zoom::percent(level)));
    }

    /// The processes `gm` reports, by row. macOS tells which process shows a
    /// tab but not its network process; on Linux every WebKit process is
    /// quill's child, but which tab it serves isn't known.
    #[cfg(target_os = "macos")]
    fn usage_groups(&self) -> Vec<(&'static str, Vec<u32>)> {
        let pid = |tab: &Tab| platform::web_process_id(&tab.webview.webview());
        let mut all: Vec<u32> = self.all_tabs().filter_map(pid).collect();
        all.sort_unstable();
        all.dedup();
        vec![
            (
                "this tab",
                pid(&self.current.tabs[self.current.active])
                    .into_iter()
                    .collect(),
            ),
            ("all tabs", all),
            ("quill", vec![std::process::id()]),
        ]
    }

    #[cfg(target_os = "linux")]
    fn usage_groups(&self) -> Vec<(&'static str, Vec<u32>)> {
        vec![
            ("web processes", usage::descendants(std::process::id())),
            ("quill", vec![std::process::id()]),
        ]
    }

    /// Measures twice, half a second apart and off this thread, so the popup
    /// can say how busy the processes are and not only what they've used.
    fn show_usage(&self) {
        const BETWEEN: std::time::Duration = std::time::Duration::from_millis(500);
        let groups = self.usage_groups();
        let (proxy, tab) = (
            self.proxy.clone(),
            self.current.tabs[self.current.active].id,
        );
        std::thread::spawn(move || {
            let look = || -> Vec<usage::Usage> {
                groups.iter().map(|(_, pids)| usage::total(pids)).collect()
            };
            let (before, started) = (look(), std::time::Instant::now());
            std::thread::sleep(BETWEEN);
            let (after, seconds) = (look(), started.elapsed().as_secs_f64());
            let rows = groups
                .iter()
                .zip(before.iter().zip(&after))
                .map(|((name, pids), (&b, &a))| match pids.len() {
                    0 => (*name, "not known".to_string()),
                    1 => (*name, usage::label(b, a, seconds)),
                    n => (
                        *name,
                        format!("{} ({n} processes)", usage::label(b, a, seconds)),
                    ),
                })
                .collect();
            let _ = proxy.send_event(UserEvent::Usage { tab, rows });
        });
    }

    /// Says what a key did, in a popup on the active page.
    fn note(&self, text: &str) {
        let js = format!(
            "window.quillNote?.({})",
            serde_json::to_string(text).unwrap()
        );
        platform::run_in_quill_world(
            &self.current.tabs[self.current.active].webview.webview(),
            &js,
        );
    }

    fn open_find(&mut self) {
        let tab = self.current.tabs[self.current.active].id;
        self.show_cmdline(CmdTarget::Find { tab }, "openFind()");
    }

    fn show_cmdline(&mut self, target: CmdTarget, js: &str) {
        self.cancel_find();
        if !target.is_key() {
            self.cancel_key();
        }
        self.hold_pages(target.is_key());
        self.cmdline_target = Some(target);
        self.cmdline_rows = 0;
        self.raise(&self.cmdline);
        let _ = self.cmdline.set_bounds(cmdline_bounds(&self.window, 0));
        let _ = self.cmdline.set_visible(true);
        let _ = self.cmdline.focus();
        if !js.is_empty() {
            let _ = self.cmdline.evaluate_script(js);
        }
    }

    /// Keeps pages from taking the keyboard while a passkey or security key prompt
    /// is open.
    fn hold_pages(&self, hold: bool) {
        #[cfg(target_os = "macos")]
        if self.key_prompt.get() != hold {
            for tab in &self.current.tabs {
                platform::allow_fullscreen(&tab.webview.webview(), !hold);
            }
        }
        self.key_prompt.set(hold);
    }

    /// Searches the active tab's page; `done` keeps the matches and shows the
    /// position in the page, otherwise it goes to the command line.
    fn find(&self, text: &str, done: bool) {
        if text.chars().count() > MAX_FIND_LEN {
            return;
        }
        // In quill's world, so page scripts don't see this call; they can still
        // read the highlighted matches, and so work out the query, from CSS.highlights.
        let js = format!(
            "window.quillFind?.({}, {done})",
            serde_json::to_string(text).unwrap()
        );
        platform::run_in_quill_world(
            &self.current.tabs[self.current.active].webview.webview(),
            &js,
        );
    }

    /// Closes a search left without Enter, clearing its highlights. Doesn't
    /// focus a tab: the caller decides what gets focus.
    fn cancel_find(&mut self) {
        let Some(CmdTarget::Find { tab }) = self.cmdline_target else {
            return;
        };
        self.cmdline_target = None;
        let _ = self.cmdline.set_visible(false);
        if let Some(i) = self.index_of(tab) {
            platform::run_in_quill_world(
                &self.current.tabs[i].webview.webview(),
                "window.quillFindClear?.()",
            );
        }
    }

    /// Open tabs, then history, whose title or URL contains every word typed. Each
    /// URL appears once; an open tab is listed rather than its history entry.
    fn complete(&mut self, text: &str) {
        let words: Vec<String> = text
            .split_whitespace()
            .take(8)
            .map(str::to_lowercase)
            .collect();
        let mut items = Vec::new();
        if !words.is_empty() && text.len() <= MAX_URL_LEN {
            for (i, tab) in self.current.tabs.iter().enumerate() {
                if i != self.current.active && matches_words(&words, &tab.title, &tab.url) {
                    items.push(serde_json::json!({ "kind": "tab", "tab": tab.id, "title": tab.title, "url": tab.url }));
                }
            }
            for b in self.bookmarks.all() {
                if matches_words(&words, &bookmark_label(b), &b.url)
                    && !self.current.tabs.iter().any(|t| t.url == b.url)
                {
                    items.push(serde_json::json!({ "kind": "mark", "title": bookmark_label(b), "url": b.url }));
                }
            }
            items.truncate(COMPLETION_ROWS);
            let word_refs: Vec<&str> = words.iter().map(String::as_str).collect();
            match self.history.complete(&word_refs, COMPLETION_ROWS * 2) {
                Ok(entries) => {
                    for e in entries {
                        if items.len() == COMPLETION_ROWS {
                            break;
                        }
                        if !self.current.tabs.iter().any(|t| t.url == e.url)
                            && self.bookmarks.get(&e.url).is_none()
                        {
                            items.push(
                                serde_json::json!({ "kind": "", "title": e.title, "url": e.url }),
                            );
                        }
                    }
                }
                Err(e) => eprintln!("{APP_NAME}: history: {e}"),
            }
        }
        self.cmdline_rows = items.len();
        let _ = self
            .cmdline
            .set_bounds(cmdline_bounds(&self.window, self.cmdline_rows));
        let js = format!(
            "showCompletions({}, {})",
            serde_json::to_string(&items).unwrap(),
            serde_json::to_string(text).unwrap()
        );
        let _ = self.cmdline.evaluate_script(&js);
    }

    fn close_cmdline(&mut self) {
        self.picks.clear();
        self.cmdline_target = None;
        self.hold_pages(false);
        self.cmdline_rows = 0;
        let _ = self.cmdline.set_visible(false);
        let _ = self.current.tabs[self.current.active].webview.focus();
    }

    /// Lets a new tab's pages use passkeys and security keys, if they're on.
    fn add_webauthn(&self, tab: u64, content: &platform::ContentController) -> webauthn::Replies {
        let replies = webauthn::Replies::default();
        if self.phones() || self.security_keys() {
            let page = webauthn_js(self.phones());
            let proxy = self.proxy.clone();
            let on_message = move |msg| {
                let _ = proxy.send_event(UserEvent::Page { tab, msg });
            };
            platform::add_webauthn(
                content,
                &page,
                WEBAUTHN_BRIDGE_JS,
                replies.clone(),
                on_message,
            );
        }
        replies
    }

    /// Whether pages can use USB security keys.
    fn security_keys(&self) -> bool {
        self.config.security_keys.enabled
    }

    /// Whether pages can use passkeys on a phone.
    fn phones(&self) -> bool {
        self.config.passkeys.enabled && phone::helper().is_some()
    }

    /// Starts a page's passkey or security key request, or refuses it at once.
    fn start_key(&mut self, tab: u64, request: webauthn::Request) {
        if let Err(e) = self.try_start_key(tab, &request) {
            eprintln!("{APP_NAME}: refused a passkey request: {}", e.message);
            self.reply_key(tab, &request.origin, &request.id, Err(e.name));
        }
    }

    fn try_start_key(
        &mut self,
        tab: u64,
        request: &webauthn::Request,
    ) -> Result<(), webauthn::Failure> {
        use webauthn::Failure;
        let phones = self.phones();
        let keys = self.security_keys();
        if !phones && !keys {
            return Err(Failure::refused("passkeys and security keys are off"));
        }
        let active = self.index_of(tab) == Some(self.current.active);
        let busy = match self.cmdline_target {
            None => false,
            // Only how an earlier request ended.
            Some(CmdTarget::Key) => self.key.is_some(),
            // Never takes the command line from someone typing in it.
            Some(_) => true,
        };
        if !active || busy {
            return Err(Failure::refused("quill is busy"));
        }
        // It would keep the keyboard, and get the PIN.
        if self.current.tabs.iter().any(|t| t.dialogs.choosing()) {
            return Err(Failure::refused("a page has a chooser open"));
        }
        let Some(page) = self.live_tab(tab) else {
            return Err(Failure::refused("the page is gone"));
        };
        if page.key_needs_user {
            return Err(Failure::refused(
                "the last one got no answer, and the user did nothing since",
            ));
        }
        let webview = page.webview.webview();
        let url = page.webview.url().unwrap_or_default();
        if url.starts_with("https:")
            && platform::page_trust(&webview).and_then(|t| t.trusted) != Some(true)
        {
            return Err(Failure::new_security(
                "this page's certificate isn't trusted",
            ));
        }
        #[cfg(target_os = "macos")]
        if platform::is_fullscreen(&webview) {
            return Err(Failure::refused("the page is full screen"));
        }
        webauthn::check_page(request, &url)?;
        self.key_token += 1;
        if keys {
            let job = key_job::prepare(request)?;
            let (site, creates) = (site_label(&job.rp_id), job.creates());
            if !phones {
                let running = self.run_security_key(job);
                self.set_key(tab, request, site, running);
                self.show_key("looking for a security key…", "wait");
                return Ok(());
            }
            let purpose = if creates { "register" } else { "sign in" };
            let prompt = format!("{site}: {purpose} with");
            self.set_key(
                tab,
                request,
                site,
                Running::Choosing(Box::new((job, request.clone()))),
            );
            self.picks = [
                ("a phone, by scanning a code", true),
                ("a security key", false),
            ]
            .map(|(title, phone)| Pick {
                kind: String::new(),
                title: title.into(),
                detail: String::new(),
                action: PickAction::KeyOnPhone(phone),
            })
            .into();
            self.show_picks(CmdTarget::KeyAccount, &prompt);
            return Ok(());
        }
        let running = self.run_phone(request)?;
        self.set_key(tab, request, String::new(), running);
        self.show_key("getting a code for your phone…", "wait");
        Ok(())
    }

    fn set_key(&mut self, tab: u64, request: &webauthn::Request, site: String, running: Running) {
        // Opened anew even if it still shows the last request, to get the focus.
        self.cmdline_target = None;
        self.key = Some(KeyRequest {
            token: self.key_token,
            tab,
            id: request.id.clone(),
            origin: request.origin.clone(),
            site,
            creates: request.creates(),
            user_acted: false,
            asks_pin: false,
            running,
        });
    }

    fn run_phone(&self, request: &webauthn::Request) -> Result<Running, webauthn::Failure> {
        let (token, proxy) = (self.key_token, self.proxy.clone());
        let failed = |_| webauthn::Failure::refused("the passkey helper doesn't start");
        let helper = phone::helper().ok_or(()).map_err(failed)?;
        let report = move |step| {
            let _ = proxy.send_event(UserEvent::Key { token, step });
        };
        phone::start(&helper, request, report)
            .map(Running::Phone)
            .map_err(|_| failed(()))
    }

    fn run_security_key(&self, job: key_job::Job) -> Running {
        let (token, proxy) = (self.key_token, self.proxy.clone());
        Running::Key(security_key::start(job, move |step| {
            let _ = proxy.send_event(UserEvent::Key { token, step });
        }))
    }

    /// Goes on with the request once the user chose what to answer it with.
    fn choose_key(&mut self, phone: bool) {
        let Some(mut key) = self.key.take() else {
            return;
        };
        let Running::Choosing(waiting) = key.running else {
            return;
        };
        let (job, request) = *waiting;
        let started = if phone {
            self.run_phone(&request)
        } else {
            Ok(self.run_security_key(job))
        };
        match started {
            Ok(running) => {
                key.running = running;
                self.key = Some(key);
                let text = if phone {
                    "getting a code for your phone…"
                } else {
                    "looking for a security key…"
                };
                self.show_key(text, "wait");
            }
            Err(e) => {
                self.reply_key(key.tab, &key.origin, &key.id, Err(e.name));
                self.note(&e.message);
            }
        }
    }

    /// Answers a page's request, if that page is still there.
    fn reply_key(
        &mut self,
        tab: u64,
        origin: &str,
        id: &str,
        result: Result<serde_json::Value, &str>,
    ) {
        if let Some(tab) = self.live_tab(tab) {
            tab.key_replies.answer(origin, id, result);
        }
    }

    /// Shows a request's state in the command line. `mode` is "pin" (asks for
    /// one), "wait" or "done" (any answer closes it).
    fn show_key(&mut self, text: &str, mode: &str) {
        self.show_key_code(text, mode, None);
    }

    /// The same, with a QR code above it.
    fn show_key_code(&mut self, text: &str, mode: &str, code: Option<webauthn::QrCode>) {
        if let Some(key) = &mut self.key {
            key.asks_pin = mode == "pin";
        }
        let (site, token) = self
            .key
            .as_ref()
            .map_or(("", 0), |k| (k.site.as_str(), k.token));
        let text = if site.is_empty() {
            text.to_string()
        } else {
            format!("{site}: {text}")
        };
        let rows = if code.is_some() { QR_ROWS } else { 0 };
        let js = format!(
            "openKey({}, {}, {token}, {})",
            serde_json::json!(text),
            serde_json::json!(mode),
            code.map_or(serde_json::Value::Null, |c| {
                serde_json::json!({ "size": c.size, "modules": c.modules })
            })
        );
        if self.cmdline_target != Some(CmdTarget::Key) {
            self.show_cmdline(CmdTarget::Key, "");
        }
        if self.cmdline_rows != rows {
            self.cmdline_rows = rows;
            let _ = self.cmdline.set_bounds(cmdline_bounds(&self.window, rows));
        }
        let _ = self.cmdline.evaluate_script(&js);
    }

    /// Ends the passkey or security key request in progress, if there is one. Leaves the
    /// command line as it is.
    fn cancel_key(&mut self) {
        if let Some(key) = self.key.take() {
            self.key_needs_user(key.tab, true);
            self.reply_key(key.tab, &key.origin, &key.id, Err("NotAllowedError"));
        }
    }

    /// Sets whether a tab's pages have to wait for the user before asking again.
    fn key_needs_user(&mut self, tab: u64, needs: bool) {
        if let Some(tab) = self.live_tab(tab) {
            tab.key_needs_user = needs;
        }
    }

    /// Ends the request because its page did. The prompt stays, taking what's
    /// still being typed: the rest of a PIN must not land in the page.
    fn withdraw_key(&mut self) {
        self.show_key("the page cancelled its request · Esc closes", "done");
        let acted = self.key.as_ref().filter(|k| k.user_acted).map(|k| k.tab);
        self.cancel_key();
        // Then it's likely what the user did: following a link, or trying again.
        if let Some(tab) = acted {
            self.key_needs_user(tab, false);
        }
    }

    /// Ends the request because another tab is shown now. A prompt for a PIN
    /// stays, for the same reason: the other tab may be the page's doing.
    fn leave_key(&mut self) {
        let typing = self.key.as_ref().is_some_and(|k| k.asks_pin);
        if typing {
            self.show_key("cancelled, as the tab changed · Esc closes", "done");
        }
        self.cancel_key();
        if !typing {
            self.hide_key();
        }
    }

    /// Closes the command line if it's showing a passkey or security key request.
    fn hide_key(&mut self) {
        if self.cmdline_target.is_some_and(CmdTarget::is_key) {
            self.close_cmdline();
        }
    }

    fn key_step(&mut self, token: u64, step: webauthn::Progress) {
        use webauthn::Progress;
        let Some(key) = self.key.as_mut().filter(|k| k.token == token) else {
            return;
        };
        let purpose = if key.creates { "register" } else { "sign in" };
        // It may have been on its way there when the prompt opened.
        #[cfg(target_os = "macos")]
        if matches!(step, Progress::Pin { .. })
            && platform::is_fullscreen(&self.current.tabs[self.current.active].webview.webview())
        {
            self.cancel_key();
            self.hide_key();
            return;
        }
        match step {
            Progress::Scan { site, code } => {
                key.site = site_label(&site);
                let text = format!("scan with your phone to {purpose} · Esc cancels");
                self.show_key_code(&text, "wait", Some(code));
            }
            Progress::Connecting => self.show_key("connecting to your phone…", "wait"),
            Progress::Approve => self.show_key(&format!("{purpose} on your phone"), "wait"),
            Progress::Insert => {
                self.show_key(&format!("plug in your security key to {purpose}"), "wait")
            }
            Progress::Choose => self.show_key("touch the security key you want to use", "wait"),
            Progress::Touch => {
                self.show_key(&format!("touch your security key to {purpose}"), "wait")
            }
            Progress::Pin { wrong, tries_left } => {
                let tries = match tries_left {
                    Some(1) => ", 1 try left".to_string(),
                    Some(n) => format!(", {n} tries left"),
                    None => String::new(),
                };
                let wrong = if wrong { "wrong PIN" } else { "" };
                let ask = if wrong.is_empty() {
                    format!("security key PIN to {purpose}:")
                } else {
                    format!("{wrong}{tries}:")
                };
                self.show_key(&ask, "pin");
            }
            Progress::Accounts(names) => {
                let prompt = format!("{}: sign in as", key.site);
                self.picks = names
                    .into_iter()
                    .enumerate()
                    .map(|(i, name)| Pick {
                        kind: "key".into(),
                        title: clip(&name, 100),
                        detail: String::new(),
                        action: PickAction::Account(i),
                    })
                    .collect();
                self.show_picks(CmdTarget::KeyAccount, &prompt);
            }
            Progress::Done(result) => {
                let failed = result.as_ref().err().map(|e| e.message.clone());
                if let Some(message) = &failed {
                    self.show_key(&format!("{message} · Esc closes"), "done");
                }
                let key = self.key.take().unwrap();
                if failed.is_some() && !key.user_acted {
                    self.key_needs_user(key.tab, true);
                }
                self.reply_key(key.tab, &key.origin, &key.id, result.map_err(|e| e.name));
                if failed.is_none() {
                    self.hide_key();
                }
            }
        }
    }

    fn tab_changed(&mut self, id: u64) {
        if self.index_of(id).is_some() {
            self.refresh_chrome();
        } else {
            self.schedule_save();
        }
    }

    fn schedule_save(&mut self) {
        // Bound the loss window even if a page continuously updates its title.
        self.save_due
            .get_or_insert_with(|| Instant::now() + Duration::from_secs(1));
    }

    fn refresh_chrome(&mut self) {
        let label = |t: &Tab| {
            let title = if t.title.is_empty() { &t.url } else { &t.title };
            let pin = if t.pinned { "📌 " } else { "" };
            let mute = if t.muted { "🔇 " } else { "" };
            format!("{pin}{mute}{title}")
        };
        let active = &self.current.tabs[self.current.active];
        let unblocked =
            blocking::site_of(&active.committed_url).is_some_and(|s| self.unblocked.covers(&s));
        let named = self.sessions.data.active();
        let show_session = self.session_until.is_some()
            || self.sessions.data.sessions.len() > 1
            || named.name != "Default"
            || named.color != "#80b5ff";
        let prefix = if show_session {
            format!("[{}] ", named.name)
        } else {
            String::new()
        };
        self.window.set_title(&format!(
            "{prefix}[{}/{}] {}{}{}{}",
            self.current.active + 1,
            self.current.tabs.len(),
            label(active),
            match active.mode {
                Mode::Normal => "",
                Mode::Insert => " [insert]",
                Mode::Iframe => " [iframe]",
            },
            if active.private { " [private]" } else { "" },
            if unblocked { " [unblocked]" } else { "" }
        ));
        let list: Vec<serde_json::Value> = self.current.tabs
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let icon = match self.strip_icons.contains(&t.id) {
                    _ if t.icon.is_empty() => serde_json::Value::Null,
                    true => true.into(),
                    false => t.icon.as_str().into(),
                };
                serde_json::json!({ "id": t.id, "title": label(t), "icon": icon, "active": i == self.current.active, "private": t.private })
            })
            .collect();
        let with_icon = self.current.tabs.iter().filter(|t| !t.icon.is_empty());
        self.strip_icons = with_icon.map(|t| t.id).collect();
        let timings = match &active.load_stats {
            _ if !self.timings_pinned => "",
            Some(stats) => stats,
            None => "loading…",
        };
        let status = [
            timings,
            if unblocked { "unblocked" } else { "" },
            self.blocking_status.as_str(),
            self.download_status.as_str(),
        ]
        .iter()
        .filter(|s| !s.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join("   ");
        let js = format!(
            "render({}, {}, {})",
            serde_json::Value::Array(list),
            serde_json::to_string(&status).unwrap(),
            serde_json::json!(
                show_session.then(|| serde_json::json!({"name":named.name,"color":named.color}))
            )
        );
        let _ = self.strip.evaluate_script(&js);
        // "unblocked" alone doesn't bring it back: the title shows that too.
        let show = self.current.tabs.len() > 1
            || self.timings_pinned
            || !self.blocking_status.is_empty()
            || !self.download_status.is_empty();
        if show != self.strip_shown.get() {
            self.strip_shown.set(show);
            let _ = self.strip.set_visible(show || self.session_until.is_some());
            self.relayout();
        }
        self.schedule_save();
    }

    /// Restored tabs other than the active one load only when first shown.
    fn restore(&mut self, saved: session::Session) {
        self.current = self.lazy_session(saved);
        if !self.current.tabs.is_empty() {
            self.activate(self.current.active);
        }
    }

    fn lazy_session(&mut self, saved: session::Session) -> LiveSession {
        let mut live = LiveSession::default();
        for (i, saved_tab) in saved.tabs.into_iter().enumerate() {
            if !is_allowed_url(&saved_tab.url) {
                continue;
            }
            if i <= saved.active {
                live.active = live.tabs.len();
            }
            let mut tab = self.build_tab(&saved_tab.url, false);
            tab.title = saved_tab.title;
            tab.lazy = true;
            tab.pinned = saved_tab.pinned;
            live.tabs.push(tab);
        }
        live
    }

    fn update_download_status(&mut self) {
        let status = {
            let in_flight = self.in_flight.borrow();
            in_flight.last().map(|path| {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                match in_flight.len() - 1 {
                    0 => format!("↓ {name}"),
                    more => format!("↓ {name} (+{more})"),
                }
            })
        };
        if let Some(status) = status {
            self.download_status = status;
            self.download_generation += 1;
        }
        self.refresh_chrome();
    }

    fn relayout(&self) {
        let bounds = tab_bounds(&self.window, self.strip_shown.get());
        for tab in self.all_tabs() {
            let _ = tab.webview.set_bounds(if self.pip == Some(tab.id) {
                pip_bounds(&self.window)
            } else {
                bounds
            });
        }
        let _ = self.strip.set_bounds(strip_bounds(&self.window));
        let _ = self
            .cmdline
            .set_bounds(cmdline_bounds(&self.window, self.cmdline_rows));
    }

    fn index_of(&self, id: u64) -> Option<usize> {
        self.current.tabs.iter().position(|t| t.id == id)
    }

    fn tab_by_id(&self, id: u64) -> Result<usize, String> {
        self.index_of(id)
            .ok_or_else(|| format!("no tab with id {id}"))
    }

    fn control(&mut self, cmd: control::Command) -> control::Reply {
        use control::{Command, Reply};
        use serde_json::{Value, json};
        if matches!(cmd, Command::Back | Command::Forward | Command::Reload) {
            self.current.tabs[self.current.active].key_needs_user = false;
        }
        let active = &self.current.tabs[self.current.active].webview;
        match cmd {
            Command::Open { url, new_tab } => {
                if url.len() > MAX_URL_LEN {
                    return Reply::err("url too long");
                }
                let Some(url) = resolve_input(&url, &self.config.search) else {
                    return Reply::err("refused or empty url");
                };
                if new_tab {
                    self.open_tab(&url, false);
                } else {
                    self.navigate(url);
                }
                Reply::ok(json!({ "id": self.current.tabs[self.current.active].id }))
            }
            Command::ListTabs => Reply::ok(Value::Array(
                self.current.tabs
                    .iter()
                    .enumerate()
                    .map(|(i, t)| {
                        json!({ "id": t.id, "title": t.title, "url": t.url, "active": i == self.current.active, "private": t.private, "pinned": t.pinned, "muted": t.muted })
                    })
                    .collect(),
            )),
            Command::FocusTab { tab } => match self.tab_by_id(tab) {
                Ok(i) => {
                    self.activate(i);
                    self.window.set_minimized(false);
                    self.window.set_focus();
                    Reply::ok(Value::Null)
                }
                Err(e) => Reply::err(e),
            },
            Command::CloseTab { tab } => match self.tab_by_id(tab) {
                Ok(i) => control::Reply {
                    result: Ok(Value::Null),
                    quit: !self.close_tab(i),
                },
                Err(e) => Reply::err(e),
            },
            Command::Back => {
                let _ = active.go_back();
                Reply::ok(Value::Null)
            }
            Command::Forward => {
                let _ = active.go_forward();
                Reply::ok(Value::Null)
            }
            Command::Reload => {
                let _ = active.reload();
                Reply::ok(Value::Null)
            }
            Command::HistorySearch { query, limit } => {
                if query.chars().count() > 1024 {
                    return Reply::err("query too long");
                }
                match self.history.search(&query, limit.clamp(1, 500)) {
                    Ok(entries) => Reply::ok(json!(entries)),
                    Err(e) => Reply::err(format!("history: {e}")),
                }
            }
        }
    }

    /// Returns false when the browser should quit.
    fn handle(&mut self, event: UserEvent) -> bool {
        match event {
            UserEvent::SessionSaved => {
                if let Err(e) = self.sessions.finish() {
                    eprintln!("quill: cannot save sessions: {e}");
                    self.note("could not save sessions");
                }
            }
            UserEvent::Menu(id) => match id.as_str() {
                "edit_config" => self.edit_config(),
                "new_tab" => self.open_cmdline(true, false),
                "private_tab" => self.open_private(),
                "open_location" => self.open_cmdline(false, true),
                "close_tab" => return self.close_tab(self.current.active),
                "zoom_in" => self.step_zoom(ZoomStep::In),
                "zoom_out" => self.step_zoom(ZoomStep::Out),
                "zoom_reset" => self.step_zoom(ZoomStep::Reset),
                "quit" => return false,
                _ => {}
            },
            UserEvent::Page { tab, msg } => {
                if msg.len() > MAX_IPC_LEN {
                    return true;
                }
                let cmd = serde_json::from_str::<PageCmd>(&msg);
                if let Ok(PageCmd::Mode { mode }) = cmd {
                    if let Some(t) = self.live_tab(tab) {
                        t.mode = mode;
                    }
                    if self.index_of(tab) == Some(self.current.active) {
                        self.refresh_chrome();
                    }
                    return true;
                }
                if let Ok(PageCmd::LoadStats(stats)) = &cmd {
                    if let Some(t) = self.live_tab(tab) {
                        t.load_stats = load_stats_label(stats);
                    }
                    if self.timings_pinned && self.index_of(tab) == Some(self.current.active) {
                        self.refresh_chrome();
                    }
                    return true;
                }
                if let Ok(PageCmd::VideoPlaying { playing }) = cmd {
                    if let Some(t) = self.live_tab(tab) {
                        t.playing_video = playing;
                    }
                    return true;
                }
                let cmd = match cmd {
                    Ok(PageCmd::Webauthn(request)) => {
                        self.start_key(tab, request);
                        return true;
                    }
                    Ok(PageCmd::WebauthnUser) => {
                        self.key_needs_user(tab, false);
                        if let Some(key) = self.key.as_mut().filter(|k| k.tab == tab) {
                            key.user_acted = true;
                        }
                        return true;
                    }
                    Ok(PageCmd::WebauthnAbort { id }) => {
                        if self
                            .key
                            .as_ref()
                            .is_some_and(|k| k.tab == tab && k.id == id)
                        {
                            self.withdraw_key();
                        }
                        return true;
                    }
                    cmd => cmd,
                };
                let index = self.current.active;
                // The floating tab only gets to control its own video.
                if self.current.tabs[index].id != tab
                    && !(self.pip == Some(tab)
                        && matches!(
                            cmd,
                            Ok(PageCmd::PipReturn
                                | PageCmd::PipToggle
                                | PageCmd::PipClose
                                | PageCmd::PipEnded)
                        ))
                {
                    return true;
                }
                if matches!(
                    cmd,
                    Ok(PageCmd::Back
                        | PageCmd::Forward
                        | PageCmd::Reload
                        | PageCmd::ToggleBlocking)
                ) {
                    self.key_needs_user(tab, false);
                }
                let webview = &self.current.tabs[index].webview;
                match cmd {
                    Ok(PageCmd::Mode { .. } | PageCmd::VideoPlaying { .. }) => {}
                    Ok(PageCmd::PipEnded) => {
                        if self.pip == Some(tab) {
                            self.hide_pip(false);
                        }
                    }
                    Ok(action @ (PageCmd::PipReturn | PageCmd::PipToggle | PageCmd::PipClose)) => {
                        let Some(i) = self.pip.and_then(|id| self.index_of(id)) else {
                            self.note("no floating video");
                            return true;
                        };
                        if matches!(action, PageCmd::PipReturn) {
                            self.activate(i);
                        } else {
                            if matches!(action, PageCmd::PipClose) {
                                self.hide_pip(true);
                            } else {
                                platform::run_in_quill_world(
                                    &self.current.tabs[i].webview.webview(),
                                    "window.quillPip?.('toggle')",
                                );
                            }
                            if self.cmdline_target.is_none() {
                                let _ = self.current.tabs[index].webview.focus();
                            }
                        }
                    }
                    Ok(PageCmd::Back) => {
                        let _ = webview.go_back();
                    }
                    Ok(PageCmd::Forward) => {
                        let _ = webview.go_forward();
                    }
                    Ok(PageCmd::Reload) => {
                        let _ = webview.reload();
                    }
                    Ok(PageCmd::YankUrl) => copy_to_clipboard(&self.active_url()),
                    Ok(PageCmd::CopyText { text }) => copy_to_clipboard(&text),
                    Ok(PageCmd::ToggleBlocking) => self.toggle_blocking(),
                    Ok(PageCmd::ShowHeaders) => {
                        let tab = &self.current.tabs[index];
                        let view = headers_view(tab.headers.borrow().as_ref(), &tab.committed_url);
                        // In quill's world: page scripts never see the headers or the call.
                        let js = format!("window.quillShowHeaders?.({view})");
                        platform::run_in_quill_world(&tab.webview.webview(), &js);
                    }
                    Ok(PageCmd::ShowRedirects) => {
                        let tab = &self.current.tabs[index];
                        let view = redirects_view(&tab.redirects.borrow(), &tab.committed_url);
                        let js = format!("window.quillShowRedirects?.({view})");
                        platform::run_in_quill_world(&tab.webview.webview(), &js);
                    }
                    Ok(PageCmd::ShowCertificate) => {
                        let tab = &self.current.tabs[index];
                        let webview = tab.webview.webview();
                        let now = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map_or(0.0, |d| d.as_secs_f64());
                        // serverTrust belongs to the committed page, like committed_url.
                        let trust = platform::page_trust(&webview);
                        let view = certificate_view(trust.as_ref(), &tab.committed_url, now);
                        let js = format!("window.quillShowCertificate?.({view})");
                        platform::run_in_quill_world(&webview, &js);
                    }
                    Ok(PageCmd::OpenBackground { url }) => {
                        if url.len() <= MAX_URL_LEN && allow_navigation(&url) {
                            self.open_background_tab(&url);
                        }
                    }
                    Ok(PageCmd::OpenCmdline { new_tab, prefill }) => {
                        self.open_cmdline(new_tab, prefill)
                    }
                    Ok(PageCmd::OpenFind) => self.open_find(),
                    Ok(PageCmd::OpenPalette) => self.open_palette(),
                    Ok(PageCmd::OpenTabs) => self.open_tabs(),
                    Ok(PageCmd::Bookmark) => self.open_bookmark(),
                    Ok(PageCmd::Unbookmark) => self.unbookmark(),
                    Ok(PageCmd::OpenBookmarks) => self.open_bookmarks(),
                    Ok(PageCmd::OpenElsewhere) => self.open_elsewhere(),
                    Ok(PageCmd::Zoom { step }) => self.step_zoom(step),
                    Ok(PageCmd::PinTimings) => {
                        self.timings_pinned = !self.timings_pinned;
                        self.refresh_chrome();
                        self.note(if self.timings_pinned {
                            "timings stay in the tab strip (gD again to stop)"
                        } else {
                            "timings no longer shown"
                        });
                    }
                    Ok(PageCmd::ShowUsage) => self.show_usage(),
                    Ok(PageCmd::OpenPrivate) => self.open_private(),
                    Ok(PageCmd::Sessions) => self.open_sessions(false),
                    Ok(PageCmd::AllTabs) => self.open_global_tabs(),
                    Ok(PageCmd::SessionMove) => self.open_sessions(true),
                    Ok(PageCmd::SessionDelete) => {
                        self.edit_session(SessionEdit::Delete(self.sessions.data.active))
                    }
                    Ok(PageCmd::PinTab) => self.pin_tab(),
                    Ok(PageCmd::MoveLeft) => self.move_tab(-1),
                    Ok(PageCmd::MoveRight) => self.move_tab(1),
                    Ok(PageCmd::MuteTab) => {
                        let tab = &mut self.current.tabs[index];
                        tab.muted = !tab.muted;
                        platform::set_muted(&tab.webview.webview(), tab.muted);
                        self.refresh_chrome();
                    }
                    Ok(PageCmd::DuplicateTab) => {
                        let url = self.active_url();
                        if is_allowed_url(&url) {
                            self.open_tab(&url, self.in_private());
                        }
                    }
                    Ok(PageCmd::YankMarkdown) => {
                        let url = self.active_url();
                        copy_to_clipboard(&markdown_link(&self.current.tabs[index].title, &url));
                        self.note("copied Markdown link");
                    }
                    Ok(PageCmd::ReloadConfig) => {
                        match config::reload(&data_dir().join("config.toml")) {
                            Ok(config) => {
                                if !config.video.auto_pip {
                                    self.hide_pip(false);
                                }
                                self.config = config;
                                self.note("config reloaded");
                            }
                            Err(e) => {
                                eprintln!("quill: cannot reload config: {e}");
                                self.note("cannot reload config.toml · previous settings kept");
                            }
                        }
                    }
                    Ok(PageCmd::SessionNew) => self.edit_session(SessionEdit::New),
                    Ok(PageCmd::SessionRename) => self.edit_session(SessionEdit::Rename),
                    Ok(PageCmd::SessionColor) => self.edit_session(SessionEdit::Color),
                    Ok(PageCmd::SessionLast) => match self.sessions.data.previous {
                        Some(id) => self.switch_session(id),
                        None => self.note("no previous session"),
                    },
                    Ok(PageCmd::LoadStats(_)) => {}
                    Ok(
                        PageCmd::Webauthn(_)
                        | PageCmd::WebauthnAbort { .. }
                        | PageCmd::WebauthnUser,
                    ) => {}
                    Ok(PageCmd::FindCount(count)) => {
                        let label = find_label(count.current, count.total, count.capped);
                        let label = serde_json::to_string(&label).unwrap();
                        if count.done {
                            let js = format!("window.quillFindShow?.({label})");
                            platform::run_in_quill_world(
                                &self.current.tabs[index].webview.webview(),
                                &js,
                            );
                        } else if self.cmdline_target == Some(CmdTarget::Find { tab }) {
                            let _ = self
                                .cmdline
                                .evaluate_script(&format!("showFindCount({label})"));
                        }
                    }
                    Ok(PageCmd::NextTab) => self.cycle(true),
                    Ok(PageCmd::PrevTab) => self.cycle(false),
                    // Numbered from 1, as in the title's [2/5].
                    Ok(PageCmd::GoToTab { number }) => {
                        if (1..=self.current.tabs.len()).contains(&number) {
                            self.activate(number - 1);
                        }
                    }
                    Ok(PageCmd::LastTab) => {
                        if let Some(i) = self.current.previous.and_then(|id| self.index_of(id)) {
                            self.activate(i);
                        }
                    }
                    Ok(PageCmd::CloseTab) => return self.close_tab(self.current.active),
                    Ok(PageCmd::ReopenTab) => {
                        if let Some(url) = self.current.closed.pop() {
                            self.open_tab(&url, false);
                        }
                    }
                    Err(e) => eprintln!("{APP_NAME}: ignored page message: {e}"),
                }
            }
            UserEvent::CmdLine(msg) => match serde_json::from_str::<CmdLineMsg>(&msg) {
                Ok(CmdLineMsg::Submit { text }) => {
                    let target = self.cmdline_target;
                    self.close_cmdline();
                    match target {
                        Some(CmdTarget::Find { .. }) => self.find(&text, true),
                        Some(CmdTarget::Bookmark { tab }) => self.save_bookmark(tab, &text),
                        Some(CmdTarget::Open { new_tab }) => {
                            // A quickmark's name opens its page, ahead of the search rules.
                            let quickmark = self
                                .bookmarks
                                .by_name(text.trim())
                                .map(|b| b.url.clone())
                                .filter(|url| is_allowed_url(url));
                            if let Some(url) =
                                quickmark.or_else(|| resolve_input(&text, &self.config.search))
                            {
                                if new_tab {
                                    self.open_tab(&url, self.in_private());
                                } else {
                                    self.navigate(url);
                                }
                            }
                        }
                        Some(CmdTarget::Session(edit)) => self.submit_session(edit, text.trim()),
                        Some(CmdTarget::Pick) | None => {}
                        Some(CmdTarget::Key) => {}
                        Some(CmdTarget::KeyAccount) => {}
                    }
                }
                Ok(CmdLineMsg::Complete { text }) => match self.cmdline_target {
                    Some(CmdTarget::Open { .. }) => self.complete(&text),
                    Some(target) if target.picks() => {
                        let rows = self.pick_rows(&text);
                        let js = format!(
                            "showCompletions({rows}, {})",
                            serde_json::to_string(&text).unwrap()
                        );
                        let _ = self.cmdline.evaluate_script(&js);
                    }
                    _ => {}
                },
                Ok(CmdLineMsg::Delete { index, text }) => {
                    if self.cmdline_target == Some(CmdTarget::Pick) {
                        self.delete_pick(index, &text);
                    }
                }
                Ok(CmdLineMsg::Pick { index }) => {
                    if self.cmdline_target.is_some_and(CmdTarget::picks) {
                        self.pick(index);
                    }
                }
                Ok(CmdLineMsg::Pin { token, text }) => {
                    if let Some(key) = self.key.as_ref().filter(|k| k.token == token)
                        && let Running::Key(key) = &key.running
                    {
                        key.answer(webauthn::Answer::Pin(text));
                        self.show_key("checking the PIN…", "wait");
                    }
                }
                Ok(CmdLineMsg::Find { text }) => {
                    if let Some(CmdTarget::Find { .. }) = self.cmdline_target {
                        self.find(&text, false);
                    }
                }
                Ok(CmdLineMsg::SwitchTab { tab }) => {
                    self.close_cmdline();
                    if let Some(index) = self.index_of(tab) {
                        self.activate(index);
                    }
                }
                Ok(CmdLineMsg::Cancel) => {
                    self.cancel_find();
                    self.cancel_key();
                    self.close_cmdline();
                }
                Err(e) => eprintln!("{APP_NAME}: ignored command line message: {e}"),
            },
            UserEvent::Strip(msg) => match serde_json::from_str::<StripMsg>(&msg) {
                Ok(StripMsg::Ready) => {
                    self.strip_icons.clear();
                    self.refresh_chrome();
                }
                Ok(StripMsg::Focus { index }) if index < self.current.tabs.len() => {
                    self.activate(index)
                }
                Ok(StripMsg::Close { tab }) => {
                    if let Some(index) = self.index_of(tab) {
                        return self.close_tab(index);
                    }
                }
                _ => {}
            },
            UserEvent::Title { tab, title } => {
                // A lazy tab shows its saved title until it actually loads.
                if let Some(t) = self.live_tab(tab).filter(|t| !t.lazy) {
                    t.title.clone_from(&title);
                    // WebKit clears the title just before the next page commits;
                    // that blank belongs to no page, so keep it out of history.
                    if let Some(visit) = t.visit
                        && !title.is_empty()
                    {
                        self.history.set_title(visit, title);
                    }
                    self.tab_changed(tab);
                }
            }
            UserEvent::Icon { tab, icon } => {
                if let Some(t) = self.live_tab(tab).filter(|t| t.icon != icon) {
                    t.icon = icon;
                    self.strip_icons.remove(&tab);
                    if self.index_of(tab).is_some() {
                        self.refresh_chrome();
                    }
                }
            }
            UserEvent::Key { token, step } => self.key_step(token, step),
            UserEvent::Committed { tab, url } => {
                if self.key.as_ref().is_some_and(|k| k.tab == tab) {
                    self.withdraw_key();
                }
                if self.pip == Some(tab) {
                    self.hide_pip(false);
                }
                let site = blocking::site_of(&url);
                let saved = site.as_ref().map_or(1.0, |s| self.zoom.level(s));
                let mut old_icon = false;
                if let Some(t) = self.live_tab(tab) {
                    // Another page of the site most likely has the same one.
                    if !t.icon.is_empty() && site != blocking::site_of(&t.committed_url) {
                        t.icon.clear();
                        old_icon = true;
                    }
                    let _ = t.webview.zoom(t.zoom.unwrap_or(saved));
                    t.playing_video = false;
                    // The new page reports its mode only once it leaves normal.
                    let mode_reset = std::mem::replace(&mut t.mode, Mode::Normal) != Mode::Normal;
                    t.committed_url = url.clone();
                    t.visit = None;
                    t.load_stats = None;
                    if url != START_URL && !t.private {
                        match self.history.add_visit(&url, "") {
                            Ok(visit) => self.live_tab(tab).unwrap().visit = Some(visit),
                            Err(e) => eprintln!("{APP_NAME}: history: {e}"),
                        }
                    }
                    if old_icon && self.index_of(tab).is_some()
                        || (self.timings_pinned || mode_reset)
                            && self.index_of(tab) == Some(self.current.active)
                    {
                        self.refresh_chrome();
                    }
                }
            }
            UserEvent::Control(cmd, reply) => {
                let _ = reply.send(self.control(cmd));
            }
            UserEvent::Quit => return false,
            UserEvent::RulesReady => self.rules_ready(),
            UserEvent::DownloadStarted { tab } => {
                // The navigation became a download and never committed, so the tab
                // still shows its previous page; don't save the download URL as its URL.
                if let Some(tab) = self.live_tab(tab) {
                    tab.pending_url = None;
                    tab.url = tab
                        .webview
                        .url()
                        .unwrap_or_else(|_| tab.committed_url.clone());
                }
                self.update_download_status();
            }
            UserEvent::DownloadDone { path, ok } => {
                self.in_flight.borrow_mut().retain(|p| *p != path);
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                if ok {
                    self.download_status = match downloads::quarantine(&path) {
                        Ok(()) => format!("✓ {name}"),
                        Err(e) => {
                            eprintln!("{APP_NAME}: {e}");
                            format!("✓ {name} (not quarantined)")
                        }
                    };
                } else {
                    self.download_status = format!("✗ {name}");
                }
                self.download_generation += 1;
                if self.in_flight.borrow().is_empty() {
                    let (proxy, generation) = (self.proxy.clone(), self.download_generation);
                    std::thread::spawn(move || {
                        std::thread::sleep(std::time::Duration::from_secs(5));
                        let _ = proxy.send_event(UserEvent::ClearDownloadStatus(generation));
                    });
                    self.refresh_chrome();
                } else {
                    self.update_download_status();
                }
            }
            UserEvent::ClearDownloadStatus(generation) => {
                if generation == self.download_generation && self.in_flight.borrow().is_empty() {
                    self.download_status.clear();
                    self.refresh_chrome();
                }
            }
            UserEvent::UrlChanged { tab, url } => {
                if let Some(tab) = self.live_tab(tab) {
                    // Until its first load starts, a tab keeps the URL it's about to load,
                    // and if that load fails WebKit falls back to about:blank: keep the
                    // URL it tried, so the session doesn't lose it.
                    let failed_first_load = url == START_URL && tab.committed_url == START_URL;
                    if tab.blank_ready
                        && !tab.lazy
                        && tab.pending_url.is_none()
                        && !failed_first_load
                        && tab.url != url
                    {
                        tab.url = url;
                        let id = tab.id;
                        self.tab_changed(id);
                    }
                }
            }
            UserEvent::Usage { tab, rows } => {
                if self.index_of(tab) == Some(self.current.active) {
                    let js = format!(
                        "window.quillShowUsage?.({})",
                        serde_json::to_string(&rows).unwrap()
                    );
                    platform::run_in_quill_world(
                        &self.current.tabs[self.current.active].webview.webview(),
                        &js,
                    );
                }
            }
            UserEvent::NewWindow { tab, url } => {
                if self.index_of(tab) == Some(self.current.active)
                    && url.len() <= MAX_URL_LEN
                    && allow_navigation(&url)
                {
                    // While a request waits, only the user opens tabs from its page.
                    if (self.key.as_ref()).is_some_and(|k| k.tab == tab && !k.user_acted) {
                        return true;
                    }
                    let needs = self.current.tabs[self.current.active].key_needs_user;
                    self.open_tab(&url, self.in_private());
                    // A page can't get around it by asking from a new tab.
                    self.current.tabs[self.current.active].key_needs_user = needs;
                }
            }
            UserEvent::Url { tab, url } => {
                if let Some(tab) = self.live_tab(tab) {
                    let first_load = !tab.blank_ready;
                    tab.blank_ready = true;
                    if tab.lazy {
                        return true;
                    }
                    if let Some(pending) = tab.pending_url.take().filter(|_| first_load) {
                        tab.url.clone_from(&pending);
                        let _ = tab.webview.load_url(&pending);
                        return true;
                    }
                    tab.url = url;
                    // Back/forward cache restores don't rerun document-start scripts.
                    #[cfg(target_os = "macos")]
                    if !macos::supports_native_mute(&tab.webview.webview()) {
                        platform::run_in_quill_world(
                            &tab.webview.webview(),
                            &format!("window.quillMute?.({})", tab.muted),
                        );
                    }
                    // WebKit can report the title before the commit, so set it again here.
                    let (id, visit, title) = (tab.id, tab.visit, tab.title.clone());
                    if let Some(visit) = visit
                        && !title.is_empty()
                    {
                        self.history.set_title(visit, title);
                    }
                    self.tab_changed(id);
                }
            }
        }
        true
    }
}

fn remove_socket(path: &Path) {
    if let Err(e) = std::fs::remove_file(path) {
        eprintln!("{APP_NAME}: cannot remove {}: {e}", path.display());
    }
}

fn main() {
    let data_dir = data_dir();
    let socket_path = data_dir.join("ctl.sock");
    #[cfg(not(target_os = "macos"))]
    let handed_over = start_input(std::env::args());
    let listener = match control::bind(&socket_path) {
        Ok(l) => l,
        // Already running: a URL goes to that instance, as a new tab.
        #[cfg(not(target_os = "macos"))]
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse && handed_over.is_some() => {
            let url = handed_over.unwrap_or_default();
            match control::open_in_running(&socket_path, &url) {
                Ok(()) => return,
                Err(e) => fail(&format!("cannot open {url} in the running quill: {e}")),
            }
        }
        Err(e) => {
            eprintln!("{APP_NAME}: control socket {}: {e}", socket_path.display());
            std::process::exit(1);
        }
    };
    let history = history::History::open(&data_dir.join("history.db"))
        .unwrap_or_else(|e| fail(&format!("cannot open history: {e}")));

    let event_loop: EventLoop<UserEvent> = EventLoopBuilder::with_user_event().build();
    let proxy = event_loop.create_proxy();
    control::spawn(listener, proxy.clone());
    let menu_proxy = proxy.clone();
    #[cfg(target_os = "macos")]
    let menu = {
        MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |event: MenuEvent| {
            let _ = menu_proxy.send_event(UserEvent::Menu(event.id.0));
        })));
        build_menu()
    };

    let window = WindowBuilder::new()
        .with_title(APP_NAME)
        .with_inner_size(LogicalSize::new(1200.0, 800.0))
        .build(&event_loop)
        .expect("cannot create window");
    #[cfg(target_os = "linux")]
    platform::shortcuts(&window, move |id| {
        let _ = menu_proxy.send_event(UserEvent::Menu(id.to_string()));
    });
    let sessions = session::Store::open(&data_dir).unwrap_or_else(|e| fail(&e));
    let saved = sessions.data.active().session.clone();
    let unblocked = blocking::Allowlist::load(data_dir.join("unblocked-sites.txt"));
    let blocklists = blocking::lists(&data_dir);
    let config = config::load(&data_dir.join("config.toml"));
    let mut browser = Browser::new(
        window, proxy, history, sessions, blocklists, unblocked, config,
    );
    browser.load_blocking();
    browser.restore(saved);
    match arg_url(&browser.config.search) {
        Some(url) => browser.open_tab(&url, false),
        None if browser.current.tabs.is_empty() => browser.open_tab(START_URL, false),
        None => {}
    }
    let mut browser = Some(browser);

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        if let Event::LoopDestroyed = event {
            remove_socket(&socket_path);
            return;
        }
        let Some(b) = browser.as_mut() else {
            return;
        };
        // The socket closes the last tab before sending Quit so the reply can be flushed.
        if b.current.tabs.is_empty() && !matches!(event, Event::UserEvent(UserEvent::Quit)) {
            return;
        }
        let keep_running = match event {
            #[cfg(target_os = "macos")]
            Event::NewEvents(StartCause::Init) => {
                menu.init_for_nsapp();
                macos::start_updates(&b.window);
                true
            }
            Event::WindowEvent {
                event: WindowEvent::Resized(_),
                ..
            } => {
                b.relayout();
                true
            }
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => false,
            Event::Opened { urls } => {
                for url in urls {
                    if matches!(url.scheme(), "http" | "https")
                        && url.as_str().len() <= MAX_URL_LEN
                        && platform::parses_as_url(url.as_str())
                    {
                        b.open_external(url.as_str());
                    } else {
                        eprintln!("{APP_NAME}: refused URL {url}");
                    }
                }
                true
            }
            Event::UserEvent(event) => b.handle(event),
            _ => true,
        };
        let now = Instant::now();
        if (!keep_running || b.save_due.is_some_and(|end| now >= end))
            && let Err(e) = b.history.flush_titles()
        {
            eprintln!("quill: history: {e}");
        }
        if !keep_running {
            b.save_session();
            browser = None;
            *control_flow = ControlFlow::Exit;
            return;
        }
        if b.session_until.is_some_and(|end| now >= end) {
            b.session_until = None;
            if !b.strip_shown.get() {
                let _ = b.strip.set_visible(false);
            }
            b.refresh_chrome();
        }
        if b.save_due.is_some_and(|end| now >= end) {
            b.autosave();
        }
        if let Some(next) = b.save_due.into_iter().chain(b.session_until).min() {
            *control_flow = ControlFlow::WaitUntil(next);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::{
        ACTIONS_JSON, Action, FindCount, MAX_REDIRECT_URL, PageCmd, certificate_view, cookie_names,
        find_label, headers_view, key_name, load_stats_label, markdown_link, matches_words,
        navigation_verdict, redirects_view, resolve_input,
    };
    use crate::config::{Search, tests::example};
    use crate::platform::{self, Target, Verdict, parses_as_url};

    #[test]
    fn the_page_script_is_told_what_works() {
        let js = super::webauthn_js(true);
        assert!(js.contains("const phones = true;"));
        assert_eq!(
            js.contains("const replace = true;"),
            cfg!(target_os = "macos")
        );
        assert!(super::webauthn_js(false).contains("const phones = false;"));
    }

    /// The palette, the key popups and the keys themselves all come from
    /// actions.json: each action needs its code in inject.js, and no key two meanings.
    #[test]
    fn actions_match_inject_js() {
        let actions: Vec<Action> = serde_json::from_str(ACTIONS_JSON).unwrap();
        let inject = include_str!("../assets/inject.js");
        let table = inject
            .split_once("const run = {")
            .and_then(|(_, rest)| rest.split_once("\n  };"))
            .unwrap()
            .0;
        let coded: Vec<&str> = table
            .lines()
            .filter_map(|line| line.trim().split_once(": ").map(|(id, _)| id))
            .collect();
        let listed: Vec<&str> = actions.iter().map(|a| a.id.as_str()).collect();
        let mut sorted = (coded, listed.clone());
        sorted.0.sort_unstable();
        sorted.1.sort_unstable();
        assert_eq!(sorted.0, sorted.1);
        let ids: std::collections::HashSet<_> = listed.iter().collect();
        assert_eq!(ids.len(), listed.len());
        let keys: Vec<&String> = actions.iter().flat_map(|a| &a.keys).collect();
        let unique: std::collections::HashSet<_> = keys.iter().collect();
        assert_eq!(keys.len(), unique.len());
        for key in &keys {
            assert!(
                !keys
                    .iter()
                    .any(|other| other != key && other.starts_with(key.as_str())),
                "unreachable binding after {key}"
            );
        }
        assert!(actions.iter().all(|a| !a.desc.is_empty()));
        // Each command the table sends is one Rust takes.
        for cmd in table.split("cmd: \"").skip(1) {
            let json = format!(
                "{{\"cmd\": \"{}}}",
                cmd.split('}').next().unwrap().trim_end()
            )
            .replace("new_tab:", "\"new_tab\":")
            .replace("prefill:", "\"prefill\":")
            .replace("step:", "\"step\":");
            assert!(serde_json::from_str::<PageCmd>(&json).is_ok(), "{json}");
        }
    }

    #[test]
    fn load_stats_for_the_strip() {
        let stats = |json: &str| match serde_json::from_str::<PageCmd>(json) {
            Ok(PageCmd::LoadStats(stats)) => load_stats_label(&stats),
            other => panic!("{other:?}"),
        };
        assert_eq!(
            stats(
                r#"{"cmd":"load_stats","first_byte":120.4,"dom_ready":340,"load":512.6,"requests":34,"bytes":1258291,"partial":false}"#
            )
            .unwrap(),
            "first byte 120 ms · dom 340 ms · load 513 ms · 34 requests, 1.2 MB"
        );
        assert_eq!(
            stats(
                r#"{"cmd":"load_stats","first_byte":0,"dom_ready":5,"load":9,"requests":1,"bytes":2048,"partial":true}"#
            )
            .unwrap(),
            "first byte 0 ms · dom 5 ms · load 9 ms · 1 request, 2 KB+"
        );
        assert_eq!(
            stats(
                r#"{"cmd":"load_stats","first_byte":-1,"dom_ready":5,"load":9,"requests":1,"bytes":2048,"partial":true}"#
            ),
            None
        );
        assert!(serde_json::from_str::<PageCmd>(r#"{"cmd":"load_stats","load":"x"}"#).is_err());
    }

    #[test]
    fn markdown_link_escapes_title_and_balances_url() {
        assert_eq!(
            markdown_link("A [draft]\nB", "https://example.org/a)b"),
            r"[A \[draft\] B](https://example.org/a%29b)"
        );
        assert_eq!(
            markdown_link("", "https://example.org"),
            "[https://example.org](https://example.org)"
        );
    }

    #[test]
    fn key_names() {
        assert_eq!(key_name(" a"), "SPC a");
        assert_eq!(key_name(" ss"), "SPC s s");
        assert_eq!(key_name("  "), "SPC SPC");
        assert_eq!(key_name("gg"), "gg");
    }

    #[test]
    fn options_are_not_start_input() {
        let input = |args: &[&str]| super::start_input(args.iter().map(|a| a.to_string()));
        assert_eq!(input(&["quill"]), None);
        assert_eq!(
            input(&["quill", "example.com"]).as_deref(),
            Some("example.com")
        );
        assert_eq!(input(&["quill", "--incognito"]), None);
        assert_eq!(
            input(&["quill", "--incognito", "https://a.example/"]).as_deref(),
            Some("https://a.example/")
        );
        assert_eq!(
            input(&["quill", "-x", "rust book", "second"]).as_deref(),
            Some("rust book")
        );
    }

    #[test]
    fn url_parsing() {
        for url in [
            "https://example.com:badport",
            "https://a b.com/",
            "https://[::1",
            "https://ex%ample.com",
        ] {
            assert!(!parses_as_url(url), "{url}");
        }
        for url in [
            "https://example.com/",
            "http://localhost:8080/a?b=c#d",
            "https://[::1]:8443/",
            "about:blank",
            "https://duckduckgo.com/?q=%C4%8Devapi",
        ] {
            assert!(parses_as_url(url), "{url}");
        }
    }

    #[test]
    fn navigation_policy() {
        let v = navigation_verdict;
        let (main, sub, new, dl) = (
            Target::MainFrame,
            Target::Subframe,
            Target::NewWindow,
            Target::Download,
        );
        for t in [main, sub, new, dl] {
            assert_eq!(v("https://a.b/", t), Verdict::Allow);
            assert_eq!(v("HTTP://a.b/", t), Verdict::Allow);
            for url in [
                "javascript:alert(1)",
                "file:///etc/passwd",
                "quill://x",
                "about:config",
            ] {
                assert_eq!(v(url, t), Verdict::Refuse, "{url} {t:?}");
            }
        }
        assert_eq!(v("about:blank", main), Verdict::Allow);
        assert_eq!(v("about:blank", sub), Verdict::Allow);
        assert_eq!(v("about:srcdoc", main), Verdict::Refuse);
        assert_eq!(v("about:srcdoc", new), Verdict::Refuse);
        assert_eq!(v("about:srcdoc", sub), Verdict::Allow);
        assert_eq!(v("about:srcdoc", dl), Verdict::Refuse);
        let blob = "blob:https://a.b/0d95-7b71";
        assert_eq!(v(blob, main), Verdict::DownloadOnly);
        assert_eq!(v(blob, new), Verdict::DownloadOnly);
        assert_eq!(v(blob, sub), Verdict::Allow);
        assert_eq!(v(blob, dl), Verdict::Allow);
        let data = "DATA:text/html,<h1>x";
        assert_eq!(v(data, main), Verdict::Refuse);
        assert_eq!(v(data, new), Verdict::Refuse);
        assert_eq!(v(data, sub), Verdict::Allow);
        assert_eq!(v(data, dl), Verdict::Allow);
    }

    #[test]
    fn certificate_view_rows() {
        let day = 86_400.0;
        let now = 1_000.0 * day;
        let cert = |subject: &str, to: f64, self_issued| platform::Certificate {
            subject: subject.into(),
            not_before: Some(now - 10.0 * day),
            not_after: Some(to),
            self_issued,
        };
        let trust = |chain, trusted| platform::PageTrust {
            trusted,
            only_secure_content: Some(true),
            chain,
            dns_names: (0..25).map(|i| format!("h{i}.example")).collect(),
        };
        let ok = trust(
            vec![
                cert("a.example", now + 5.5 * day, false),
                cert("Root", now + 900.0 * day, true),
            ],
            Some(true),
        );
        let view = certificate_view(Some(&ok), "https://u@a.example:8443/x?y", now);
        assert_eq!(view["host"], "a.example:8443");
        assert_eq!(view["verdict"], "trusted");
        assert_eq!(view["certs"][0]["state"], "5 days left");
        assert_eq!(view["certs"][1]["role"], "root");
        assert_eq!(view["certs"][1]["state"], "");
        let names = view["names"].as_str().unwrap();
        assert!(names.starts_with("h0.example, ") && names.ends_with("h19.example, … 5 more"));

        let bad = trust(vec![cert("a.example", now - 2.5 * day, true)], Some(false));
        let view = certificate_view(Some(&bad), "https://a.example/", now);
        assert_eq!(view["verdict"], "NOT trusted");
        assert_eq!(view["certs"][0]["role"], "leaf");
        assert_eq!(view["certs"][0]["state"], "expired 3 days ago");

        let http = certificate_view(Some(&ok), "http://a.example/", now);
        assert!(http.get("note").is_some() && http.get("certs").is_none());
        assert!(
            certificate_view(None, "https://a.example/", now)
                .get("note")
                .is_some()
        );
    }

    #[test]
    fn set_cookie_values_stay_hidden() {
        let joined = "sid=abc123; Path=/; Expires=Wed, 21 Oct 2026 07:28:00 GMT; HttpOnly, theme=dark; Path=/";
        assert_eq!(cookie_names(joined), "sid=…, theme=…");
        assert_eq!(cookie_names("garbage"), "");
        let page = platform::PageHeaders {
            url: "https://a.example/".into(),
            status: 200,
            headers: vec![
                ("Set-Cookie".into(), "sid=secret".into()),
                ("Content-Type".into(), "text/html".into()),
            ],
        };
        let view = headers_view(Some(&page), "https://a.example/").to_string();
        assert!(!view.contains("secret"), "{view}");
        assert!(
            view.find("content-type") < view.find("set-cookie"),
            "{view}"
        );
        let stale = headers_view(Some(&page), "https://b.example/");
        assert!(stale.get("note").is_some());
    }

    #[test]
    fn redirect_chain_view() {
        let chain = |urls: &[&str]| urls.iter().map(|u| u.to_string()).collect::<Vec<_>>();
        let hops = chain(&[
            "http://a.example/",
            "https://a.example/",
            "https://b.example/x",
        ]);
        let view = redirects_view(&hops, "https://b.example/x");
        assert_eq!(view["hops"], serde_json::json!(hops));
        let single = redirects_view(&chain(&["https://b.example/"]), "https://b.example/");
        assert_eq!(single["hops"].as_array().map(Vec::len), Some(1));
        assert!(
            redirects_view(&hops, "https://a.example/")
                .get("note")
                .is_some()
        );
        assert!(
            redirects_view(&[], "https://a.example/")
                .get("note")
                .is_some()
        );
        let long = format!("https://a.example/?{}", "q".repeat(500));
        let view = redirects_view(&chain(&[&long]), &long);
        let shown = view["hops"][0].as_str().unwrap();
        assert_eq!(shown.chars().count(), MAX_REDIRECT_URL + 1);
        assert!(shown.ends_with('…'));
    }

    #[test]
    fn find_position() {
        assert_eq!(find_label(0, 0, false), "no matches");
        assert_eq!(find_label(3, 17, false), "3/17");
        assert_eq!(find_label(1, 1000, true), "1/1000+");
        let msg = r#"{"cmd":"find_count","current":3,"total":17,"capped":false,"done":true}"#;
        assert!(matches!(
            serde_json::from_str(msg),
            Ok(PageCmd::FindCount(FindCount {
                current: 3,
                total: 17,
                capped: false,
                done: true
            }))
        ));
    }

    #[test]
    fn tab_completion_needs_every_word() {
        let words = |text: &str| -> Vec<String> {
            text.split_whitespace().map(str::to_lowercase).collect()
        };
        let m = |text: &str| {
            matches_words(&words(text), "Hacker News", "https://news.ycombinator.com/")
        };
        assert!(m("hacker"));
        assert!(m("NEWS ycomb"));
        assert!(m("hacker ycombinator.com"));
        assert!(!m("hacker lobsters"));
        assert!(matches_words(
            &words("zürich"),
            "Zürich – Wikipedia",
            "https://x/"
        ));
        assert!(matches_words(&words("ZÜRICH"), "Zürich", "https://x/"));
    }

    #[test]
    fn input_never_opens_blob_or_data() {
        for text in [
            "data:text/html,<h1>x",
            "blob:https://a.b/0d95-7b71",
            "javascript:alert(1)",
        ] {
            let url = resolve_input(text, &Search::default());
            assert!(
                url.as_deref()
                    .is_none_or(|u| u.starts_with("https://duckduckgo.com/?q=")),
                "{text} -> {url:?}"
            );
        }
        assert_eq!(resolve_input("blob://a.b/x", &Search::default()), None);
        assert_eq!(resolve_input("data://x", &Search::default()), None);
    }

    #[test]
    fn input_rule() {
        let search = Search::default();
        let r = |s: &str| resolve_input(s, &search);
        assert_eq!(r("example.com").as_deref(), Some("https://example.com"));
        assert_eq!(
            r("example.com/a?b=c").as_deref(),
            Some("https://example.com/a?b=c")
        );
        assert_eq!(
            r("localhost:8080").as_deref(),
            Some("https://localhost:8080")
        );
        assert_eq!(r("http://x.y").as_deref(), Some("http://x.y"));
        assert_eq!(r("192.168.1.1").as_deref(), Some("https://192.168.1.1"));
        assert_eq!(
            r("xn--e1afmkfd.xn--p1ai/a").as_deref(),
            Some("https://xn--e1afmkfd.xn--p1ai/a")
        );
        assert_eq!(
            r("notes.xn--").as_deref(),
            Some("https://duckduckgo.com/?q=notes.xn--")
        );
        assert_eq!(r("about:blank").as_deref(), Some("about:blank"));
        assert_eq!(
            r("rust borrow checker").as_deref(),
            Some("https://duckduckgo.com/?q=rust%20borrow%20checker")
        );
        assert_eq!(r("foo").as_deref(), Some("https://duckduckgo.com/?q=foo"));
        assert_eq!(
            r("čevapi 東京").as_deref(),
            Some("https://duckduckgo.com/?q=%C4%8Devapi%20%E6%9D%B1%E4%BA%AC")
        );
        // Without "://" it's not a scheme, so it's searched as text, never opened.
        assert_eq!(
            r("javascript:alert(1)").as_deref(),
            Some("https://duckduckgo.com/?q=javascript%3Aalert%281%29")
        );
        assert_eq!(r("javascript://x.y/%0Aalert(1)"), None);
        assert_eq!(r("file:///etc/passwd"), None);
        assert_eq!(r("  "), None);
        // Foundation can't parse these, and wry would crash loading them.
        assert_eq!(r("https://example.com:badport"), None);
        assert_eq!(r("https://a b.com/"), None);
        assert_eq!(r("http://[::1"), None);
    }

    #[test]
    fn keyword_engines() {
        let search = example();
        let r = |s: &str| resolve_input(s, &search);
        assert_eq!(
            r("gh tokio UnixListener").as_deref(),
            Some("https://github.com/search?q=tokio%20UnixListener&type=code")
        );
        assert_eq!(
            r("w rust").as_deref(),
            Some("https://en.wikipedia.org/w/index.php?search=rust")
        );
        assert_eq!(
            r("  g   a&b=c  ").as_deref(),
            Some("https://www.google.com/search?q=a%26b%3Dc")
        );
        // With text after it, the keyword wins over a URL.
        assert_eq!(
            r("g example.com").as_deref(),
            Some("https://www.google.com/search?q=example.com")
        );
        assert_eq!(r("example.com").as_deref(), Some("https://example.com"));
        assert_eq!(r("g").as_deref(), Some("https://duckduckgo.com/?q=g"));
        assert_eq!(r("g  ").as_deref(), Some("https://duckduckgo.com/?q=g"));
        assert_eq!(
            r("G foo").as_deref(),
            Some("https://duckduckgo.com/?q=G%20foo")
        );
        assert_eq!(
            r("yt cats").as_deref(),
            Some("https://duckduckgo.com/?q=yt%20cats")
        );
        assert_eq!(
            r("w Zürich").as_deref(),
            Some("https://en.wikipedia.org/w/index.php?search=Z%C3%BCrich")
        );
        assert_eq!(
            r("gh {}").as_deref(),
            Some("https://github.com/search?q=%7B%7D&type=code")
        );
        assert_eq!(
            r("g javascript:alert(1)").as_deref(),
            Some("https://www.google.com/search?q=javascript%3Aalert%281%29")
        );
        assert_eq!(r("file:///etc/passwd"), None);
    }
}
