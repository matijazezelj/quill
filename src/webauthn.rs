//! WebAuthn for pages, as WebKitGTK has none and a WKWebView's only works with
//! an entitlement Apple rarely gives: what's the same for passkeys on a phone
//! (src/phone.rs) and USB security keys (src/security_key.rs).
//!
//! assets/webauthn.js gives pages `navigator.credentials.create()` and
//! `get()`; assets/webauthn-bridge.js, in quill's isolated world, passes what
//! they ask on together with the page's real origin. Nothing the page says
//! about where it is counts.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use serde::Deserialize;
use serde_json::{Value, json};

/// What the bridge sends.
#[derive(Debug, Clone, Deserialize)]
pub struct Request {
    pub id: String,
    /// `self.origin` as quill's own world sees it.
    pub origin: String,
    /// Written by the page: checked by `key_job::prepare`, or by the helper.
    pub ceremony: Value,
}

impl Request {
    /// Whether it says it makes a credential: only for wording prompts.
    pub fn creates(&self) -> bool {
        self.ceremony["type"] == "create"
    }
}

/// Why a request failed: a DOMException name for the page, and what the user
/// is told. The page never gets the second, which can say what's on the key.
#[derive(Debug, PartialEq)]
pub struct Failure {
    pub name: &'static str,
    pub message: String,
}

impl Failure {
    pub fn new(name: &'static str, message: impl Into<String>) -> Self {
        let message = message.into();
        Failure { name, message }
    }

    pub fn new_security(message: &str) -> Self {
        Failure::new("SecurityError", message)
    }

    pub fn refused(message: impl Into<String>) -> Self {
        Failure::new("NotAllowedError", message)
    }
}

/// One bit per square, row by row, in base64; 1 is black.
pub struct QrCode {
    pub size: usize,
    pub modules: String,
}

impl std::fmt::Debug for QrCode {
    /// Without the squares: they hold a one-time secret.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "QrCode({})", self.size)
    }
}

/// A step towards the answer.
#[derive(Debug)]
pub enum Progress {
    /// Shows a code for the phone; `site` is the domain whose passkeys it uses.
    Scan {
        site: String,
        code: QrCode,
    },
    Connecting,
    /// The phone is asking its owner.
    Approve,
    Insert,
    /// Several keys are plugged in: the one touched is used.
    Choose,
    Touch,
    Pin {
        wrong: bool,
        tries_left: Option<i32>,
    },
    /// Several accounts on the key fit; waits for `Answer::Account`.
    Accounts(Vec<String>),
    Done(Result<Value, Failure>),
}

pub enum Answer {
    Pin(String),
    Account(usize),
}

/// Checks that a request comes from the page the tab shows: `page_url` is what
/// WebKit says that is, which has to agree with the origin the bridge saw.
pub fn check_page(request: &Request, page_url: &str) -> Result<(), Failure> {
    let page = url::Url::parse(page_url).map(|u| u.origin().ascii_serialization());
    if page.as_ref() == Ok(&request.origin) {
        Ok(())
    } else {
        Err(Failure::new_security("the page changed"))
    }
}

/// Answers one message of the bridge, in the page that sent it and no other.
/// Dropped unused, it tells the bridge there's no answer.
pub type Reply = Box<dyn FnOnce(&str)>;

/// The requests of a tab's pages that wait for an answer, by origin and ID.
///
/// They're answered through the message itself, not by running a script: WebKit
/// counts a script quill runs as the user's doing, and the page's own code runs
/// as part of it.
#[derive(Clone, Default)]
pub struct Replies(Rc<RefCell<HashMap<(String, String), Reply>>>);

impl Replies {
    /// Keeps `reply` until the request in `message` is answered. False if the
    /// message isn't a request, or one with its ID is waiting already.
    pub fn keep(&self, message: &str, reply: Reply) -> bool {
        #[derive(Deserialize)]
        struct Head {
            cmd: String,
            id: String,
            origin: String,
        }
        let Ok(head) = serde_json::from_str::<Head>(message) else {
            return false;
        };
        let mut waiting = self.0.borrow_mut();
        let key = (head.origin, head.id);
        if head.cmd != "webauthn" || waiting.contains_key(&key) {
            return false;
        }
        waiting.insert(key, reply);
        true
    }

    /// Answers request `id` of a page of `origin`, if it still waits.
    pub fn answer(&self, origin: &str, id: &str, result: Result<Value, &str>) {
        let key = (origin.to_string(), id.to_string());
        let reply = self.0.borrow_mut().remove(&key);
        if let Some(reply) = reply {
            let result = match result {
                Ok(value) => json!({ "ok": value }),
                Err(name) => json!({ "error": name }),
            };
            reply(&result.to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_go_to_the_request_they_are_for() {
        let got = Rc::new(RefCell::new(Vec::new()));
        let replies = Replies::default();
        let ask = |origin: &str, id: &str| {
            let (name, got) = (format!("{origin} {id}"), got.clone());
            let message = json!({ "cmd": "webauthn", "origin": origin, "id": id, "ceremony": {} });
            let reply = move |text: &str| got.borrow_mut().push(format!("{name}: {text}"));
            replies.keep(&message.to_string(), Box::new(reply))
        };
        assert!(ask("https://a.com", "1") && ask("https://b.com", "1"));
        assert!(!ask("https://a.com", "1"), "its ID is taken");
        replies.answer("https://c.com", "1", Err("NotAllowedError"));
        replies.answer("https://a.com", "2", Err("NotAllowedError"));
        assert!(got.borrow().is_empty());
        replies.answer("https://b.com", "1", Err("NotAllowedError"));
        replies.answer("https://b.com", "1", Ok(json!(1)));
        replies.answer("https://a.com", "1", Ok(json!(1)));
        assert_eq!(
            *got.borrow(),
            [
                r#"https://b.com 1: {"error":"NotAllowedError"}"#,
                r#"https://a.com 1: {"ok":1}"#
            ]
        );
        for other in [
            "",
            "{}",
            r#"{"cmd":"yank","origin":"https://a.com","id":"3"}"#,
        ] {
            assert!(!replies.keep(other, Box::new(|_| ())), "{other}");
        }
    }
}
