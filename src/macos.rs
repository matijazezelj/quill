//! WebKit pieces wry doesn't expose. All `unsafe` in quill lives here.
//!
//! Tabs run inject.js in a named content world with a message handler that
//! exists only in that world, so scripts on the page can neither call it nor
//! see or tamper with inject.js.
//!
//! A navigation guard in front of wry's delegate applies quill's per-frame
//! URL policy, which wry's URL-only handler can't express, and keeps the
//! headers and server redirect chain of the response each tab last showed.
//! It also hands every download to quill's own download delegate, which
//! outlives the tab and tells downloads apart by their WKDownload object.
//!
//! `page_trust` reads the certificate chain WebKit checked for the page a
//! tab shows, turned into plain Rust values.
//!
//! Content blocking uses WebKit's compiled rule lists, kept in WebKit's own
//! store so a list is only compiled again when it changes.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::path::PathBuf;
use std::ptr::{self, NonNull};
use std::rc::Rc;

use block2::{DynBlock, RcBlock};
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, NSObject, ProtocolObject, Sel};
use objc2::{
    ClassType, DeclaredClass, MainThreadOnly, Message, class, define_class, msg_send, sel,
};
use objc2_core_foundation::{CFArray, CFDate, CFDictionary, CFRetained, CFString, CFType};
use objc2_foundation::{
    MainThreadMarker, NSArray, NSData, NSDictionary, NSError, NSHTTPURLResponse,
    NSKeyValueChangeKey, NSKeyValueObservingOptions, NSObjectNSKeyValueObserverRegistration,
    NSObjectProtocol, NSString, NSURL, NSURLResponse, NSUUID,
};
use objc2_security::{
    SecCertificate, SecTrustResultType, kSecOIDSubjectAltName, kSecPropertyKeyLabel,
    kSecPropertyKeyValue,
};
use objc2_web_kit::{
    WKContentRuleList, WKContentRuleListStore, WKContentWorld, WKDownload, WKDownloadDelegate,
    WKFrameInfo, WKFullscreenState, WKNavigation, WKNavigationAction, WKNavigationActionPolicy,
    WKNavigationDelegate, WKNavigationResponse, WKNavigationResponsePolicy, WKOpenPanelParameters,
    WKScriptMessage, WKScriptMessageHandler, WKScriptMessageHandlerWithReply, WKUIDelegate,
    WKUserContentController, WKUserScript, WKUserScriptInjectionTime, WKWebView,
    WKWebViewConfiguration, WKWebsiteDataStore,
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

struct HandlerIvars {
    on_message: Box<dyn Fn(String)>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = HandlerIvars]
    struct MessageHandler;

    unsafe impl NSObjectProtocol for MessageHandler {}

    unsafe impl WKScriptMessageHandler for MessageHandler {
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        fn did_receive(
            this: &MessageHandler,
            _controller: &WKUserContentController,
            message: &WKScriptMessage,
        ) {
            if let Some(body) = main_frame_message(message) {
                (this.ivars().on_message)(body);
            }
        }
    }
);

struct RequestIvars {
    replies: Replies,
    on_message: Box<dyn Fn(String)>,
}

define_class!(
    /// Takes passkey requests, which are answered later through the message.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = RequestIvars]
    struct RequestHandler;

    unsafe impl NSObjectProtocol for RequestHandler {}

    unsafe impl WKScriptMessageHandlerWithReply for RequestHandler {
        #[unsafe(method(userContentController:didReceiveScriptMessage:replyHandler:))]
        fn did_receive(
            &self,
            _controller: &WKUserContentController,
            message: &WKScriptMessage,
            reply: &DynBlock<dyn Fn(*mut AnyObject, *mut NSString)>,
        ) {
            // WebKit refuses the message itself once its block goes unused.
            let reply = reply.copy();
            let Some(body) = main_frame_message(message) else {
                return;
            };
            let answer = move |text: &str| {
                let text = NSString::from_str(text);
                reply.call((Retained::as_ptr(&text) as *mut AnyObject, ptr::null_mut()));
            };
            if self.ivars().replies.keep(&body, Box::new(answer)) {
                (self.ivars().on_message)(body);
            }
        }
    }
);

/// The text of a message from the main frame, if its origin allows it.
fn main_frame_message(message: &WKScriptMessage) -> Option<String> {
    // SAFETY: WebKit hands out live messages on the main thread; these are all
    // plain getters on one.
    let (main_frame, origin, body) = unsafe {
        let frame = message.frameInfo();
        let origin = frame.securityOrigin();
        let origin = (origin.protocol(), origin.host(), origin.port());
        (frame.isMainFrame(), origin, message.body())
    };
    if !main_frame {
        return None;
    }
    let body = body.downcast::<NSString>().ok()?.to_string();
    let (scheme, host, port) = origin;
    let origin = serialize_origin(&scheme.to_string(), &host.to_string(), port);
    origin_allows(&body, origin.as_deref()).then_some(body)
}

/// An origin as scripts see it in `self.origin`, from WKSecurityOrigin's parts.
/// WebKit gives port 0 for the scheme's default. None without a host.
fn serialize_origin(scheme: &str, host: &str, port: isize) -> Option<String> {
    if scheme.is_empty() || host.is_empty() {
        return None;
    }
    Some(match (scheme, port) {
        (_, 0) | ("https", 443) | ("http", 80) => format!("{scheme}://{host}"),
        _ => format!("{scheme}://{host}:{port}"),
    })
}

/// Whether to pass on a message from the page. A passkey request or an icon must
/// name the origin WebKit reports for the frame; other commands don't carry one. What
/// can't be read here is dropped, so it can't mean something else later.
fn origin_allows(message: &str, origin: Option<&str>) -> bool {
    #[derive(serde::Deserialize)]
    struct Head {
        cmd: String,
        origin: Option<String>,
    }
    match serde_json::from_str::<Head>(message) {
        Ok(head) if ["webauthn", "icon"].contains(&head.cmd.as_str()) => {
            origin.is_some() && head.origin.as_deref() == origin
        }
        Ok(_) => true,
        Err(_) => false,
    }
}

type Policy = Box<dyn Fn(&str, Target) -> Verdict>;

