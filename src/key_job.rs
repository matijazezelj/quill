//! Decides what a USB security key is asked: `prepare` turns a page's request
//! into a `Job` for src/security_key.rs, if the page's origin may use the
//! domain (RP ID) it names. quill-passkey does the same for phones.

use std::ffi::CString;

use base64::Engine as _;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use serde::Deserialize;
use serde_json::json;

use crate::webauthn::{Failure, Request};

pub const ES256: i64 = -7;
pub const EDDSA: i64 = -8;
const MAX_CREDENTIALS: usize = 64;
const MAX_CREDENTIAL_ID: usize = 1023;
const MAX_CHALLENGE: usize = 1024;
/// CTAP lets keys cut names here.
const MAX_NAME: usize = 64;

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

pub fn base64url(bytes: &[u8]) -> String {
    BASE64_URL_SAFE_NO_PAD.encode(bytes)
}

/// Strict: unpadded, and nothing outside the alphabet.
fn from_base64url(text: &str) -> Option<Vec<u8>> {
    BASE64_URL_SAFE_NO_PAD.decode(text).ok()
}

/// `text` without NULs, cut to what a key stores.
fn name(text: &str) -> CString {
    let mut text = text.replace('\0', "");
    while text.len() > MAX_NAME {
        text.pop();
    }
    CString::new(text).unwrap_or_default()
}

/// Whether names directly under `domain` belong to different owners, by the list
/// quill-passkey uses. A top-level domain that isn't on it counts as a suffix.
fn is_public_suffix(domain: &str) -> bool {
    use publicsuffix::{List, Psl as _};
    static LIST: std::sync::LazyLock<Option<List>> = std::sync::LazyLock::new(|| {
        include_str!("../passkey-helper/public_suffix_list.dat")
            .parse()
            .ok()
    });
    // Without the list, nothing but a page's own host is allowed.
    LIST.as_ref().is_none_or(|list| {
        list.suffix(domain.as_bytes())
            .is_none_or(|suffix| suffix.as_bytes() == domain.as_bytes())
    })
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
    // Neither a trailing dot nor an empty label, which the list knows nothing of.
    if host.split('.').any(str::is_empty) {
        return Err(denied("security keys need a plain domain name"));
    }
    let Some(asked) = asked.filter(|a| *a != host) else {
        return Ok(host.to_string());
    };
    // From the host up to the domain asked for, by the Public Suffix
    // List: a suffix on the way (co.uk, github.io) is where the site ends.
    let mut domain = host;
    while !is_public_suffix(domain) {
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

/// Checks a request, whose origin `webauthn::check_page` has.
pub fn prepare(request: &Request) -> Result<Job, Failure> {
    let origin = &request.origin;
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

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    /// As quill does it: the page's address first.
    fn prepare(request: &Request, page_url: &str) -> Result<Job, Failure> {
        crate::webauthn::check_page(request, page_url)?;
        super::prepare(request)
    }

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
    fn rp_ids_need_a_known_suffix() {
        for (host, asked) in [
            ("evil.corp", "corp"),
            ("a.b.internal", "internal"),
            ("printer.home.arpa", "home.arpa"),
            ("evil.co.uk.", "co.uk."),
            ("evil.co.uk.", "co.uk"),
            ("www.example.com.", "example.com."),
            ("a..example.com", "example.com"),
        ] {
            assert!(
                rp_id(&format!("https://{host}"), Some(asked)).is_err(),
                "{host} {asked}"
            );
        }
        assert!(rp_id("https://example.com.", None).is_err());
        assert_eq!(rp_id("https://corp", None).ok().as_deref(), Some("corp"));
        assert_eq!(
            rp_id("https://a.b.internal", Some("b.internal"))
                .ok()
                .as_deref(),
            Some("b.internal")
        );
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
}
