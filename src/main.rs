use std::path::PathBuf;

use muda::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu};
use serde::Deserialize;
use tao::dpi::{LogicalPosition, LogicalSize};
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoop, EventLoopBuilder, EventLoopProxy};
use tao::window::{Window, WindowBuilder};
use wry::{
    NewWindowResponse, PageLoadEvent, PermissionResponse, Rect, WebView, WebViewBuilder,
    WebViewBuilderExtDarwin, WebViewExtMacOS,
};

const APP_NAME: &str = "quill";
const START_URL: &str = "about:blank";
const SEARCH_URL: &str = "https://www.google.com/search?q=";
// Fixed so every launch and every tab opens the same persistent WebKit store.
const DATA_STORE_ID: [u8; 16] = [
    0x7a, 0x51, 0x2c, 0x0e, 0x93, 0x4b, 0x4f, 0x1d, 0xa6, 0x38, 0x5e, 0xc2, 0x81, 0x0b, 0xd4, 0x6f,
];
const STRIP_HEIGHT: f64 = 24.0;
const CMDLINE_HEIGHT: f64 = 30.0;
const MAX_CLOSED: usize = 10;
const MAX_IPC_LEN: usize = 16 * 1024;
const MAX_URL_LEN: usize = 8 * 1024;

const INJECT_JS: &str = include_str!("../assets/inject.js");
const CMDLINE_HTML: &str = include_str!("../assets/cmdline.html");
const TABSTRIP_HTML: &str = include_str!("../assets/tabstrip.html");

#[derive(Debug)]
enum UserEvent {
    Menu(MenuId),
    Page { tab: u64, msg: String },
    CmdLine(String),
    Strip(String),
    Title { tab: u64, title: String },
    Url { tab: u64, url: String },
    NewWindow { tab: u64, url: String },
}

