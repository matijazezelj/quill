//! WebKitGTK pieces wry doesn't expose: the Linux counterpart of macos.rs.
//! All `unsafe` in the Linux build lives here.
//!
//! Tabs run inject.js in a named script world with a message handler that
//! exists only in that world, so scripts on the page can neither call it nor
//! see or tamper with inject.js.
//!
//! The navigation guard takes every policy decision of a tab itself (wry's own
//! handler isn't installed on Linux: it would answer first), applies quill's
//! URL policy, and keeps the headers and server redirect chain of the response
//! each tab last showed. Downloads belong to the web context all tabs share,
//! so quill watches them there and they outlive the tab that started them.
//!
//! `page_trust` reads the certificate chain WebKit checked for the page a tab
//! shows, turned into plain Rust values.
//!
//! Content blocking uses WebKit's compiled content filters, kept in a store on
//! disk so a list is only compiled again when it changes. The Rust bindings
//! leave the store out, so that part calls the C API.

use std::cell::{Cell, RefCell};
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use tao::platform::unix::WindowExtUnix;
use webkit2gtk::ffi as wk;
use webkit2gtk::glib::translate::{
    FromGlibPtrContainer, FromGlibPtrFull, ToGlibPtr, from_glib_none,
};
use webkit2gtk::{
    AuthenticationRequestExt, ColorChooserRequestExt, Download, DownloadExt, FileChooserRequest,
    FileChooserRequestExt, LoadEvent, NavigationPolicyDecision, NavigationPolicyDecisionExt,
    PolicyDecisionExt, PolicyDecisionType, ResponsePolicyDecision, ResponsePolicyDecisionExt,
    URIRequestExt, URIResponse, URIResponseExt, UserContentInjectedFrames, UserContentManager,
    UserContentManagerExt, UserScript, UserScriptInjectionTime, WebContext, WebContextExt, WebView,
    WebViewExt,
};

pub use crate::web::{
    Certificate, HeadersSlot, PageHeaders, PageTrust, RedirectsSlot, Target, Verdict,
};
use crate::webauthn::Replies;

const WORLD_NAME: &str = "quill";
/// inject.js posts to `window.webkit.messageHandlers.quill`.
const HANDLER_NAME: &str = "quill";
/// webauthn-bridge.js posts requests to `window.webkit.messageHandlers.quillKey`.
const KEY_HANDLER_NAME: &str = "quillKey";

/// Whether `url` parses as a URL at all, so quill never hands WebKit one that doesn't.
pub fn parses_as_url(url: &str) -> bool {
    url::Url::parse(url).is_ok()
}

/// Where quill's web views live: wry positions the children of a `GtkFixed`.
pub type Container = gtk::Fixed;

/// Adds the container that holds every web view to `window`.
pub fn container(window: &tao::window::Window) -> Container {
    let fixed = gtk::Fixed::new();
    // A GtkFixed asks for at least the room its children take, which would
    // keep the window from ever getting smaller than its web views. A scrolled
    // window with external policies doesn't pass that request on, and never
    // scrolls: quill sizes the views to the window.
    let scroller = gtk::ScrolledWindow::new(gtk::Adjustment::NONE, gtk::Adjustment::NONE);
    scroller.set_policy(gtk::PolicyType::External, gtk::PolicyType::External);
    scroller.set_kinetic_scrolling(false);
    scroller.set_overlay_scrolling(false);
    scroller.add(&fixed);
    if let Some(viewport) = scroller
        .child()
        .and_then(|c| c.downcast::<gtk::Viewport>().ok())
    {
        viewport.set_shadow_type(gtk::ShadowType::None);
    }
    window
        .default_vbox()
        .expect("tao gave the window no default box")
        .pack_start(&scroller, true, true, 0);
    scroller.show_all();
    fixed
}

/// The persistent web context every tab shares: cookies, storage and cache
/// in quill's data folder, which also makes all tabs one browsing session.
pub fn web_context(data_dir: &Path) -> wry::WebContext {
    wry::WebContext::new(Some(data_dir.join("webkit")))
}

