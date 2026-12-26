//! WebAuthn for pages on Linux, until WebKitGTK has its own: the part that is
//! the same whatever holds the credentials.
//!
//! assets/webauthn.js gives pages `navigator.credentials.create()` and
//! `get()`; assets/webauthn-bridge.js, in quill's isolated world, passes what
//! they ask on together with the page's real origin. `prepare` decides whether
//! that origin may use the domain (RP ID) it names: nothing the page says
//! about where it is counts. src/security_key.rs then does the `Job`.

#![expect(dead_code, reason = "used by the authenticators that come next")]

use std::ffi::CString;

use gtk::glib;
use serde::Deserialize;
use serde_json::{Value, json};

pub const ES256: i64 = -7;
pub const EDDSA: i64 = -8;
const MAX_CREDENTIALS: usize = 64;
const MAX_CREDENTIAL_ID: usize = 1023;
const MAX_CHALLENGE: usize = 1024;
/// CTAP lets keys cut names here.
const MAX_NAME: usize = 64;

/// What the bridge sends.
#[derive(Debug, Deserialize)]
pub struct Request {
    pub id: String,
    /// `self.origin` as quill's own world sees it.
    pub origin: String,
    /// Written by the page: checked by `prepare`.
    pub ceremony: Value,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Need {
    Required,
    #[default]
    Preferred,
    Discouraged,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Asked {
    Create {
        challenge: String,
        rp_id: Option<String>,
        rp_name: String,
        user_id: String,
        user_name: String,
        user_display_name: String,
        algorithms: Vec<i64>,
        exclude: Vec<String>,
        resident: Need,
        uv: Need,
    },
    Get {
        challenge: String,
        rp_id: Option<String>,
        allow: Vec<String>,
        uv: Need,
    },
}

/// A checked request, ready for a key.
#[derive(Debug)]
pub struct Job {
    pub rp_id: String,
    pub client_data: String,
    pub uv: Need,
    pub kind: Kind,
}

#[derive(Debug)]
pub enum Kind {
    Create {
        rp_name: CString,
        user_id: Vec<u8>,
        user_name: CString,
        user_display_name: CString,
        algorithm: i64,
        exclude: Vec<Vec<u8>>,
        resident: Need,
    },
    Get {
        allow: Vec<Vec<u8>>,
    },
}

impl Job {
    pub fn creates(&self) -> bool {
        matches!(self.kind, Kind::Create { .. })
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

/// A step the thread reports.
#[derive(Debug)]
pub enum Progress {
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

pub fn base64url(bytes: &[u8]) -> String {
    glib::base64_encode(bytes)
        .trim_end_matches('=')
        .replace('+', "-")
        .replace('/', "_")
}

/// Strict: unpadded, and nothing outside the alphabet.
fn from_base64url(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut bits, mut held) = (0u32, 0);
    for c in text.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            _ => return None,
        };
        bits = bits << 6 | u32::from(v);
        held += 6;
        if held >= 8 {
            held -= 8;
            out.push((bits >> held) as u8);
            bits &= (1 << held) - 1;
        }
    }
    (held < 6 && bits == 0).then_some(out)
}

/// `text` without NULs, cut to what a key stores.
fn name(text: &str) -> CString {
    let mut text = text.replace('\0', "");
    while text.len() > MAX_NAME {
        text.pop();
    }
    CString::new(text).unwrap_or_default()
}

/// The domain `origin` may use credentials of: `asked`, when that's its own
/// host or a parent of it that isn't a public suffix. Only https origins, and
/// http://localhost for development, as browsers do.
fn rp_id(origin: &str, asked: Option<&str>) -> Result<String, Failure> {
    let denied = |why: &str| Failure::new("SecurityError", why);
    let url = url::Url::parse(origin).map_err(|_| denied("this page has no origin"))?;
    let Some(url::Host::Domain(host)) = url.host() else {
        return Err(denied("security keys need a domain, not an IP address"));
    };
    match url.scheme() {
        "https" => {}
        "http" if host == "localhost" => {}
        _ => return Err(denied("security keys need https")),
    }
    let Some(asked) = asked.filter(|a| *a != host) else {
        return Ok(host.to_string());
    };
    // From the host up to the domain asked for, by the system's Public Suffix
    // List: a suffix on the way (co.uk, github.io) is where the site ends.
    // Not soup::tld_get_base_domain: its binding reads freed memory.
    let mut domain = host;
    while !soup::tld_domain_is_public_suffix(domain) {
        if domain == asked {
            return Ok(asked.to_string());
        }
        let Some((_, parent)) = domain.split_once('.') else {
            break;
        };
        domain = parent;
    }
    Err(denied("this page asked for another site's credentials"))
}

/// Checks a request against the page it came from: `page_url` is what WebKit
/// says the tab shows, which has to agree with the origin the bridge saw.
pub fn prepare(request: &Request, page_url: &str) -> Result<Job, Failure> {
    let origin = &request.origin;
    let page = url::Url::parse(page_url).map(|u| u.origin().ascii_serialization());
    if page.as_ref() != Ok(origin) {
        return Err(Failure::new("SecurityError", "the page changed"));
    }
    let invalid = || Failure::new("TypeError", "the page sent an invalid request");
    let asked = Asked::deserialize(&request.ceremony).map_err(|_| invalid())?;
    let ids = |list: Vec<String>| -> Result<Vec<Vec<u8>>, Failure> {
        if list.len() > MAX_CREDENTIALS {
            return Err(invalid());
        }
        list.iter()
            .map(|id| {
                from_base64url(id)
                    .filter(|id| (1..=MAX_CREDENTIAL_ID).contains(&id.len()))
                    .ok_or_else(invalid)
            })
            .collect()
    };
    let (ceremony, challenge, asked_rp, uv, kind) = match asked {
        Asked::Create {
            challenge,
            rp_id,
            rp_name,
            user_id,
            user_name,
            user_display_name,
            algorithms,
            exclude,
            resident,
            uv,
        } => {
            let algorithm = if algorithms.is_empty() {
                ES256
            } else {
                *algorithms
                    .iter()
                    .find(|a| [ES256, EDDSA].contains(a))
                    .ok_or_else(|| {
                        Failure::new(
                            "NotSupportedError",
                            "no key type this site takes works here",
                        )
                    })?
            };
            let kind = Kind::Create {
                rp_name: name(&rp_name),
                user_id: from_base64url(&user_id)
                    .filter(|id| (1..=64).contains(&id.len()))
                    .ok_or_else(invalid)?,
                user_name: name(&user_name),
                user_display_name: name(&user_display_name),
                algorithm,
                exclude: ids(exclude)?,
                resident,
            };
            ("webauthn.create", challenge, rp_id, uv, kind)
        }
        Asked::Get {
            challenge,
            rp_id,
            allow,
            uv,
        } => {
            let kind = Kind::Get { allow: ids(allow)? };
            ("webauthn.get", challenge, rp_id, uv, kind)
        }
    };
    if from_base64url(&challenge).is_none_or(|c| c.is_empty() || c.len() > MAX_CHALLENGE) {
        return Err(invalid());
    }
    Ok(Job {
        rp_id: rp_id(origin, asked_rp.as_deref())?,
        // The order and spacing the spec's limited verification expects.
        client_data: format!(
            r#"{{"type":"{ceremony}","challenge":"{challenge}","origin":{},"crossOrigin":false}}"#,
            json!(origin)
        ),
        uv,
        kind,
    })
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

    fn request(origin: &str, ceremony: Value) -> Request {
        Request {
            id: "1".into(),
            origin: origin.into(),
            ceremony,
        }
    }

    fn get(rp_id: Option<&str>) -> Value {
        json!({ "type": "get", "challenge": "AAEC", "rp_id": rp_id, "allow": ["_-8"], "uv": "preferred" })
    }

    fn create() -> Value {
        json!({
            "type": "create", "challenge": "AAEC", "rp_id": null, "rp_name": "Ex\0ample",
            "user_id": "AQ", "user_name": "é".repeat(40), "user_display_name": "",
            "algorithms": [-257, -8, -7], "exclude": [], "resident": "discouraged", "uv": "required",
        })
    }

    #[test]
    fn base64url_both_ways() {
        for bytes in [&b""[..], b"\xff", b"\xff\xef", b"\xfb\xef\xbe\x00"] {
            assert_eq!(from_base64url(&base64url(bytes)).unwrap(), bytes);
        }
        for bad in ["A", "AB", "AA==", "+/", "A A"] {
            assert_eq!(from_base64url(bad), None, "{bad}");
        }
    }

    #[test]
    fn rp_ids_stay_within_the_site() {
        let ok = |origin, asked| rp_id(origin, asked).ok();
        let host = "https://login.example.co.uk";
        assert_eq!(ok(host, None).unwrap(), "login.example.co.uk");
        for asked in ["login.example.co.uk", "example.co.uk"] {
            assert_eq!(ok(host, Some(asked)).unwrap(), asked);
        }
        for asked in [
            "co.uk",
            "uk",
            "",
            ".",
            "ample.co.uk",
            ".example.co.uk",
            "other.co.uk",
            "x.login.example.co.uk",
            "EXAMPLE.co.uk",
            "example.co.uk.",
        ] {
            assert_eq!(ok(host, Some(asked)), None, "{asked}");
        }
        // Each user of a shared host is a site of their own.
        assert_eq!(ok("https://me.github.io", Some("github.io")), None);
        assert_eq!(ok("https://me.github.io", Some("io")), None);
        assert_eq!(
            ok("https://a.me.github.io", Some("me.github.io")).unwrap(),
            "me.github.io"
        );
        // amazonaws.com is no suffix itself, but one lies between it and the host.
        let bucket = "https://x.s3.amazonaws.com";
        assert_eq!(ok(bucket, Some("amazonaws.com")), None);
        assert_eq!(ok("https://localhost.evil.com", Some("localhost")), None);
        assert!(ok("https://example.com:8443", None).is_some());
        assert!(ok("http://localhost:8000", None).is_some());
        for origin in [
            "http://example.com",
            "https://127.0.0.1",
            "https://[::1]",
            "null",
            "about:blank",
            "file:///tmp/x",
        ] {
            assert_eq!(ok(origin, None), None, "{origin}");
        }
    }

    #[test]
    fn requests_need_the_page_shown() {
        let ask = |origin, url| prepare(&request(origin, get(None)), url).map(|j| j.rp_id);
        let page = "https://example.com/login?x=1";
        assert_eq!(ask("https://example.com", page).unwrap(), "example.com");
        for origin in [
            "https://evil.com",
            "http://example.com",
            "https://example.com:444",
            "null",
        ] {
            assert_eq!(ask(origin, page).unwrap_err().name, "SecurityError");
        }
        assert!(ask("null", "about:blank").is_err());
    }

    #[test]
    fn client_data_and_options() {
        let page = "https://example.com/";
        let job = prepare(&request("https://example.com", get(None)), page).unwrap();
        assert_eq!(
            job.client_data,
            r#"{"type":"webauthn.get","challenge":"AAEC","origin":"https://example.com","crossOrigin":false}"#
        );
        let job = prepare(&request("https://example.com", create()), page).unwrap();
        let Kind::Create {
            algorithm,
            rp_name,
            user_name,
            ..
        } = &job.kind
        else {
            panic!("not a Create");
        };
        assert_eq!(*algorithm, EDDSA);
        assert_eq!(rp_name.to_bytes(), b"Example");
        assert_eq!(user_name.to_str().unwrap(), "é".repeat(32));
        let bad = |field: &str, value: Value| {
            let mut ask = create();
            ask[field] = value;
            prepare(&request("https://example.com", ask), page)
                .unwrap_err()
                .name
        };
        assert_eq!(bad("algorithms", json!([-257])), "NotSupportedError");
        assert_eq!(bad("challenge", json!("\",\"x\":\"")), "TypeError");
        assert_eq!(bad("challenge", json!("")), "TypeError");
        assert_eq!(bad("user_id", json!("")), "TypeError");
        assert_eq!(bad("exclude", json!(vec!["AQ"; 65])), "TypeError");
        assert_eq!(bad("uv", json!("maybe")), "TypeError");
        assert_eq!(bad("rp_id", json!("com")), "SecurityError");
    }

    #[test]
    fn answers_check_the_page_first() {
        assert_eq!(
            reply_script("https://a.com", "\"1", Err("NotAllowedError"), true),
            r#"if (self.origin === "https://a.com") window.quillKeyReply?.("\"1", {"cancelled":true,"error":"NotAllowedError"})"#
        );
    }
}