/// The URLs of the main-frame navigation still in progress.
struct PendingChain {
    // Retained so the identity check can't match a new object at a freed address.
    navigation: Option<Retained<WKNavigation>>,
    urls: Vec<String>,
}

struct GuardIvars {
    wry: Retained<ProtocolObject<dyn WKNavigationDelegate>>,
    policy: Policy,
    headers: HeadersSlot,
    pending: RefCell<Option<PendingChain>>,
    redirects: RedirectsSlot,
    downloads: Retained<DownloadDelegate>,
    tab: u64,
}

/// Whether Foundation can parse `url`: wry unwraps `NSURL::URLWithString` when
/// loading one, so a URL it can't parse would crash quill.
pub fn parses_as_url(url: &str) -> bool {
    NSURL::URLWithString(&NSString::from_str(url)).is_some()
}

fn web_view_url(web_view: &WKWebView) -> Option<String> {
    // SAFETY: plain getter on a live web view, on the main thread.
    unsafe { web_view.URL() }
        .and_then(|u| u.absoluteString())
        .map(|u| u.to_string())
}

// wry's navigation handler only gets the URL, not the frame or whether it's a
// download. This sits in front of wry's delegate: it decides navigation
// actions and main-frame responses itself and hands everything else to wry.
define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = GuardIvars]
    struct NavigationGuard;

    impl NavigationGuard {
        // WebKit asks once, when the delegate is set, which methods exist.
        #[unsafe(method(respondsToSelector:))]
        fn responds_to_selector(&self, sel: Sel) -> bool {
            // SAFETY: plain NSObject respondsToSelector: on ourselves.
            let ours: bool = unsafe { msg_send![super(self), respondsToSelector: sel] };
            ours || self.ivars().wry.respondsToSelector(sel)
        }

        #[unsafe(method(forwardingTargetForSelector:))]
        fn forwarding_target(&self, _sel: Sel) -> *mut AnyObject {
            // Only reached for selectors we don't implement; ivars keep wry's delegate alive.
            Retained::as_ptr(&self.ivars().wry) as *mut AnyObject
        }
    }

    unsafe impl NSObjectProtocol for NavigationGuard {}

    unsafe impl WKNavigationDelegate for NavigationGuard {
        // Page JS only sees same-origin redirects, so the chain is recorded here.
        // wry implements neither of these two, so there's nothing to forward.
        #[unsafe(method(webView:didStartProvisionalNavigation:))]
        fn did_start_provisional(&self, web_view: &WKWebView, navigation: Option<&WKNavigation>) {
            *self.ivars().pending.borrow_mut() = Some(PendingChain {
                navigation: navigation.map(|n| n.retain()),
                urls: web_view_url(web_view).into_iter().collect(),
            });
        }

        #[unsafe(method(webView:didReceiveServerRedirectForProvisionalNavigation:))]
        fn did_redirect(&self, web_view: &WKWebView, navigation: Option<&WKNavigation>) {
            let mut pending = self.ivars().pending.borrow_mut();
            // A redirect of an older, interrupted navigation isn't part of this chain.
            if let Some(chain) = pending.as_mut().filter(|c| {
                c.navigation.as_deref().map(|n| n as *const _) == navigation.map(|n| n as *const _)
            }) && let Some(url) = web_view_url(web_view)
            {
                chain.urls.push(url);
            }
        }

        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        fn decide_action(
            &self,
            web_view: &WKWebView,
            action: &WKNavigationAction,
            handler: &DynBlock<dyn Fn(WKNavigationActionPolicy)>,
        ) {
            // SAFETY: WebKit calls this on the main thread with a live action;
            // these are plain getters. shouldPerformDownload needs macOS 11.3,
            // older than dataStoreForIdentifier (macOS 14), which quill needs anyway.
            let (url, target) = unsafe {
                let url = action.request().URL().and_then(|u| u.absoluteString());
                let target = if action.shouldPerformDownload() {
                    Target::Download
                } else {
                    match action.targetFrame() {
                        None => Target::NewWindow,
                        Some(frame) if frame.isMainFrame() => Target::MainFrame,
                        Some(_) => Target::Subframe,
                    }
                };
                (url, target)
            };
            let verdict = url.map_or(Verdict::Refuse, |url| {
                (self.ivars().policy)(&url.to_string(), target)
            });
            match (verdict, target) {
                (Verdict::Refuse, _) => handler.call((WKNavigationActionPolicy::Cancel,)),
                // wry starts the download; quill's download handler checks where it goes.
                // SAFETY: forwarding WebKit's own live arguments to wry's delegate,
                // which calls the handler exactly once.
                (_, Target::Download) => unsafe {
                    self.ivars()
                        .wry
                        .webView_decidePolicyForNavigationAction_decisionHandler(
                            web_view, action, handler,
                        )
                },
                _ => handler.call((WKNavigationActionPolicy::Allow,)),
            }
        }

        #[unsafe(method(webView:decidePolicyForNavigationResponse:decisionHandler:))]
        fn decide_response(
            &self,
            web_view: &WKWebView,
            response: &WKNavigationResponse,
            handler: &DynBlock<dyn Fn(WKNavigationResponsePolicy)>,
        ) {
            // SAFETY: as above, plain getters on a live response.
            let shown_in_main_frame = unsafe {
                if response.isForMainFrame() && response.canShowMIMEType() {
                    let response = response.response();
                    response
                        .URL()
                        .and_then(|u| u.absoluteString())
                        .map(|url| (url.to_string(), response))
                } else {
                    None
                }
            };
            if let Some((url, response)) = shown_in_main_frame {
                if (self.ivars().policy)(&url, Target::MainFrame) == Verdict::DownloadOnly {
                    eprintln!("quill: refused showing {url} in the main frame");
                    handler.call((WKNavigationResponsePolicy::Cancel,));
                    return;
                }
                let mut chain = self
                    .ivars()
                    .pending
                    .borrow_mut()
                    .take()
                    .map_or_else(Vec::new, |c| c.urls);
                if chain.last() != Some(&url) {
                    chain.push(url.clone());
                }
                *self.ivars().redirects.borrow_mut() = chain;
                *self.ivars().headers.borrow_mut() = page_headers(url, response);
            }
            // SAFETY: as above; wry downloads what WebKit can't show.
            unsafe {
                self.ivars()
                    .wry
                    .webView_decidePolicyForNavigationResponse_decisionHandler(
                        web_view, response, handler,
                    )
            }
        }

        // wry still decides what becomes a download, but its download delegate
        // lives and dies with the tab, so quill's takes each download over here.
        #[unsafe(method(webView:navigationAction:didBecomeDownload:))]
        fn action_became_download(
            &self,
            _web_view: &WKWebView,
            _action: &WKNavigationAction,
            download: &WKDownload,
        ) {
            self.ivars().downloads.adopt(download, self.ivars().tab);
        }

        #[unsafe(method(webView:navigationResponse:didBecomeDownload:))]
        fn response_became_download(
            &self,
            _web_view: &WKWebView,
            _response: &WKNavigationResponse,
            download: &WKDownload,
        ) {
            self.ivars().downloads.adopt(download, self.ivars().tab);
        }
    }
);

