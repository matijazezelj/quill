//! WebKit pieces wry doesn't expose. All `unsafe` in quill lives here.
//!
//! Tabs run inject.js in a named content world with a message handler that
//! exists only in that world, so scripts on the page can neither call it nor
//! see or tamper with inject.js.

use objc2::rc::Retained;
use objc2::runtime::{NSObject, ProtocolObject};
use objc2::{DeclaredClass, MainThreadOnly, define_class, msg_send};
use objc2_foundation::{MainThreadMarker, NSObjectProtocol, NSString, NSUUID};
use objc2_web_kit::{
    WKContentWorld, WKScriptMessage, WKScriptMessageHandler, WKUserContentController, WKUserScript,
    WKUserScriptInjectionTime, WKWebViewConfiguration, WKWebsiteDataStore,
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

/// A configuration for one tab: the shared persistent data store, `script`
/// injected at document start into the main frame of the isolated world, and
/// `on_message` receiving what that script posts.
pub fn tab_configuration(
    data_store_id: [u8; 16],
    script: &str,
    on_message: impl Fn(String) + 'static,
) -> Retained<WKWebViewConfiguration> {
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
        config
    }
}