/// macOS has these in its menu bar; here they're keys on the window, taken
/// before the focused web view sees them. `on_key` gets the menu item's id.
pub fn shortcuts(window: &tao::window::Window, on_key: impl Fn(&'static str) + 'static) {
    window.gtk_window().connect_key_press_event(move |_, key| {
        let modifiers = key.state() & gtk::accelerator_get_default_mod_mask();
        if modifiers != gdk::ModifierType::CONTROL_MASK {
            return glib::Propagation::Proceed;
        }
        let id = match key.keyval().to_unicode().map(|c| c.to_ascii_lowercase()) {
            Some(',') => "edit_config",
            Some('t') => "new_tab",
            Some('l') => "open_location",
            Some('w') => "close_tab",
            Some('q') => "quit",
            Some('=') => "zoom_in",
            Some('-') => "zoom_out",
            Some('0') => "zoom_reset",
            _ => return glib::Propagation::Proceed,
        };
        on_key(id);
        glib::Propagation::Stop
    });
}

pub fn copy_to_clipboard(text: &str) {
    gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD).set_text(text);
}

/// (tab, source URL, suggested name) -> destination, or `None` to refuse.
type Decide = Box<dyn Fn(u64, String, String) -> Option<PathBuf>>;

struct DownloadState {
    decide: Decide,
    /// (destination, finished): called once for each accepted download.
    done: Box<dyn Fn(PathBuf, bool)>,
    /// The tab each live web view belongs to.
    tabs: RefCell<Vec<(glib::WeakRef<WebView>, u64)>>,
    /// The web contexts that report their downloads here: the shared one, and
    /// the private tabs' while they have one.
    watching: RefCell<Vec<glib::WeakRef<WebContext>>>,
}

impl DownloadState {
    fn tab_of(&self, web_view: &WebView) -> Option<u64> {
        let mut tabs = self.tabs.borrow_mut();
        tabs.retain(|(view, _)| view.upgrade().is_some());
        tabs.iter()
            .find(|(view, _)| view.upgrade().as_ref() == Some(web_view))
            .map(|(_, tab)| *tab)
    }

    fn adopt(self: &Rc<Self>, download: &Download) {
        // Wry registers a default destination handler even without a callback.
        // The first handler wins, so take over this download before choosing a path.
        use glib::gobject_ffi as g;
        // SAFETY: this live Download is on the GTK thread. Match only handlers
        // for its decide-destination signal, before installing our own.
        unsafe {
            let object = download.as_ptr().cast();
            let signal = g::g_signal_lookup(
                c"decide-destination".as_ptr(),
                wk::webkit_download_get_type(),
            );
            loop {
                let id = g::g_signal_handler_find(
                    object,
                    g::G_SIGNAL_MATCH_ID,
                    signal,
                    0,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                );
                if id == 0 {
                    break;
                }
                g::g_signal_handler_disconnect(object, id);
            }
        }
        let tab = download.web_view().and_then(|view| self.tab_of(&view));
        // Set once quill accepted a destination.
        let accepted: Rc<RefCell<Option<PathBuf>>> = Rc::default();
        let failed = Rc::new(Cell::new(false));
        let (state, path) = (self.clone(), accepted.clone());
        download.connect_decide_destination(move |download, suggested_filename| {
            let url = download
                .request()
                .and_then(|r| r.uri())
                .map_or_else(String::new, |u| u.to_string());
            let decided = tab.and_then(|tab| (state.decide)(tab, url, suggested_filename.into()));
            match decided {
                Some(destination) => {
                    download.set_destination(&destination.to_string_lossy());
                    *path.borrow_mut() = Some(destination);
                }
                None => download.cancel(),
            }
            true
        });
        let (path, has_failed) = (accepted.clone(), failed.clone());
        download.connect_failed(move |_, error| {
            has_failed.set(true);
            if let Some(path) = path.borrow().as_ref() {
                eprintln!("quill: download to {} failed: {error}", path.display());
            }
        });
        // WebKit sends this after `failed` too, so it's where each download ends.
        let state = self.clone();
        download.connect_finished(move |_| {
            if let Some(path) = accepted.borrow_mut().take() {
                (state.done)(path, !failed.get());
            }
        });
    }
}

/// Quill's download handling, shared by every tab.
pub struct Downloads(Rc<DownloadState>);

/// `decide(tab, url, suggested name)` picks each download's destination or
/// refuses it; `done(destination, finished)` reports how an accepted one ended.
pub fn downloads(
    decide: impl Fn(u64, String, String) -> Option<PathBuf> + 'static,
    done: impl Fn(PathBuf, bool) + 'static,
) -> Downloads {
    Downloads(Rc::new(DownloadState {
        decide: Box::new(decide),
        done: Box::new(done),
        tabs: RefCell::new(Vec::new()),
        watching: RefCell::default(),
    }))
}