struct DialogIvars {
    wry: Retained<ProtocolObject<dyn WKUIDelegate>>,
    prompting: Rc<Cell<bool>>,
    choosing: Cell<bool>,
}

// Sits in front of wry's delegate for the one dialog it shows for pages, the
// file panel, and hands everything else to it.
define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = DialogIvars]
    struct DialogGuard;

    impl DialogGuard {
        #[unsafe(method(respondsToSelector:))]
        fn responds_to_selector(&self, sel: Sel) -> bool {
            // SAFETY: plain NSObject respondsToSelector: on ourselves.
            let ours: bool = unsafe { msg_send![super(self), respondsToSelector: sel] };
            ours || self.ivars().wry.respondsToSelector(sel)
        }

        #[unsafe(method(forwardingTargetForSelector:))]
        fn forwarding_target(&self, _sel: Sel) -> *mut AnyObject {
            // Only reached for selectors we don't implement; ivars keep wry's delegate alive.
            Retained::as_ptr(&self.ivars().wry) as *mut AnyObject
        }
    }

    unsafe impl NSObjectProtocol for DialogGuard {}

    unsafe impl WKUIDelegate for DialogGuard {
        #[unsafe(method(webView:runOpenPanelWithParameters:initiatedByFrame:completionHandler:))]
        fn run_open_panel(
            &self,
            web_view: &WKWebView,
            parameters: &WKOpenPanelParameters,
            frame: &WKFrameInfo,
            handler: &DynBlock<dyn Fn(*mut NSArray<NSURL>)>,
        ) {
            let ivars = self.ivars();
            if ivars.prompting.get() || ivars.choosing.get() {
                handler.call((ptr::null_mut(),));
                return;
            }
            ivars.choosing.set(true);
            // SAFETY: forwarding WebKit's own live arguments to wry's delegate, which
            // shows the panel, waits for it and calls the handler exactly once.
            unsafe {
                ivars
                    .wry
                    .webView_runOpenPanelWithParameters_initiatedByFrame_completionHandler(
                        web_view, parameters, frame, handler,
                    );
            }
            ivars.choosing.set(false);
        }
    }
);

/// The web view doesn't keep its delegate alive, so this does.
pub struct Dialogs(Retained<DialogGuard>);

impl Dialogs {
    /// Whether the page's file panel is open.
    pub fn choosing(&self) -> bool {
        self.0.ivars().choosing.get()
    }
}

/// Keeps a page's file panel away while `prompting`: it takes the keyboard, and
/// with it a PIN. The page is told it was dismissed.
pub fn hold_dialogs(web_view: &WKWebView, prompting: Rc<Cell<bool>>) -> Dialogs {
    let mtm = MainThreadMarker::new().expect("dialogs held off the main thread");
    // SAFETY: on the main thread with a live web view; wry sets its delegate
    // once, while building, and never again, so it can't replace ours later.
    unsafe {
        let wry = web_view.UIDelegate().expect("wry set no UI delegate");
        let guard = mtm.alloc::<DialogGuard>().set_ivars(DialogIvars {
            wry,
            prompting,
            choosing: Cell::new(false),
        });
        let guard: Retained<DialogGuard> = msg_send![super(guard), init];
        web_view.setUIDelegate(Some(ProtocolObject::from_ref(&*guard)));
        Dialogs(guard)
    }
}

/// Whether the page may go full screen. It gets a window of its own for that, which
/// takes the keyboard and doesn't show quill's prompts.
pub fn allow_fullscreen(web_view: &WKWebView, allow: bool) {
    // SAFETY: a live web view, on the main thread.
    unsafe {
        web_view
            .configuration()
            .preferences()
            .setElementFullscreenEnabled(allow);
    }
}

/// Whether the page is full screen, or on its way there or back.
pub fn is_fullscreen(web_view: &WKWebView) -> bool {
    // SAFETY: plain getter on a live web view, on the main thread.
    unsafe { web_view.fullscreenState() != WKFullscreenState::NotInFullscreen }
}

type Keyboard = (Retained<WKWebView>, Rc<Cell<bool>>);

thread_local! {
    /// The web view that keeps the keyboard, and while what.
    static KEYBOARD: RefCell<Option<Keyboard>> = const { RefCell::new(None) };
}

/// While `prompting`, `web_view` gives the keyboard up only to a click. Otherwise a
/// page would get it, and the rest of a PIN, by focusing a field: WebKit then makes
/// the page's view the first responder.
pub fn keep_keyboard(web_view: &WKWebView, prompting: Rc<Cell<bool>>) {
    KEYBOARD.set(Some((web_view.retain(), prompting)));
    let sel = sel!(resignFirstResponder);
    // SAFETY: on the main thread. `class` is wry's subclass of WKWebView, which
    // doesn't have the method itself, so this overrides the inherited one with the
    // same signature.
    unsafe {
        let class: &AnyClass = msg_send![web_view, class];
        let inherited = class.instance_method(sel).expect("a view is a responder");
        let types = objc2::ffi::method_getTypeEncoding(inherited);
        let resign: unsafe extern "C-unwind" fn(&WKWebView, Sel) -> Bool = resign_first_responder;
        let imp: Imp = std::mem::transmute(resign);
        let added = objc2::ffi::class_addMethod(ptr::from_ref(class).cast_mut(), sel, imp, types);
        assert!(
            added.as_bool(),
            "wry's web view decides about its focus itself"
        );
    }
}