// Page messages come from untrusted page JS: anything that doesn't parse into
// one of these variants is dropped.
#[derive(Debug, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum PageCmd {
    OpenCmdline { new_tab: bool, prefill: bool },
    NextTab,
    PrevTab,
    CloseTab,
    ReopenTab,
    Back,
    Forward,
    Reload,
    YankUrl,
    Mode { mode: Mode },
    OpenBackground { url: String },
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Mode {
    Normal,
    Insert,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum CmdLineMsg {
    Submit { text: String },
    Cancel,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum StripMsg {
    Ready,
    Focus { index: usize },
}

fn data_dir() -> PathBuf {
    let base = directories::BaseDirs::new().expect("no home directory");
    let dir = base.data_dir().join(APP_NAME);
    std::fs::create_dir_all(&dir).expect("cannot create data dir");
    dir
}

fn is_allowed_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://") || lower == "about:blank"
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
    valid_labels && (is_ipv4 || (tld.len() >= 2 && tld.chars().all(|c| c.is_ascii_alphabetic())))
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

/// The command-line rule: a URL or host-looking input is opened (https:// added
/// when there's no scheme), anything else is searched. None if the result isn't
/// an allowed URL.
fn resolve_input(text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let url = if has_scheme(text) || text.eq_ignore_ascii_case("about:blank") {
        text.to_string()
    } else if !text.contains(char::is_whitespace) && looks_like_host(text) {
        format!("https://{text}")
    } else {
        format!("{SEARCH_URL}{}", percent_encode(text))
    };
    if is_allowed_url(&url) {
        Some(url)
    } else {
        eprintln!("{APP_NAME}: refused URL {url}");
        None
    }
}

fn start_url() -> String {
    std::env::args()
        .nth(1)
        .and_then(|arg| resolve_input(&arg))
        .unwrap_or_else(|| START_URL.to_string())
}

fn build_menu() -> Menu {
    let app = Submenu::with_items(
        APP_NAME,
        true,
        &[
            &PredefinedMenuItem::about(None, None),
            &PredefinedMenuItem::separator(),
            &PredefinedMenuItem::hide(None),
            &PredefinedMenuItem::hide_others(None),
            &PredefinedMenuItem::show_all(None),
            &PredefinedMenuItem::separator(),
            &PredefinedMenuItem::quit(None),
        ],
    )
    .unwrap();
    let item = |id: &str, text: &str, accel: &str| {
        MenuItem::with_id(id, text, true, Some(accel.parse().unwrap()))
    };
    let file = Submenu::with_items(
        "File",
        true,
        &[
            &item("new_tab", "New Tab", "CmdOrCtrl+T"),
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
    let view = Submenu::with_items("View", true, &[&PredefinedMenuItem::fullscreen(None)]).unwrap();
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

fn tab_bounds(window: &Window) -> Rect {
    let (w, h) = window_size(window);
    rect(0.0, STRIP_HEIGHT, w, (h - STRIP_HEIGHT).max(0.0))
}

fn strip_bounds(window: &Window) -> Rect {
    let (w, _) = window_size(window);
    rect(0.0, 0.0, w, STRIP_HEIGHT)
}

fn cmdline_bounds(window: &Window) -> Rect {
    let (w, h) = window_size(window);
    rect(0.0, (h - CMDLINE_HEIGHT).max(0.0), w, CMDLINE_HEIGHT)
}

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

fn allow_navigation(url: &str) -> bool {
    let ok = is_allowed_url(url);
    if !ok {
        eprintln!("{APP_NAME}: refused navigation to {url}");
    }
    ok
}

/// Our own UI pages: local HTML only, never navigates anywhere.
fn build_ui_webview(
    window: &Window,
    html: &str,
    bounds: Rect,
    visible: bool,
    on_msg: impl Fn(String) + 'static,
) -> wry::Result<WebView> {
    WebViewBuilder::new()
        .with_html(html)
        .with_bounds(bounds)
        .with_visible(visible)
        .with_devtools(cfg!(debug_assertions))
        .with_navigation_handler(|url| url == "about:blank")
        .with_ipc_handler(move |req| on_msg(req.into_body()))
        .build_as_child(window)
}

struct Tab {
    id: u64,
    webview: WebView,
    title: String,
    url: String,
    /// Loaded once the initial about:blank has committed, so the tab already has
    /// a document with inject.js while a slow or failing first load is pending.
    pending_url: Option<String>,
    insert_mode: bool,
}

struct Browser {
    window: Window,
    proxy: EventLoopProxy<UserEvent>,
    tabs: Vec<Tab>,
    active: usize,
    next_id: u64,
    closed: Vec<String>,
    strip: WebView,
    cmdline: WebView,
    /// Some(new_tab) while the command line is open.
    cmdline_target: Option<bool>,
}

impl Browser {
    fn new(window: Window, proxy: EventLoopProxy<UserEvent>) -> Self {
        let p = proxy.clone();
        let strip = build_ui_webview(
            &window,
            TABSTRIP_HTML,
            strip_bounds(&window),
            true,
            move |m| {
                let _ = p.send_event(UserEvent::Strip(m));
            },
        )
        .expect("cannot create tab strip");
        let p = proxy.clone();
        let cmdline = build_ui_webview(
            &window,
            CMDLINE_HTML,
            cmdline_bounds(&window),
            false,
            move |m| {
                let _ = p.send_event(UserEvent::CmdLine(m));
            },
        )
        .expect("cannot create command line");
        Browser {
            window,
            proxy,
            tabs: Vec::new(),
            active: 0,
            next_id: 1,
            closed: Vec::new(),
            strip,
            cmdline,
            cmdline_target: None,
        }
    }

    fn build_tab(&mut self, url: &str) -> Tab {
        let id = self.next_id;
        self.next_id += 1;
        let (p1, p2, p3, p4) = (
            self.proxy.clone(),
            self.proxy.clone(),
            self.proxy.clone(),
            self.proxy.clone(),
        );
        let webview = WebViewBuilder::new()
            .with_url(START_URL)
            .with_bounds(tab_bounds(&self.window))
            .with_visible(false)
            .with_data_store_identifier(DATA_STORE_ID)
            .with_devtools(cfg!(debug_assertions))
            .with_initialization_script_for_main_only(INJECT_JS, true)
            .with_permission_handler(|kind| {
                eprintln!("{APP_NAME}: denied permission request: {kind:?}");
                PermissionResponse::Deny
            })
            .with_navigation_handler(|url| allow_navigation(&url))
            .with_ipc_handler(move |req| {
                let _ = p1.send_event(UserEvent::Page {
                    tab: id,
                    msg: req.into_body(),
                });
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
                if let PageLoadEvent::Finished = event {
                    let _ = p3.send_event(UserEvent::Url { tab: id, url });
                }
            })
            .build_as_child(&self.window)
            .expect("cannot create webview");
        Tab {
            id,
            webview,
            title: String::new(),
            url: url.to_string(),
            pending_url: (url != START_URL).then(|| url.to_string()),
            insert_mode: false,
        }
    }

    fn open_tab(&mut self, url: &str) {
        let tab = self.build_tab(url);
        let index = if self.tabs.is_empty() {
            0
        } else {
            self.active + 1
        };
        self.tabs.insert(index, tab);
        self.activate(index);
    }

    fn open_background_tab(&mut self, url: &str) {
        let tab = self.build_tab(url);
        self.tabs.insert(self.active + 1, tab);
        self.refresh_chrome();
    }

    fn activate(&mut self, index: usize) {
        for (i, tab) in self.tabs.iter().enumerate() {
            if i != index {
                let _ = tab.webview.set_visible(false);
            }
        }
        self.active = index;
        let tab = &self.tabs[index];
        let _ = tab.webview.set_visible(true);
        if self.cmdline_target.is_none() {
            let _ = tab.webview.focus();
        }
        self.refresh_chrome();
    }

    /// Returns false when the last tab was closed.
    fn close_tab(&mut self, index: usize) -> bool {
        let tab = self.tabs.remove(index);
        let url = tab.webview.url().unwrap_or(tab.url);
        self.closed.push(url);
        if self.closed.len() > MAX_CLOSED {
            self.closed.remove(0);
        }
        if self.tabs.is_empty() {
            return false;
        }
        if index < self.active || self.active >= self.tabs.len() {
            self.active -= 1;
        }
        self.activate(self.active);
        true
    }

    fn cycle(&mut self, forward: bool) {
        let n = self.tabs.len();
        let next = if forward {
            (self.active + 1) % n
        } else {
            (self.active + n - 1) % n
        };
        self.activate(next);
    }

    fn active_url(&self) -> String {
        let tab = &self.tabs[self.active];
        tab.webview.url().unwrap_or_else(|_| tab.url.clone())
    }

    fn open_cmdline(&mut self, new_tab: bool, prefill: bool) {
        let text = if prefill {
            self.active_url()
        } else {
            String::new()
        };
        self.cmdline_target = Some(new_tab);
        // Re-adding the view moves it above tabs created after it.
        let ns_window = self.cmdline.ns_window();
        let _ = self.cmdline.reparent(&*ns_window as *const _ as *mut _);
        let _ = self.cmdline.set_bounds(cmdline_bounds(&self.window));
        let _ = self.cmdline.set_visible(true);
        let _ = self.cmdline.focus();
        let prompt = if new_tab { "tabOpen:" } else { "open:" };
        let js = format!(
            "openCmd({}, {})",
            serde_json::to_string(prompt).unwrap(),
            serde_json::to_string(&text).unwrap()
        );
        let _ = self.cmdline.evaluate_script(&js);
    }

    fn close_cmdline(&mut self) {
        self.cmdline_target = None;
        let _ = self.cmdline.set_visible(false);
        let _ = self.tabs[self.active].webview.focus();
    }

    fn refresh_chrome(&self) {
        let label = |t: &Tab| {
            if t.title.is_empty() {
                t.url.clone()
            } else {
                t.title.clone()
            }
        };
        let active = &self.tabs[self.active];
        self.window.set_title(&format!(
            "[{}/{}] {}{}",
            self.active + 1,
            self.tabs.len(),
            label(active),
            if active.insert_mode { " [insert]" } else { "" }
        ));
        let list: Vec<serde_json::Value> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(i, t)| serde_json::json!({ "title": label(t), "active": i == self.active }))
            .collect();
        let js = format!("render({})", serde_json::Value::Array(list));
        let _ = self.strip.evaluate_script(&js);
    }

    fn relayout(&self) {
        let bounds = tab_bounds(&self.window);
        for tab in &self.tabs {
            let _ = tab.webview.set_bounds(bounds);
        }
        let _ = self.strip.set_bounds(strip_bounds(&self.window));
        let _ = self.cmdline.set_bounds(cmdline_bounds(&self.window));
    }

    fn index_of(&self, id: u64) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    /// Returns false when the browser should quit.
    fn handle(&mut self, event: UserEvent) -> bool {
        match event {
            UserEvent::Menu(id) => match id.0.as_str() {
                "new_tab" => self.open_cmdline(true, false),
                "open_location" => self.open_cmdline(false, true),
                "close_tab" => return self.close_tab(self.active),
                _ => {}
            },
            UserEvent::Page { tab, msg } => {
                let Some(index) = self.index_of(tab) else {
                    return true;
                };
                if msg.len() > MAX_IPC_LEN {
                    return true;
                }
                let cmd = serde_json::from_str::<PageCmd>(&msg);
                if let Ok(PageCmd::Mode { mode }) = cmd {
                    self.tabs[index].insert_mode = mode == Mode::Insert;
                    self.refresh_chrome();
                    return true;
                }
                // Background tabs don't get to drive the browser.
                if index != self.active {
                    return true;
                }
                let webview = &self.tabs[index].webview;
                match cmd {
                    Ok(PageCmd::Mode { .. }) => {}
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
                    Ok(PageCmd::OpenBackground { url }) => {
                        if url.len() <= MAX_URL_LEN && allow_navigation(&url) {
                            self.open_background_tab(&url);
                        }
                    }
                    Ok(PageCmd::OpenCmdline { new_tab, prefill }) => {
                        self.open_cmdline(new_tab, prefill)
                    }
                    Ok(PageCmd::NextTab) => self.cycle(true),
                    Ok(PageCmd::PrevTab) => self.cycle(false),
                    Ok(PageCmd::CloseTab) => return self.close_tab(self.active),
                    Ok(PageCmd::ReopenTab) => {
                        if let Some(url) = self.closed.pop() {
                            self.open_tab(&url);
                        }
                    }
                    Err(e) => eprintln!("{APP_NAME}: ignored page message: {e}"),
                }
            }
            UserEvent::CmdLine(msg) => match serde_json::from_str::<CmdLineMsg>(&msg) {
                Ok(CmdLineMsg::Submit { text }) => {
                    let new_tab = self.cmdline_target == Some(true);
                    self.close_cmdline();
                    if let Some(url) = resolve_input(&text) {
                        if new_tab {
                            self.open_tab(&url);
                        } else {
                            let _ = self.tabs[self.active].webview.load_url(&url);
                        }
                    }
                }
                Ok(CmdLineMsg::Cancel) => self.close_cmdline(),
                Err(e) => eprintln!("{APP_NAME}: ignored command line message: {e}"),
            },
            UserEvent::Strip(msg) => match serde_json::from_str::<StripMsg>(&msg) {
                Ok(StripMsg::Ready) => self.refresh_chrome(),
                Ok(StripMsg::Focus { index }) if index < self.tabs.len() => self.activate(index),
                _ => {}
            },
            UserEvent::Title { tab, title } => {
                if let Some(i) = self.index_of(tab) {
                    self.tabs[i].title = title;
                    self.refresh_chrome();
                }
            }
            UserEvent::NewWindow { tab, url } => {
                if self.index_of(tab) == Some(self.active)
                    && url.len() <= MAX_URL_LEN
                    && allow_navigation(&url)
                {
                    self.open_tab(&url);
                }
            }
            UserEvent::Url { tab, url } => {
                if let Some(i) = self.index_of(tab) {
                    let tab = &mut self.tabs[i];
                    match tab.pending_url.take() {
                        Some(pending) => {
                            let _ = tab.webview.load_url(&pending);
                        }
                        None => tab.url = url,
                    }
                    self.refresh_chrome();
                }
            }
        }
        true
    }
}

fn main() {
    let _data_dir = data_dir();

    let event_loop: EventLoop<UserEvent> = EventLoopBuilder::with_user_event().build();
    let proxy = event_loop.create_proxy();
    let menu_proxy = proxy.clone();
    MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |event: MenuEvent| {
        let _ = menu_proxy.send_event(UserEvent::Menu(event.id));
    })));
    let menu = build_menu();

    let window = WindowBuilder::new()
        .with_title(APP_NAME)
        .with_inner_size(LogicalSize::new(1200.0, 800.0))
        .build(&event_loop)
        .expect("cannot create window");
    let mut browser = Browser::new(window, proxy);
    browser.open_tab(&start_url());
    let mut browser = Some(browser);

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        let Some(b) = browser.as_mut() else {
            return;
        };
        let keep_running = match event {
            Event::NewEvents(StartCause::Init) => {
                menu.init_for_nsapp();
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
            Event::UserEvent(event) => b.handle(event),
            _ => true,
        };
        if !keep_running {
            browser = None;
            *control_flow = ControlFlow::Exit;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::resolve_input;

    #[test]
    fn input_rule() {
        let r = |s: &str| resolve_input(s);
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
        assert_eq!(r("about:blank").as_deref(), Some("about:blank"));
        assert_eq!(
            r("rust borrow checker").as_deref(),
            Some("https://www.google.com/search?q=rust%20borrow%20checker")
        );
        assert_eq!(
            r("foo").as_deref(),
            Some("https://www.google.com/search?q=foo")
        );
        assert_eq!(
            r("javascript:alert(1)").as_deref(),
            Some("https://www.google.com/search?q=javascript%3Aalert%281%29")
        );
        assert_eq!(r("file:///etc/passwd"), None);
        assert_eq!(r("  "), None);
    }
}