fn page_headers(url: String, response: &URIResponse) -> Option<PageHeaders> {
    let status = response.status_code();
    let headers = response.http_headers().filter(|_| status != 0)?;
    let mut list = Vec::new();
    headers.foreach(|name, value| list.push((name.to_string(), value.to_string())));
    Some(PageHeaders {
        url,
        status: status as isize,
        headers: list,
    })
}

// GTK disconnects the signal when it destroys the widget.
pub struct UrlWatch;

/// Calls `on_change` with the web view's URL whenever it changes. Unlike the
/// load events this also sees same-document changes: pushState, replaceState
/// and fragments, which single-page apps use to navigate.
pub fn watch_url(web_view: &WebView, on_change: impl Fn(String) + 'static) -> UrlWatch {
    web_view.connect_uri_notify(move |view| {
        // WebKit empties the URL when the page's process dies.
        if let Some(url) = view.uri().filter(|url| !url.is_empty()) {
            on_change(url.to_string());
        }
    });
    UrlWatch
}

/// assets/icon.js posts to `window.webkit.messageHandlers.quillIcon`.
const ICON_HANDLER_NAME: &str = "quillIcon";

/// Calls `on_change` with the icon of the web view's page as a data: URL, or an
/// empty string when it has none. A script in quill's world finds and loads the
/// icons. WebKit's own favicon database stays off: it decodes what sites send in
/// quill's process, at any size.
pub fn watch_icon(web_view: &WebView, on_change: impl Fn(String) + 'static) {
    let manager = web_view
        .user_content_manager()
        .expect("wry gave the web view no content manager");
    let page = web_view.downgrade();
    manager.connect_script_message_received(Some(ICON_HANDLER_NAME), move |_, message| {
        let shown = page.upgrade().and_then(|view| view.uri());
        if let Some(icon) = message
            .js_value()
            .and_then(|body| crate::icon::from_message(&body.to_string(), shown.as_deref()))
        {
            on_change(icon);
        }
    });
    manager.register_script_message_handler_in_world(ICON_HANDLER_NAME, WORLD_NAME);
    manager.add_script(&UserScript::for_world(
        include_str!("../assets/icon.js"),
        UserContentInjectedFrames::TopFrame,
        UserScriptInjectionTime::End,
        WORLD_NAME,
        &[],
        &[],
    ));
}

/// The guard's handlers belong to the web view and go away with it.
pub struct NavGuard(());