unsafe extern "C-unwind" fn resign_first_responder(this: &WKWebView, _: Sel) -> Bool {
    let kept = KEYBOARD.with_borrow(|k| {
        k.as_ref()
            .is_some_and(|(view, prompting)| ptr::eq(&**view, this) && prompting.get())
    });
    if kept && !clicking() {
        return Bool::NO;
    }
    // SAFETY: the method this overrides, on the same live view.
    Bool::new(unsafe { msg_send![super(this, WKWebView::class()), resignFirstResponder] })
}

/// Whether the event being handled is the press of a mouse button.
fn clicking() -> bool {
    // NSEventType's left, right and other mouse down.
    const DOWN: [usize; 3] = [1, 3, 25];
    // SAFETY: plain getters on the main thread, where views get their focus.
    unsafe {
        let app: Retained<AnyObject> = msg_send![class!(NSApplication), sharedApplication];
        let event: Option<Retained<AnyObject>> = msg_send![&app, currentEvent];
        event.is_some_and(|event| {
            let kind: usize = msg_send![&event, type];
            DOWN.contains(&kind)
        })
    }
}

struct Download {
    // Retained so the identity check can't match a new object at a freed address.
    download: Retained<WKDownload>,
    tab: u64,
    /// Set once quill accepted a destination.
    path: Option<PathBuf>,
}

/// (tab, source URL, suggested name) -> destination, or `None` to refuse.
type Decide = Box<dyn Fn(u64, String, String) -> Option<PathBuf>>;

struct DownloadIvars {
    decide: Decide,
    /// (destination, finished): called once for each accepted download.
    done: Box<dyn Fn(PathBuf, bool)>,
    active: RefCell<Vec<Download>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = DownloadIvars]
    struct DownloadDelegate;

    unsafe impl NSObjectProtocol for DownloadDelegate {}

    unsafe impl WKDownloadDelegate for DownloadDelegate {
        #[unsafe(method(download:decideDestinationUsingResponse:suggestedFilename:completionHandler:))]
        fn decide_destination(
            &self,
            download: &WKDownload,
            _response: &NSURLResponse,
            suggested_filename: &NSString,
            handler: &DynBlock<dyn Fn(*mut NSURL)>,
        ) {
            let Some(i) = self.find(download) else {
                handler.call((ptr::null_mut(),));
                return;
            };
            let tab = self.ivars().active.borrow()[i].tab;
            // SAFETY: plain getters on a live download, on the main thread.
            let url = unsafe { download.originalRequest() }
                .and_then(|r| r.URL())
                .and_then(|u| u.absoluteString())
                .map_or_else(String::new, |u| u.to_string());
            match (self.ivars().decide)(tab, url, suggested_filename.to_string()) {
                Some(path) => {
                    let file = NSURL::fileURLWithPath_isDirectory(
                        &NSString::from_str(&path.to_string_lossy()),
                        false,
                    );
                    self.ivars().active.borrow_mut()[i].path = Some(path);
                    handler.call((Retained::as_ptr(&file) as *mut NSURL,));
                }
                None => {
                    // Forgotten here, so its failure can't be taken for another download's.
                    self.ivars().active.borrow_mut().remove(i);
                    handler.call((ptr::null_mut(),));
                }
            }
        }

        #[unsafe(method(downloadDidFinish:))]
        fn did_finish(&self, download: &WKDownload) {
            self.end(download, true);
        }

        #[unsafe(method(download:didFailWithError:resumeData:))]
        fn did_fail(&self, download: &WKDownload, error: &NSError, _resume_data: Option<&NSData>) {
            if let Some(path) = self.end(download, false) {
                eprintln!(
                    "quill: download to {} failed: {}",
                    path.display(),
                    error.localizedDescription()
                );
            }
        }
    }
);

impl DownloadDelegate {
    fn find(&self, download: &WKDownload) -> Option<usize> {
        self.ivars()
            .active
            .borrow()
            .iter()
            .position(|d| ptr::eq(&*d.download, download))
    }

    fn adopt(&self, download: &WKDownload, tab: u64) {
        self.ivars().active.borrow_mut().push(Download {
            download: download.retain(),
            tab,
            path: None,
        });
        // SAFETY: on the main thread with a live download. The delegate is
        // weak; quill keeps this one for as long as it runs.
        unsafe { download.setDelegate(Some(ProtocolObject::from_ref(self))) };
    }

    /// Returns the destination when quill had accepted the download.
    fn end(&self, download: &WKDownload, finished: bool) -> Option<PathBuf> {
        let i = self.find(download)?;
        let path = self.ivars().active.borrow_mut().remove(i).path?;
        (self.ivars().done)(path.clone(), finished);
        Some(path)
    }
}

/// Quill's download delegate, shared by every tab. Must live as long as quill:
/// downloads only hold it weakly, and they outlive the tab that started them.
pub struct Downloads(Retained<DownloadDelegate>);

/// `decide(tab, url, suggested name)` picks each download's destination or
/// refuses it; `done(destination, finished)` reports how an accepted one ended.
pub fn downloads(
    decide: impl Fn(u64, String, String) -> Option<PathBuf> + 'static,
    done: impl Fn(PathBuf, bool) + 'static,
) -> Downloads {
    let mtm = MainThreadMarker::new().expect("downloads off the main thread");
    let delegate = mtm.alloc::<DownloadDelegate>().set_ivars(DownloadIvars {
        decide: Box::new(decide),
        done: Box::new(done),
        active: RefCell::new(Vec::new()),
    });
    // SAFETY: plain NSObject init of a freshly allocated object.
    Downloads(unsafe { msg_send![super(delegate), init] })
}

fn page_headers(url: String, response: Retained<NSURLResponse>) -> Option<PageHeaders> {
    let response = response.downcast::<NSHTTPURLResponse>().ok()?;
    let (names, values) = response.allHeaderFields().to_vecs();
    let headers = names
        .iter()
        .zip(&values)
        .filter_map(|(name, value)| {
            let name = name.downcast_ref::<NSString>()?.to_string();
            let value = value.downcast_ref::<NSString>()?.to_string();
            Some((name, value))
        })
        .collect();
    Some(PageHeaders {
        url,
        status: response.statusCode(),
        headers,
    })
}

