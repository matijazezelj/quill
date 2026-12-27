//! WebAuthn for pages, as WebKitGTK has none and a WKWebView's only works with
//! an entitlement Apple rarely gives: what's the same for passkeys on a phone
//! (src/phone.rs) and USB security keys (src/security_key.rs, Linux only).
//!
//! assets/webauthn.js gives pages `navigator.credentials.create()` and
//! `get()`; assets/webauthn-bridge.js, in quill's isolated world, passes what
//! they ask on together with the page's real origin. Nothing the page says
//! about where it is counts.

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
    #[cfg(target_os = "linux")]
    Insert,
    /// Several keys are plugged in: the one touched is used.
    #[cfg(target_os = "linux")]
    Choose,
    #[cfg(target_os = "linux")]
    Touch,
    #[cfg(target_os = "linux")]
    Pin {
        wrong: bool,
        tries_left: Option<i32>,
    },
    /// Several accounts on the key fit; waits for `Answer::Account`.
    #[cfg(target_os = "linux")]
    Accounts(Vec<String>),
    Done(Result<Value, Failure>),
}

#[cfg(target_os = "linux")]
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

/// The script that answers request `id`, for quill's world: the bridge there
/// passes it on. It does nothing unless the tab still shows a page of `origin`,
/// so an answer can't reach a site the tab moved to in the meantime.
pub fn reply_script(
    origin: &str,
    id: &str,
    result: Result<Value, &str>,
    cancelled: bool,
) -> String {
    let reply = match result {
        Ok(value) => json!({ "ok": value }),
        Err(name) => json!({ "error": name, "cancelled": cancelled }),
    };
    format!(
        "if (self.origin === {}) window.quillKeyReply?.({}, {reply})",
        json!(origin),
        json!(id)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_check_the_page_first() {
        assert_eq!(
            reply_script("https://a.com", "\"1", Err("NotAllowedError"), true),
            r#"if (self.origin === "https://a.com") window.quillKeyReply?.("\"1", {"cancelled":true,"error":"NotAllowedError"})"#
        );
    }
}