/// Decides every navigation of `web_view` by `policy`, keeps the headers and
/// redirect chain of each page it shows, and hands the downloads it starts to
/// `downloads` as tab `tab`'s.
///
/// WebKitGTK doesn't say which frame a navigation is for, so each one is
/// first held to the subframe rules, and the main frame's own are applied
/// when its load starts or is redirected, and again to the response.
pub fn guard_navigation(
    web_view: &WebView,
    policy: impl Fn(&str, Target) -> Verdict + 'static,
    headers: HeadersSlot,
    redirects: RedirectsSlot,
    downloads: &Downloads,
    tab: u64,
) -> NavGuard {
    let state = &downloads.0;
    state.tabs.borrow_mut().push((web_view.downgrade(), tab));
    if let Some(context) = web_view.context() {
        let mut watching = state.watching.borrow_mut();
        watching.retain(|c| c.upgrade().is_some());
        if !watching
            .iter()
            .any(|c| c.upgrade().as_ref() == Some(&context))
        {
            watching.push(context.downgrade());
            let state = state.clone();
            context.connect_download_started(move |_, download| state.adopt(download));
        }
    }

    track_page(web_view);

    let policy = Rc::new(policy);
    // The URLs of the main-frame navigation still in progress.
    let pending: Rc<RefCell<Vec<String>>> = Rc::default();

    // These events are the main frame's only. Page JS only sees same-origin
    // redirects, so the chain is recorded here.
    let (main_frame_policy, chain) = (policy.clone(), pending.clone());
    web_view.connect_load_changed(move |view, event| {
        if !matches!(event, LoadEvent::Started | LoadEvent::Redirected) {
            return;
        }
        let Some(url) = view.uri() else {
            return;
        };
        if main_frame_policy(&url, Target::MainFrame) == Verdict::Refuse {
            view.stop_loading();
            return;
        }
        let mut chain = chain.borrow_mut();
        if event == LoadEvent::Started {
            chain.clear();
        }
        chain.push(url.to_string());
    });

    web_view.connect_decide_policy(move |_, decision, kind| {
        match kind {
            PolicyDecisionType::NavigationAction | PolicyDecisionType::NewWindowAction => {
                let url = decision
                    .downcast_ref::<NavigationPolicyDecision>()
                    .and_then(|d| d.navigation_action())
                    .and_then(|action| action.request())
                    .and_then(|request| request.uri());
                let target = if kind == PolicyDecisionType::NewWindowAction {
                    Target::NewWindow
                } else {
                    Target::Subframe
                };
                match url.map_or(Verdict::Refuse, |url| policy(&url, target)) {
                    Verdict::Refuse => decision.ignore(),
                    // wry's new-window handler then turns a new window into a tab.
                    _ => decision.use_(),
                }
            }
            PolicyDecisionType::Response => {
                let Some(response_decision) = decision.downcast_ref::<ResponsePolicyDecision>()
                else {
                    return false;
                };
                let Some(response) = response_decision.response() else {
                    decision.ignore();
                    return true;
                };
                let url = response.uri().map_or_else(String::new, |u| u.to_string());
                let attachment = response
                    .http_headers()
                    .and_then(|h| h.content_disposition())
                    .is_some_and(|(disposition, _)| disposition.eq_ignore_ascii_case("attachment"));
                if attachment || !response_decision.is_mime_type_supported() {
                    // quill's download handling then checks where it goes.
                    match policy(&url, Target::Download) {
                        Verdict::Refuse => decision.ignore(),
                        _ => decision.download(),
                    }
                    return true;
                }
                if response_decision.is_main_frame_main_resource() {
                    match policy(&url, Target::MainFrame) {
                        Verdict::Allow => {}
                        Verdict::Refuse => {
                            decision.ignore();
                            return true;
                        }
                        Verdict::DownloadOnly => {
                            eprintln!("quill: refused showing {url} in the main frame");
                            decision.ignore();
                            return true;
                        }
                    }
                    let mut chain = pending.take();
                    if chain.last() != Some(&url) {
                        chain.push(url.clone());
                    }
                    *redirects.borrow_mut() = chain;
                    *headers.borrow_mut() = page_headers(url, &response);
                }
                decision.use_();
            }
            _ => return false,
        }
        true
    });
    NavGuard(())
}

/// Web view data: whether the committed page loaded anything over plain http.
const INSECURE_CONTENT: &str = "quill-insecure-content";

/// A page whose process died within this long of its previous death isn't
/// loaded a third time: it would likely die again.
const CRASH_LOOP: std::time::Duration = std::time::Duration::from_secs(60);

/// Keeps track of what a tab's page is and whether it loaded insecure content,
/// and brings the tab back when the process showing the page dies: the view
/// then keeps its last picture but has no page, so no inject.js and no keys.
/// This loads the page again, or a blank one when it just did that.
fn track_page(web_view: &WebView) {
    let shown: Rc<RefCell<String>> = Rc::default();
    let last_shown = shown.clone();
    web_view.connect_load_changed(move |view, event| {
        if event == LoadEvent::Committed {
            // SAFETY: as below; a new page starts with nothing insecure seen.
            unsafe { view.set_data(INSECURE_CONTENT, false) };
            if let Some(url) = view.uri() {
                *last_shown.borrow_mut() = url.to_string();
            }
        }
    });
    // WebKitGTK before 2.46 could still load http content into an https page
    // and said so here; later ones block or upgrade it and stay silent.
    web_view.connect_insecure_content_detected(|view, _| {
        // SAFETY: this key only ever holds a bool, set and read on the main thread.
        unsafe { view.set_data(INSECURE_CONTENT, true) };
    });
    let last_crash: Cell<Option<std::time::Instant>> = Cell::new(None);
    web_view.connect_web_process_terminated(move |view, reason| {
        let url = shown.borrow().clone();
        let again = last_crash
            .replace(Some(std::time::Instant::now()))
            .is_some_and(|at| at.elapsed() < CRASH_LOOP);
        if again || url.is_empty() {
            eprintln!("quill: the process showing {url} ended again ({reason:?})");
            view.load_uri("about:blank");
        } else {
            eprintln!("quill: the process showing {url} ended ({reason:?}), loading it again");
            view.load_uri(&url);
        }
    });
}

pub fn set_muted(web_view: &WebView, muted: bool) {
    web_view.set_is_muted(muted);
}

/// Runs `js` in the main frame's quill world, where only inject.js can see it.
pub fn run_in_quill_world(web_view: &WebView, js: &str) {
    web_view.evaluate_javascript(js, Some(WORLD_NAME), None, gio::Cancellable::NONE, |_| {});
}