struct UrlObserverIvars {
    on_change: Box<dyn Fn(String)>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = UrlObserverIvars]
    struct UrlObserver;

    unsafe impl NSObjectProtocol for UrlObserver {}

    impl UrlObserver {
        #[unsafe(method(observeValueForKeyPath:ofObject:change:context:))]
        fn observe(
            &self,
            _key_path: Option<&NSString>,
            object: Option<&AnyObject>,
            _change: Option<&NSDictionary<NSKeyValueChangeKey, AnyObject>>,
            _context: *mut c_void,
        ) {
            if let Some(url) = object
                .and_then(|o| o.downcast_ref::<WKWebView>())
                .and_then(web_view_url)
            {
                (self.ivars().on_change)(url);
            }
        }
    }
);

const URL_KEY_PATH: &str = "URL";

/// Stops observing when dropped, which must happen before its web view goes away.
pub struct UrlWatch {
    web_view: Retained<WKWebView>,
    observer: Retained<UrlObserver>,
}

impl Drop for UrlWatch {
    fn drop(&mut self) {
        // SAFETY: on the main thread (the web view is main-thread only), removing
        // the registration `watch_url` made, with the same observer and key path.
        unsafe {
            self.web_view
                .removeObserver_forKeyPath(&self.observer, &NSString::from_str(URL_KEY_PATH))
        };
    }
}

/// assets/icon.js posts to `window.webkit.messageHandlers.quillIcon`.
const ICON_HANDLER_NAME: &str = "quillIcon";

/// Calls `on_change` with the icon of the web view's page as a data: URL, or an
/// empty string when it has none. WKWebView doesn't offer icons, so a script in
/// quill's world finds and loads them. Nothing is kept but WebKit's own cache,
/// which a private tab has in memory only.
pub fn watch_icon(web_view: &WKWebView, on_change: impl Fn(String) + 'static) {
    let mtm = MainThreadMarker::new().expect("icons watched off the main thread");
    let page = objc2::rc::Weak::from(web_view);
    let on_message = move |message: String| {
        let shown = page.load().and_then(|view| web_view_url(&view));
        if let Some(icon) = crate::icon::from_message(&message, shown.as_deref()) {
            on_change(icon);
        }
    };
    let handler = mtm.alloc::<MessageHandler>().set_ivars(HandlerIvars {
        on_message: Box::new(on_message),
    });
    // SAFETY: plain NSObject init of a freshly allocated object.
    let handler: Retained<MessageHandler> = unsafe { msg_send![super(handler), init] };
    // SAFETY: on the main thread (checked above) with live objects; the
    // controller, which the web view shares with its configuration, retains the
    // handler, and the handler only has a weak reference back.
    unsafe {
        let world = WKContentWorld::worldWithName(&NSString::from_str(WORLD_NAME), mtm);
        let script = WKUserScript::initWithSource_injectionTime_forMainFrameOnly_inContentWorld(
            WKUserScript::alloc(mtm),
            &NSString::from_str(include_str!("../assets/icon.js")),
            WKUserScriptInjectionTime::AtDocumentEnd,
            true,
            &world,
        );
        let content = web_view.configuration().userContentController();
        content.addScriptMessageHandler_contentWorld_name(
            ProtocolObject::from_ref(&*handler),
            &world,
            &NSString::from_str(ICON_HANDLER_NAME),
        );
        content.addUserScript(&script);
    }
}

/// Calls `on_change` with the web view's URL whenever it changes. Unlike the
/// navigation delegate this also sees same-document changes: pushState,
/// replaceState and fragments, which single-page apps use to navigate.
pub fn watch_url(web_view: &WKWebView, on_change: impl Fn(String) + 'static) -> UrlWatch {
    let mtm = MainThreadMarker::new().expect("URL watch off the main thread");
    let observer = mtm.alloc::<UrlObserver>().set_ivars(UrlObserverIvars {
        on_change: Box::new(on_change),
    });
    // SAFETY: plain NSObject init of a freshly allocated object.
    let observer: Retained<UrlObserver> = unsafe { msg_send![super(observer), init] };
    // SAFETY: on the main thread with a live web view, whose URL property is
    // KVO-compliant; `UrlWatch` keeps both alive until it unregisters.
    unsafe {
        web_view.addObserver_forKeyPath_options_context(
            &observer,
            &NSString::from_str(URL_KEY_PATH),
            NSKeyValueObservingOptions::empty(),
            ptr::null_mut(),
        )
    };
    UrlWatch {
        web_view: web_view.retain(),
        observer,
    }
}

/// Must outlive its web view, which only holds it weakly.
pub type NavGuard = Retained<NSObject>;

/// Puts `policy` in front of the navigation delegate wry gave `web_view`,
/// keeps the headers and redirect chain of each page it shows, and hands the
/// downloads it starts to `downloads` as tab `tab`'s.
pub fn guard_navigation(
    web_view: &WKWebView,
    policy: impl Fn(&str, Target) -> Verdict + 'static,
    headers: HeadersSlot,
    redirects: RedirectsSlot,
    downloads: &Downloads,
    tab: u64,
) -> NavGuard {
    let mtm = MainThreadMarker::new().expect("navigation guard off the main thread");
    // SAFETY: on the main thread with a live web view; wry sets its delegate
    // once, while building, and never again, so it can't replace ours later.
    unsafe {
        let wry = web_view
            .navigationDelegate()
            .expect("wry set no navigation delegate");
        let guard = mtm.alloc::<NavigationGuard>().set_ivars(GuardIvars {
            wry,
            policy: Box::new(policy),
            headers,
            pending: RefCell::new(None),
            redirects,
            downloads: downloads.0.clone(),
            tab,
        });
        let guard: Retained<NavigationGuard> = msg_send![super(guard), init];
        web_view.setNavigationDelegate(Some(ProtocolObject::from_ref(&*guard)));
        guard.into_super()
    }
}

/// The process showing this view's page. WebKit has no public call for it:
/// `_webProcessIdentifier` is private, so it's asked for only when it's there.
pub fn web_process_id(web_view: &WKWebView) -> Option<u32> {
    let sel = objc2::sel!(_webProcessIdentifier);
    // SAFETY: a live web view on the main thread; the selector is checked
    // first, takes nothing and returns a pid_t (0 while there's no process).
    let pid: i32 = unsafe {
        let responds: bool = msg_send![web_view, respondsToSelector: sel];
        if !responds {
            return None;
        }
        msg_send![web_view, _webProcessIdentifier]
    };
    u32::try_from(pid).ok().filter(|&pid| pid != 0)
}

