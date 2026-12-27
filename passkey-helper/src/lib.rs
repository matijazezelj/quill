//! Lets quill use a passkey on a phone. quill starts one process per request,
//! writes the request to stdin as one line of JSON, and reads events from
//! stdout, also one JSON object per line. Closing stdin cancels.
//!
//! `request` decides whether the site may ask for what it asks, `ctap` turns
//! that into the phone's language and checks the answer, and `phone` does the
//! talking, through `pxp`.
//!
//! `pxp` logs tunnel addresses and handshake bytes through `tracing`, so
//! Cargo.toml compiles all of that out.

#[cfg(target_os = "macos")]
mod bluetooth;
pub mod ctap;
pub mod phone;
pub mod request;

use serde_json::{Value, json};

/// Why a request failed: a DOMException name, which is all the page gets, and
/// one of a fixed set of reasons, for the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Failure {
    pub error: &'static str,
    pub reason: &'static str,
}

impl Failure {
    pub const INVALID: Self = Self::new("TypeError", "invalid");
    pub const SITE: Self = Self::new("SecurityError", "site");
    pub const UNSUPPORTED: Self = Self::new("NotSupportedError", "unsupported");
    pub const REGISTERED: Self = Self::new("InvalidStateError", "registered");
    pub const DECLINED: Self = Self::new("NotAllowedError", "declined");
    pub const NO_PASSKEY: Self = Self::new("NotAllowedError", "no_passkey");
    pub const TIMEOUT: Self = Self::new("NotAllowedError", "timeout");
    pub const CANCELLED: Self = Self::new("NotAllowedError", "cancelled");
    pub const BLUETOOTH: Self = Self::new("NotAllowedError", "bluetooth");
    pub const NETWORK: Self = Self::new("NotAllowedError", "network");
    /// The phone went away, or said something that makes no sense.
    pub const PHONE: Self = Self::new("NotAllowedError", "phone");

    const fn new(error: &'static str, reason: &'static str) -> Self {
        Self { error, reason }
    }
}

/// What quill is told.
#[derive(Debug, PartialEq)]
pub enum Event {
    /// The code to show: `modules` is one bit per square, row by row, the first
    /// in the highest bit, 1 for black. The white border is quill's to add.
    /// It holds a one-time secret, so it must not be logged.
    Qr {
        /// The domain whose passkeys the page may use.
        site: String,
        size: usize,
        modules: String,
    },
    /// The phone scanned the code and is nearby.
    Connecting,
    /// The phone is asking its owner.
    Approve,
    Done(Value),
    Failed(Failure),
}

impl Event {
    pub fn to_json(&self) -> Value {
        match self {
            Event::Qr {
                site,
                size,
                modules,
            } => {
                json!({ "event": "qr", "site": site, "size": size, "modules": modules })
            }
            Event::Connecting => json!({ "event": "connecting" }),
            Event::Approve => json!({ "event": "approve" }),
            Event::Done(response) => json!({ "event": "done", "response": response }),
            Event::Failed(f) => json!({ "event": "failed", "error": f.error, "reason": f.reason }),
        }
    }
}