/// Longest chain read; a certificate's issuer links are followed up to here.
const MAX_CHAIN: usize = 16;

/// The chain of the page `web_view` has committed, or `None` when that page
/// didn't come over https.
pub fn page_trust(web_view: &WebView) -> Option<PageTrust> {
    let (leaf, errors) = web_view.tls_info()?;
    let mut chain = vec![leaf];
    while chain.len() < MAX_CHAIN
        && let Some(issuer) = chain.last().and_then(|c| c.issuer())
    {
        chain.push(issuer);
    }
    Some(PageTrust {
        trusted: Some(errors.is_empty()),
        only_secure_content: (!web_view.is_loading()).then(|| {
            // SAFETY: the key only ever holds the bool `track_page` sets.
            let insecure = unsafe { web_view.data::<bool>(INSECURE_CONTENT) };
            !insecure.is_some_and(|seen| unsafe { *seen.as_ref() })
        }),
        dns_names: chain[0]
            .dns_names()
            .iter()
            .map(|name| String::from_utf8_lossy(name).into_owned())
            .collect(),
        chain: chain.iter().map(certificate).collect(),
    })
}

fn certificate(cert: &gio::TlsCertificate) -> Certificate {
    let subject = cert.subject_name();
    let unix = |date: Option<glib::DateTime>| date.map(|d| d.to_unix() as f64);
    Certificate {
        subject: subject
            .as_deref()
            .map_or_else(String::new, |dn| common_name(dn).unwrap_or(dn).to_string()),
        not_before: unix(cert.not_valid_before()),
        not_after: unix(cert.not_valid_after()),
        self_issued: subject.is_some() && subject == cert.issuer_name(),
    }
}

/// The CN of a distinguished name as GLib prints it (RFC 4514), when it has
/// one that needs no unescaping.
fn common_name(dn: &str) -> Option<&str> {
    let mut start = 0;
    let mut escaped = false;
    let mut parts = Vec::new();
    for (i, c) in dn.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            ',' | '+' => {
                parts.push(&dn[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&dn[start..]);
    parts
        .iter()
        .filter_map(|part| part.trim_start().strip_prefix("CN="))
        .find(|name| !name.is_empty() && !name.contains(['\\', '"']))
}

glib::wrapper! {
    /// One compiled block list.
    pub struct RuleList(Shared<wk::WebKitUserContentFilter>);

    match fn {
        ref => |ptr| wk::webkit_user_content_filter_ref(ptr),
        unref => |ptr| wk::webkit_user_content_filter_unref(ptr),
        type_ => || wk::webkit_user_content_filter_get_type(),
    }
}

glib::wrapper! {
    struct FilterStore(Object<wk::WebKitUserContentFilterStore, wk::WebKitUserContentFilterStoreClass>);

    match fn {
        type_ => || wk::webkit_user_content_filter_store_get_type(),
    }
}

pub type ContentController = UserContentManager;

/// Compiled lists are a cache: WebKit builds them again from the JSON.
fn rule_list_store() -> Option<FilterStore> {
    let dir = glib::user_cache_dir().join("quill").join("content-filters");
    std::fs::create_dir_all(&dir).ok()?;
    let path = CString::new(dir.as_os_str().as_bytes()).ok()?;
    // SAFETY: a NUL-terminated path; the call returns a new store we own, or null.
    unsafe { Option::from_glib_full(wk::webkit_user_content_filter_store_new(path.as_ptr())) }
}

/// Boxes `done` as the callback of one GIO async call, which runs it exactly
/// once, on the main loop.
fn once_ready<F: FnOnce(*mut gio::ffi::GAsyncResult) + 'static>(
    done: F,
) -> (gio::ffi::GAsyncReadyCallback, glib::ffi::gpointer) {
    unsafe extern "C" fn trampoline<F: FnOnce(*mut gio::ffi::GAsyncResult) + 'static>(
        _source: *mut glib::gobject_ffi::GObject,
        result: *mut gio::ffi::GAsyncResult,
        data: glib::ffi::gpointer,
    ) {
        // SAFETY: `data` is the box `once_ready` leaked for this one call.
        let done = unsafe { Box::from_raw(data as *mut F) };
        done(result)
    }
    (
        Some(trampoline::<F>),
        Box::into_raw(Box::new(done)) as glib::ffi::gpointer,
    )
}