/// Lets a trackpad pinch, or a two-finger double tap, magnify part of the page
/// as in Safari. WebKit has it off unless asked.
pub fn allow_pinch_zoom(web_view: &WKWebView) {
    // SAFETY: a live web view, used on the main thread that just built it.
    unsafe { web_view.setAllowsMagnification(true) };
}

pub fn supports_native_mute(web_view: &WKWebView) -> bool {
    // SAFETY: check both private WKWebView selectors before using them on
    // the main thread. _WKMediaMutedState is NSUInteger. Preserve capture flags.
    unsafe {
        let getter: bool = msg_send![web_view, respondsToSelector: objc2::sel!(_mediaMutedState)];
        let setter: bool = msg_send![web_view, respondsToSelector: objc2::sel!(_setPageMuted:)];
        getter && setter
    }
}

pub fn set_muted(web_view: &WKWebView, muted: bool) {
    if supports_native_mute(web_view) {
        // SAFETY: selectors and types checked above.
        unsafe {
            const AUDIO: usize = 1;
            let state: usize = msg_send![web_view, _mediaMutedState];
            let next = if muted { state | AUDIO } else { state & !AUDIO };
            let _: () = msg_send![web_view, _setPageMuted: next];
            return;
        }
    }
    let mtm = MainThreadMarker::new().expect("mute off the main thread");
    let source = NSString::from_str("window.quillMute(true)");
    // SAFETY: this controller belongs to this tab alone. WebKit only supports
    // removing all scripts, so preserve Quill's and Wry's other scripts.
    unsafe {
        let controller = web_view.configuration().userContentController();
        if muted {
            let world = WKContentWorld::worldWithName(&NSString::from_str(WORLD_NAME), mtm);
            let script = WKUserScript::initWithSource_injectionTime_forMainFrameOnly_inContentWorld(
                WKUserScript::alloc(mtm),
                &source,
                WKUserScriptInjectionTime::AtDocumentStart,
                true,
                &world,
            );
            controller.addUserScript(&script);
        } else {
            let scripts = controller.userScripts();
            controller.removeAllUserScripts();
            for index in 0..scripts.count() {
                let script = scripts.objectAtIndex(index);
                if script.source() != source {
                    controller.addUserScript(&script);
                }
            }
        }
    }
    run_in_quill_world(web_view, &format!("window.quillMute?.({muted})"));
}

/// Runs `js` in the main frame's quill world, where only inject.js can see it.
pub fn run_in_quill_world(web_view: &WKWebView, js: &str) {
    let mtm = MainThreadMarker::new().expect("script off the main thread");
    let source = NSString::from_str(js);
    let world_name = NSString::from_str(WORLD_NAME);
    // SAFETY: on the main thread with a live web view; no frame means the
    // main frame, and no completion handler is allowed.
    unsafe {
        let world = WKContentWorld::worldWithName(&world_name, mtm);
        web_view.evaluateJavaScript_inFrame_inContentWorld_completionHandler(
            &source, None, &world, None,
        );
    }
}

/// A closed tab's view can outlive its removal from the window. Don't let
/// the page restart playback while WebKit still holds it.
pub fn suspend_media(web_view: &WKWebView) {
    // SAFETY: the tab still owns this view on the main thread.
    unsafe { web_view.setAllMediaPlaybackSuspended_completionHandler(true, None) }
}

/// Seconds from CFAbsoluteTime's epoch (2001-01-01) back to 1970-01-01.
const CF_EPOCH: f64 = 978_307_200.0;

/// The chain of the page `web_view` has committed, or `None` when that page
/// didn't come over https.
pub fn page_trust(web_view: &WKWebView) -> Option<PageTrust> {
    let _mtm = MainThreadMarker::new().expect("server trust off the main thread");
    // SAFETY: on the main thread with a live web view; plain getters.
    let (trust, only_secure_content) = unsafe {
        let loading = web_view.isLoading();
        (
            web_view.serverTrust()?,
            (!loading).then(|| web_view.hasOnlySecureContent()),
        )
    };
    let mut result = SecTrustResultType::Invalid;
    // SAFETY: `result` is a valid out pointer. This reads the result of
    // WebKit's own evaluation and never evaluates (which can do network I/O).
    unsafe { trust.trust_result(NonNull::from(&mut result)) };
    let trusted = match result {
        SecTrustResultType::Proceed | SecTrustResultType::Unspecified => Some(true),
        SecTrustResultType::Invalid => None,
        _ => Some(false),
    };
    // An unevaluated trust would be evaluated by the chain call, here on the main thread.
    let chain = trusted.and_then(|_| {
        // SAFETY: live, already evaluated trust object; returns a new array we own.
        unsafe { trust.certificate_chain() }
    });
    let chain = chain.map_or(Vec::new(), |chain| {
        cf_items(chain)
            .filter_map(|item| item.downcast::<SecCertificate>().ok())
            .collect::<Vec<_>>()
    });
    Some(PageTrust {
        trusted,
        only_secure_content,
        dns_names: chain.first().map_or(Vec::new(), |leaf| dns_names(leaf)),
        chain: chain.iter().map(|c| certificate(c)).collect(),
    })
}

fn certificate(cert: &SecCertificate) -> Certificate {
    // SAFETY: plain getters on a live certificate; each returns a new object we own.
    unsafe {
        let unix = |date: Option<CFRetained<CFDate>>| date.map(|d| d.absolute_time() + CF_EPOCH);
        let issuer = cert.normalized_issuer_sequence().map(|d| d.to_vec());
        let subject = cert.normalized_subject_sequence().map(|d| d.to_vec());
        Certificate {
            subject: cert
                .subject_summary()
                .map_or(String::new(), |s| s.to_string()),
            not_before: unix(cert.not_valid_before_date()),
            not_after: unix(cert.not_valid_after_date()),
            self_issued: issuer.is_some() && issuer == subject,
        }
    }
}

