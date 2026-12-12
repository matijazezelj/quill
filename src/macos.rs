//! WebKit pieces wry doesn't expose. All `unsafe` in quill lives here.
//!
//! Tabs run inject.js in a named content world with a message handler that
//! exists only in that world, so scripts on the page can neither call it nor
//! see or tamper with inject.js.
//!
//! Content blocking uses WebKit's compiled rule lists, kept in WebKit's own
//! store so a list is only compiled again when it changes.

use std::rc::Rc;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{NSObject, ProtocolObject};
use objc2::{DeclaredClass, MainThreadOnly, define_class, msg_send};
use objc2_foundation::{MainThreadMarker, NSArray, NSError, NSObjectProtocol, NSString, NSUUID};
use objc2_web_kit::{
    WKContentRuleList, WKContentRuleListStore, WKContentWorld, WKScriptMessage,
    WKScriptMessageHandler, WKUserContentController, WKUserScript, WKUserScriptInjectionTime,
    WKWebViewConfiguration, WKWebsiteDataStore,
};

const WORLD_NAME: &str = "quill";
/// inject.js posts to `window.webkit.messageHandlers.quill`.
const HANDLER_NAME: &str = "quill";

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
            // SAFETY: WebKit calls this on the main thread with a live message;
            // frameInfo, isMainFrame and body are plain getters on it.
            let (main_frame, body) = unsafe { (message.frameInfo().isMainFrame(), message.body()) };
            if !main_frame {
                return;
            }
            if let Ok(body) = body.downcast::<NSString>() {
                (this.ivars().on_message)(body.to_string());
            }
        }
    }
);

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

/// A configuration for one tab: the shared persistent data store, `script`
/// injected at document start into the main frame of the isolated world, and
/// `on_message` receiving what that script posts. Also returns the tab's
/// content controller, which carries its rule lists.
pub fn tab_configuration(
    data_store_id: [u8; 16],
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
        let store =
            WKWebsiteDataStore::dataStoreForIdentifier(&NSUUID::from_bytes(data_store_id), mtm);
        config.setWebsiteDataStore(&store);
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