/// Hands each list in `wanted` (by identifier) to `ready` once WebKit has it:
/// straight from its store when already compiled, otherwise compiled from
/// `source(identifier)`.
pub fn load_rule_lists(
    wanted: Vec<String>,
    source: impl Fn(&str) -> Option<String> + 'static,
    ready: impl Fn(Result<RuleList, String>) + 'static,
) {
    let Some(store) = rule_list_store() else {
        for _ in &wanted {
            ready(Err("no content filter store".into()));
        }
        return;
    };
    let source = Rc::new(source);
    let ready = Rc::new(ready);
    for id in wanted {
        let Ok(c_id) = CString::new(id.as_str()) else {
            ready(Err(format!("{id}: bad identifier")));
            continue;
        };
        let (load_store, source, ready, load_id) =
            (store.clone(), source.clone(), ready.clone(), c_id.clone());
        let (callback, data) = once_ready(move |result| {
            // SAFETY: the store and result of this very call; returns a list
            // we own, or null when the store has none under this identifier.
            let list: Option<RuleList> = unsafe {
                Option::from_glib_full(wk::webkit_user_content_filter_store_load_finish(
                    load_store.to_glib_none().0,
                    result,
                    ptr::null_mut(),
                ))
            };
            if let Some(list) = list {
                ready(Ok(list));
                return;
            }
            let Some(json) = source(&id) else {
                ready(Err(format!("{id}: cannot read list")));
                return;
            };
            let json = glib::Bytes::from_owned(json.into_bytes());
            let save_store = load_store.clone();
            let (callback, data) = once_ready(move |result| {
                let mut error = ptr::null_mut();
                // SAFETY: as above; on failure WebKit sets `error`, which we then own.
                let list: Option<RuleList> = unsafe {
                    Option::from_glib_full(wk::webkit_user_content_filter_store_save_finish(
                        save_store.to_glib_none().0,
                        result,
                        &mut error,
                    ))
                };
                match list {
                    Some(list) => ready(Ok(list)),
                    None => {
                        // SAFETY: null, or the error the call above handed us.
                        let why: Option<glib::Error> = unsafe { Option::from_glib_full(error) };
                        let why = why.map(|e| e.to_string()).unwrap_or_default();
                        ready(Err(format!("{id}: {why}")));
                    }
                }
            });
            // SAFETY: live store, identifier and source; WebKit keeps what it
            // needs of them and calls back once.
            unsafe {
                wk::webkit_user_content_filter_store_save(
                    load_store.to_glib_none().0,
                    c_id.as_ptr(),
                    json.to_glib_none().0,
                    ptr::null_mut(),
                    callback,
                    data,
                )
            };
        });
        // SAFETY: live store and identifier; WebKit calls back once.
        unsafe {
            wk::webkit_user_content_filter_store_load(
                store.to_glib_none().0,
                load_id.as_ptr(),
                ptr::null_mut(),
                callback,
                data,
            )
        };
    }
}

/// Removes compiled lists whose identifier starts with `prefix` and isn't in `keep`.
pub fn prune_rule_lists(prefix: &'static str, keep: Vec<String>) {
    let Some(store) = rule_list_store() else {
        return;
    };
    let prune_store = store.clone();
    let (callback, data) = once_ready(move |result| {
        // SAFETY: the store and result of this very call; returns a string
        // array we own.
        let ids: Vec<glib::GString> = unsafe {
            FromGlibPtrContainer::from_glib_full(
                wk::webkit_user_content_filter_store_fetch_identifiers_finish(
                    prune_store.to_glib_none().0,
                    result,
                ),
            )
        };
        for id in ids {
            if id.starts_with(prefix) && !keep.iter().any(|k| k.as_str() == id.as_str()) {
                let remove_store = prune_store.clone();
                let (callback, data) = once_ready(move |result| {
                    // SAFETY: the store and result of this very call. A list
                    // that couldn't be removed is tried again next time.
                    unsafe {
                        wk::webkit_user_content_filter_store_remove_finish(
                            remove_store.to_glib_none().0,
                            result,
                            ptr::null_mut(),
                        )
                    };
                });
                // SAFETY: live store and identifier; WebKit calls back once.
                unsafe {
                    wk::webkit_user_content_filter_store_remove(
                        prune_store.to_glib_none().0,
                        id.as_ptr(),
                        ptr::null_mut(),
                        callback,
                        data,
                    )
                };
            }
        }
    });
    // SAFETY: live store; WebKit calls back once.
    unsafe {
        wk::webkit_user_content_filter_store_fetch_identifiers(
            store.to_glib_none().0,
            ptr::null_mut(),
            callback,
            data,
        )
    };
}