/// The DNS names in a certificate's subjectAltName extension. The values come
/// from the server's certificate, so every level is type-checked.
fn dns_names(cert: &SecCertificate) -> Vec<String> {
    // SAFETY: constant CFStrings that Security.framework defines.
    let (oid, label_key, value_key) = unsafe {
        (
            kSecOIDSubjectAltName,
            kSecPropertyKeyLabel,
            kSecPropertyKeyValue,
        )
    };
    let keys = CFArray::from_objects(&[oid]);
    // SAFETY: a live certificate and an array of OID strings, as the API takes;
    // a null error pointer is allowed.
    let Some(values) = (unsafe { cert.values(Some(keys.as_ref()), ptr::null_mut()) }) else {
        return Vec::new();
    };
    let Some(names) = cf_dict(values)
        .get(oid)
        .and_then(|e| cf_dict(e.downcast().ok()?).get(value_key))
        .and_then(|v| v.downcast::<CFArray>().ok())
    else {
        return Vec::new();
    };
    cf_items(names)
        .filter_map(|entry| {
            let entry = cf_dict(entry.downcast().ok()?);
            let label = entry.get(label_key)?.downcast::<CFString>().ok()?;
            let value = entry.get(value_key)?.downcast::<CFString>().ok()?;
            (label.to_string() == "DNS Name").then(|| value.to_string())
        })
        .collect()
}

fn cf_items(array: CFRetained<CFArray>) -> impl Iterator<Item = CFRetained<CFType>> {
    // SAFETY: the arrays Security.framework returns hold CF objects only.
    unsafe { CFRetained::cast_unchecked::<CFArray<CFType>>(array) }.into_iter()
}

fn cf_dict(dict: CFRetained<CFDictionary>) -> CFRetained<CFDictionary<CFType, CFType>> {
    // SAFETY: the dictionaries Security.framework returns hold CF objects only.
    unsafe { CFRetained::cast_unchecked(dict) }
}

pub type RuleList = Retained<WKContentRuleList>;
pub type ContentController = Retained<WKUserContentController>;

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
            ready(Err("no content rule list store".into()));
        }
        return;
    };
    let source = Rc::new(source);
    let ready = Rc::new(ready);
    for id in wanted {
        let (compile_store, source, ready) = (store.clone(), source.clone(), ready.clone());
        let ns_id = NSString::from_str(&id);
        let looked_up = RcBlock::new(move |list: *mut WKContentRuleList, _: *mut NSError| {
            // SAFETY: WebKit passes nil or a valid list; retain takes our own reference.
            if let Some(list) = unsafe { Retained::retain(list) } {
                ready(Ok(list));
                return;
            }
            let Some(json) = source(&id) else {
                ready(Err(format!("{id}: cannot read list")));
                return;
            };
            let (ready, name) = (ready.clone(), id.clone());
            let compiled =
                RcBlock::new(move |list: *mut WKContentRuleList, error: *mut NSError| {
                    // SAFETY: as above; on failure WebKit passes a valid error.
                    match unsafe { Retained::retain(list) } {
                        Some(list) => ready(Ok(list)),
                        None => {
                            let why = unsafe { error.as_ref() }
                                .map(|e| e.localizedDescription().to_string())
                                .unwrap_or_default();
                            ready(Err(format!("{name}: {why}")));
                        }
                    }
                });
            // SAFETY: live store, identifier and source; the block is copied by WebKit.
            unsafe {
                compile_store
                    .compileContentRuleListForIdentifier_encodedContentRuleList_completionHandler(
                        Some(&NSString::from_str(&id)),
                        Some(&NSString::from_str(&json)),
                        Some(&compiled),
                    )
            };
        });
        // SAFETY: live store and identifier; the block is copied by WebKit.
        unsafe {
            store.lookUpContentRuleListForIdentifier_completionHandler(
                Some(&ns_id),
                Some(&looked_up),
            )
        };
    }
}

/// Removes compiled lists whose identifier starts with `prefix` and isn't in `keep`.
/// Lists of other owners in the same store (WebKit keeps its own there) are left alone.
pub fn prune_rule_lists(prefix: &'static str, keep: Vec<String>) {
    let Some(store) = rule_list_store() else {
        return;
    };
    let no_op = RcBlock::new(|_: *mut NSError| {});
    let prune_store = store.clone();
    let prune = RcBlock::new(move |ids: *mut NSArray<NSString>| {
        // SAFETY: WebKit passes nil or a valid array that lives for this call.
        let Some(ids) = (unsafe { ids.as_ref() }) else {
            return;
        };
        for id in ids.to_vec() {
            let name = id.to_string();
            if name.starts_with(prefix) && !keep.contains(&name) {
                // SAFETY: live store and identifier; the block is copied by WebKit.
                unsafe {
                    prune_store.removeContentRuleListForIdentifier_completionHandler(
                        Some(&id),
                        Some(&no_op),
                    )
                };
            }
        }
    });
    // SAFETY: live store; the block is copied by WebKit.
    unsafe { store.getAvailableContentRuleListIdentifiers(Some(&prune)) };
}

fn rule_list_store() -> Option<Retained<WKContentRuleListStore>> {
    let mtm = MainThreadMarker::new().expect("rule lists off the main thread");
    // SAFETY: on the main thread (checked above).
    unsafe { WKContentRuleListStore::defaultStore(mtm) }
}

/// Makes `lists` the only rule lists of a tab's content controller.
pub fn set_rule_lists(controller: &WKUserContentController, lists: &[RuleList]) {
    // SAFETY: called on the main thread with a live controller and lists.
    unsafe {
        controller.removeAllContentRuleLists();
        for list in lists {
            controller.addContentRuleList(list);
        }
    }
}

/// Cookies, storage and cache that live in memory only: what private tabs
/// share, gone when the last of them (and this) is dropped.
pub struct PrivateStore(Retained<WKWebsiteDataStore>);

pub fn private_store() -> PrivateStore {
    let mtm = MainThreadMarker::new().expect("private store off the main thread");
    // SAFETY: on the main thread (checked above).
    PrivateStore(unsafe { WKWebsiteDataStore::nonPersistentDataStore(mtm) })
}