/// Makes `lists` the only rule lists of a tab's content manager.
pub fn set_rule_lists(controller: &ContentController, lists: &[RuleList]) {
    controller.remove_all_filters();
    for list in lists {
        // SAFETY: a live manager and filter; the manager takes its own reference.
        unsafe {
            wk::webkit_user_content_manager_add_filter(
                controller.to_glib_none().0,
                list.to_glib_none().0,
            )
        };
    }
}

/// Sets up the content manager wry gave a tab's web view: `script` injected
/// at document start into the main frame of the isolated world, and
/// `on_message` receiving what that script posts. Returns the manager, which
/// also carries the tab's rule lists. Call before the tab loads anything.
pub fn tab_content(
    web_view: &WebView,
    script: &str,
    on_message: impl Fn(String) + 'static,
) -> ContentController {
    let manager = web_view
        .user_content_manager()
        .expect("wry gave the web view no content manager");
    // The handler exists only in quill's world, and only the main frame runs
    // a script there, so every message is inject.js's own.
    manager.connect_script_message_received(Some(HANDLER_NAME), move |_, message| {
        if let Some(body) = message.js_value() {
            on_message(body.to_string());
        }
    });
    manager.register_script_message_handler_in_world(HANDLER_NAME, WORLD_NAME);
    manager.add_script(&UserScript::for_world(
        script,
        UserContentInjectedFrames::TopFrame,
        UserScriptInjectionTime::Start,
        WORLD_NAME,
        &[],
        &[],
    ));
    manager
}

/// The file choosers a page has open: WebKit lets go of a request once its chooser
/// is closed. The desktop may show them, so there's not always a window to find.
#[derive(Clone, Default)]
pub struct Dialogs(Rc<RefCell<Vec<glib::WeakRef<FileChooserRequest>>>>);

impl Dialogs {
    /// Whether a chooser is open. For the other kinds, like the one for colours,
    /// WebKit opens a dialog here. quill has none of its own.
    pub fn choosing(&self) -> bool {
        self.0.borrow().iter().any(|r| r.upgrade().is_some())
            || gtk::Window::list_toplevels()
                .iter()
                .any(|w| w.is::<gtk::Dialog>() && w.is_visible())
    }

    fn opened(&self, request: &FileChooserRequest) {
        let mut open = self.0.borrow_mut();
        open.retain(|r| r.upgrade().is_some());
        open.push(request.downgrade());
    }
}

/// Keeps a page's dialogs away while `prompting`: they take the keyboard, and with
/// it the rest of a PIN. The page is told they were dismissed.
pub fn hold_dialogs(web_view: &WebView, prompting: Rc<Cell<bool>>) -> Dialogs {
    let dialogs = Dialogs::default();
    let (held, open) = (prompting.clone(), dialogs.clone());
    web_view.connect_run_file_chooser(move |_, request| {
        if held.get() {
            request.cancel();
        } else {
            open.opened(request);
        }
        held.get()
    });
    let held = prompting.clone();
    web_view.connect_run_color_chooser(move |_, request| {
        if held.get() {
            request.cancel();
        }
        held.get()
    });
    let held = prompting.clone();
    web_view.connect_script_dialog(move |_, _| held.get());
    let held = prompting.clone();
    web_view.connect_print(move |_, _| held.get());
    web_view.connect_authenticate(move |_, request| {
        if prompting.get() {
            request.cancel();
        }
        prompting.get()
    });
    dialogs
}

/// Calls `on_message` with each request posted to `KEY_HANDLER_NAME`, and with
/// what answers it. The Rust bindings leave the signal out.
fn on_request(
    manager: &ContentController,
    on_message: impl Fn(String, crate::webauthn::Reply) + 'static,
) {
    use javascriptcore::{Context, Value, ValueExt as _};
    // The bindings keep the C type to themselves.
    type JSCValue = <Value as glib::object::ObjectType>::GlibType;

    /// A message's way back: one reference to WebKit's reply, answered once.
    struct Back {
        reply: *mut wk::WebKitScriptMessageReply,
        answered: bool,
    }
    impl Back {
        fn send(mut self, value: &Value) {
            self.answered = true;
            // SAFETY: a live reply, answered only here, as this takes `self`.
            unsafe {
                wk::webkit_script_message_reply_return_value(self.reply, value.to_glib_none().0)
            };
        }
    }
    impl Drop for Back {
        fn drop(&mut self) {
            // SAFETY: `reply` is a reference of this one's own.
            unsafe {
                if !self.answered {
                    let why = c"no answer".as_ptr();
                    wk::webkit_script_message_reply_return_error_message(self.reply, why);
                }
                wk::webkit_script_message_reply_unref(self.reply);
            }
        }
    }

    type Handler = Box<dyn Fn(String, crate::webauthn::Reply)>;
    unsafe extern "C" fn received(
        _: *mut wk::WebKitUserContentManager,
        message: *mut JSCValue,
        reply: *mut wk::WebKitScriptMessageReply,
        data: glib::ffi::gpointer,
    ) -> glib::ffi::gboolean {
        // SAFETY: WebKit passes a live message and reply, and `data` is the
        // handler boxed below, which lives as long as the signal is connected.
        let (message, back, on_message) = unsafe {
            let back = Back {
                reply: wk::webkit_script_message_reply_ref(reply),
                answered: false,
            };
            let message: Value = from_glib_none(message);
            (message, back, &*data.cast::<Handler>())
        };
        let context: Option<Context> = message.context();
        let answer = move |text: &str| {
            if let Some(context) = context {
                back.send(&Value::new_string(&context, Some(text)));
            }
        };
        on_message(message.to_string(), Box::new(answer));
        glib::ffi::GTRUE
    }
    unsafe extern "C" fn dropped(data: glib::ffi::gpointer, _: *mut glib::gobject_ffi::GClosure) {
        // SAFETY: boxed below, and GLib calls this once, when the signal goes.
        drop(unsafe { Box::from_raw(data.cast::<Handler>()) });
    }

    let signal = CString::new(format!(
        "script-message-with-reply-received::{KEY_HANDLER_NAME}"
    ))
    .expect("the name has no NUL");
    let handler: Box<Handler> = Box::new(Box::new(on_message));
    type Received = unsafe extern "C" fn(
        *mut wk::WebKitUserContentManager,
        *mut JSCValue,
        *mut wk::WebKitScriptMessageReply,
        glib::ffi::gpointer,
    ) -> glib::ffi::gboolean;
    // SAFETY: the signal exists since WebKitGTK 2.40 with `received`'s types.
    unsafe {
        let manager: *mut wk::WebKitUserContentManager = manager.to_glib_none().0;
        glib::gobject_ffi::g_signal_connect_data(
            manager.cast(),
            signal.as_ptr(),
            Some(std::mem::transmute::<Received, unsafe extern "C" fn()>(
                received,
            )),
            Box::into_raw(handler).cast(),
            Some(dropped),
            0,
        );
    }
}

/// Lets the pages of a tab use passkeys and security keys: `page` runs in the page itself,
/// `bridge` in quill's world, after inject.js's handler is set up there.
/// Main frames only, so a page in an iframe can't ask. `on_message` gets the
/// requests the bridge posts, and `replies` what answers them.
pub fn add_webauthn(
    manager: &ContentController,
    page: &str,
    bridge: &str,
    replies: Replies,
    on_message: impl Fn(String) + 'static,
) {
    on_request(manager, move |message, reply| {
        if replies.keep(&message, reply) {
            on_message(message);
        }
    });
    manager.register_script_message_handler_with_reply(KEY_HANDLER_NAME, Some(WORLD_NAME));
    let (frames, at) = (
        UserContentInjectedFrames::TopFrame,
        UserScriptInjectionTime::Start,
    );
    manager.add_script(&UserScript::for_world(
        bridge,
        frames,
        at,
        WORLD_NAME,
        &[],
        &[],
    ));
    manager.add_script(&UserScript::new(page, frames, at, &[], &[]));
}

#[cfg(test)]
mod tests {
    use super::common_name;

    #[test]
    fn common_name_of_a_subject() {
        assert_eq!(
            common_name("CN=example.com,O=Example\\, Inc.,C=US"),
            Some("example.com")
        );
        assert_eq!(common_name("C=US,O=Let's Encrypt,CN=R11"), Some("R11"));
        assert_eq!(common_name("OU=x+CN=multi,O=y"), Some("multi"));
        assert_eq!(common_name("O=Example\\,CN=fake,C=US"), None);
        assert_eq!(common_name("CN=a\\,b,O=x"), None);
        assert_eq!(common_name("O=No Name"), None);
    }
}