/// A configuration for one tab: the persistent data store all tabs share, or
/// `private` for a private tab, `script`
/// injected at document start into the main frame of the isolated world, and
/// `on_message` receiving what that script posts. Also returns the tab's
/// content controller, which carries its rule lists.
pub fn tab_configuration(
    data_store_id: [u8; 16],
    private: Option<&PrivateStore>,
    script: &str,
    on_message: impl Fn(String) + 'static,
) -> (Retained<WKWebViewConfiguration>, ContentController) {
    let mtm = MainThreadMarker::new().expect("tab configuration off the main thread");
    let handler = mtm.alloc::<MessageHandler>().set_ivars(HandlerIvars {
        on_message: Box::new(on_message),
    });
    // SAFETY: plain NSObject init of a freshly allocated object.
    let handler: Retained<MessageHandler> = unsafe { msg_send![super(handler), init] };
    let world_name = NSString::from_str(WORLD_NAME);
    let handler_name = NSString::from_str(HANDLER_NAME);
    let source = NSString::from_str(script);
    // SAFETY: we're on the main thread (checked above), every argument is a
    // live retained object, and the identifier is non-zero, which
    // dataStoreForIdentifier requires. The controller retains the handler.
    unsafe {
        let config = WKWebViewConfiguration::new(mtm);
        let store = match private {
            Some(private) => private.0.clone(),
            None => {
                WKWebsiteDataStore::dataStoreForIdentifier(&NSUUID::from_bytes(data_store_id), mtm)
            }
        };
        config.setWebsiteDataStore(&store);
        // macOS lets any script open windows (here: foreground tabs) without a
        // click; with this off, window.open needs a user gesture.
        config
            .preferences()
            .setJavaScriptCanOpenWindowsAutomatically(false);
        let world = WKContentWorld::worldWithName(&world_name, mtm);
        let user_script =
            WKUserScript::initWithSource_injectionTime_forMainFrameOnly_inContentWorld(
                WKUserScript::alloc(mtm),
                &source,
                WKUserScriptInjectionTime::AtDocumentStart,
                true,
                &world,
            );
        let controller = config.userContentController();
        controller.addUserScript(&user_script);
        controller.addScriptMessageHandler_contentWorld_name(
            ProtocolObject::from_ref(&*handler),
            &world,
            &handler_name,
        );
        (config, controller)
    }
}

/// Adds the passkey scripts to a tab's main frame: `page` in the page's own
/// world, `bridge` in quill's. `on_message` gets the requests the bridge posts,
/// and `replies` what answers them.
pub fn add_webauthn(
    content: &ContentController,
    page: &str,
    bridge: &str,
    replies: Replies,
    on_message: impl Fn(String) + 'static,
) {
    let mtm = MainThreadMarker::new().expect("passkey scripts off the main thread");
    let handler = mtm.alloc::<RequestHandler>().set_ivars(RequestIvars {
        replies,
        on_message: Box::new(on_message),
    });
    // SAFETY: plain NSObject init of a freshly allocated object.
    let handler: Retained<RequestHandler> = unsafe { msg_send![super(handler), init] };
    // SAFETY: on the main thread (checked above) with a live controller.
    unsafe {
        let quill = WKContentWorld::worldWithName(&NSString::from_str(WORLD_NAME), mtm);
        content.addScriptMessageHandlerWithReply_contentWorld_name(
            ProtocolObject::from_ref(&*handler),
            &quill,
            &NSString::from_str(KEY_HANDLER_NAME),
        );
        for (source, world) in [(bridge, quill), (page, WKContentWorld::pageWorld(mtm))] {
            let script = WKUserScript::initWithSource_injectionTime_forMainFrameOnly_inContentWorld(
                WKUserScript::alloc(mtm),
                &NSString::from_str(source),
                WKUserScriptInjectionTime::AtDocumentStart,
                true,
                &world,
            );
            content.addUserScript(&script);
        }
    }
}

// The Sparkle driver is linked only into distribution builds.
pub fn start_updates(window: &tao::window::Window) {
    use tao::platform::macos::WindowExtMacOS;

    if let Some(driver) = objc2::runtime::AnyClass::get(c"QuillUpdates") {
        unsafe {
            let _: () = msg_send![driver, startWithWindow: window.ns_window().cast::<AnyObject>()];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origins_match_self_origin() {
        let origin = |s, h, p| serialize_origin(s, h, p);
        let some = |s: &str| Some(s.to_string());
        assert_eq!(
            origin("https", "example.com", 0),
            some("https://example.com")
        );
        assert_eq!(
            origin("https", "example.com", 443),
            some("https://example.com")
        );
        assert_eq!(
            origin("https", "example.com", 8443),
            some("https://example.com:8443")
        );
        assert_eq!(
            origin("https", "example.com", 80),
            some("https://example.com:80")
        );
        assert_eq!(
            origin("http", "localhost", 8080),
            some("http://localhost:8080")
        );
        assert_eq!(origin("http", "localhost", 0), some("http://localhost"));
        assert_eq!(origin("file", "", 0), None);
        assert_eq!(origin("", "", 0), None);
    }

    #[test]
    fn passkey_requests_must_name_the_frames_origin() {
        let here = Some("https://example.com");
        let ask = |rest: &str| format!(r#"{{"cmd":"webauthn","id":1{rest}}}"#);
        assert!(origin_allows(
            &ask(r#","origin":"https://example.com""#),
            here
        ));
        for refused in [
            r#","origin":"https://bank.example""#,
            r#","origin":"https://example.com:8443""#,
            r#","origin":"null""#,
            r#","origin":null"#,
            r#","origin":"https://example.com","origin":"https://bank.example""#,
            "",
        ] {
            assert!(!origin_allows(&ask(refused), here), "{refused}");
        }
        assert!(!origin_allows(&ask(""), None));
        assert!(!origin_allows(
            &ask(r#","origin":"https://example.com""#),
            None
        ));
        // The same command, written differently.
        let escaped = r#"{"cmd":"web\u0061uthn","origin":"https://bank.example"}"#;
        assert!(!origin_allows(escaped, here));
        assert!(!origin_allows(
            r#"{"cmd":7,"origin":"https://bank.example"}"#,
            here
        ));
        assert!(!origin_allows("nonsense", here));
    }

    #[test]
    fn other_commands_pass_whatever_the_origin() {
        let msg = r#"{"cmd":"find_count","current":3,"total":17,"capped":false,"done":true}"#;
        assert!(origin_allows(msg, Some("https://example.com")));
        assert!(origin_allows(msg, None));
    }
}
