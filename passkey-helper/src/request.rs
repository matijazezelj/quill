//! Checks what a page asks for against the origin quill says it has.

use base64::Engine as _;
use base64::prelude::BASE64_URL_SAFE_NO_PAD;
use publicsuffix::{List, Psl as _};
use serde::Deserialize;
use serde_json::Value;

use crate::Failure;

/// The version of the pipe's format. quill and this program ship together.
pub const VERSION: u64 = 1;
/// The longest request line.
pub const MAX_REQUEST: usize = 64 * 1024;
const MAX_CREDENTIALS: usize = 64;
const MAX_CREDENTIAL_ID: usize = 1023;
const MAX_CHALLENGE: usize = 1024;
pub const ES256: i64 = -7;
pub const EDDSA: i64 = -8;

/// Built in, so it can't be missing or replaced.
static PUBLIC_SUFFIXES: &str = include_str!("../public_suffix_list.dat");

pub fn base64url(bytes: &[u8]) -> String {
    BASE64_URL_SAFE_NO_PAD.encode(bytes)
}

fn from_base64url(text: &str) -> Result<Vec<u8>, Failure> {
    BASE64_URL_SAFE_NO_PAD
        .decode(text)
        .map_err(|_| Failure::INVALID)
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Need {
    Required,
    Preferred,
    Discouraged,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Line {
    v: u64,
    /// Where the page is from, as quill knows it.
    origin: String,
    /// Written by the page, in assets/webauthn.js.
    ceremony: Value,
}

#[derive(Deserialize)]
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

/// A checked request.
#[derive(Debug)]
pub struct Request {
    pub rp_id: String,
    pub client_data: String,
    pub uv: Need,
    pub kind: Kind,
}

#[derive(Debug)]
pub enum Kind {
    Create {
        rp_name: String,
        user_id: Vec<u8>,
        user_name: String,
        user_display_name: String,
        /// In the site's order of preference; never empty.
        algorithms: Vec<i64>,
        exclude: Vec<Vec<u8>>,
        resident: Need,
    },
    Get {
        allow: Vec<Vec<u8>>,
    },
}

impl Request {
    pub fn parse(line: &[u8]) -> Result<Self, Failure> {
        let line: Line = serde_json::from_slice(line).map_err(|_| Failure::INVALID)?;
        if line.v != VERSION {
            return Err(Failure::INVALID);
        }
        let asked = Asked::deserialize(line.ceremony).map_err(|_| Failure::INVALID)?;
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
                let user_id = from_base64url(&user_id)?;
                if !(1..=64).contains(&user_id.len()) {
                    return Err(Failure::INVALID);
                }
                let kind = Kind::Create {
                    rp_name,
                    user_id,
                    user_name,
                    user_display_name,
                    algorithms: supported(algorithms)?,
                    exclude: credential_ids(exclude)?,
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
                let allow = credential_ids(allow)?;
                ("webauthn.get", challenge, rp_id, uv, Kind::Get { allow })
            }
        };
        if !(1..=MAX_CHALLENGE).contains(&from_base64url(&challenge)?.len()) {
            return Err(Failure::INVALID);
        }
        let rp_id = rp_id(&line.origin, asked_rp.as_deref())?;
        // Sites may compare this as text, so the order and spacing are the
        // spec's (json! would sort the keys). The challenge is plain base64url.
        let client_data = format!(
            r#"{{"type":"{ceremony}","challenge":"{challenge}","origin":{},"crossOrigin":false}}"#,
            Value::from(line.origin)
        );
        Ok(Self {
            rp_id,
            client_data,
            uv,
            kind,
        })
    }
}

/// The key types of `asked` whose public keys can be handed to the page. A site
/// that names none gets the most common one.
fn supported(mut asked: Vec<i64>) -> Result<Vec<i64>, Failure> {
    if asked.is_empty() {
        return Ok(vec![ES256]);
    }
    asked.retain(|a| [ES256, EDDSA].contains(a));
    asked.dedup();
    asked.truncate(8);
    if asked.is_empty() {
        return Err(Failure::UNSUPPORTED);
    }
    Ok(asked)
}

fn credential_ids(list: Vec<String>) -> Result<Vec<Vec<u8>>, Failure> {
    if list.len() > MAX_CREDENTIALS {
        return Err(Failure::INVALID);
    }
    list.iter()
        .map(|id| {
            let id = from_base64url(id)?;
            if (1..=MAX_CREDENTIAL_ID).contains(&id.len()) {
                Ok(id)
            } else {
                Err(Failure::INVALID)
            }
        })
        .collect()
}

/// The domain a page of `origin` may use passkeys of: `asked`, when that's its
/// own host or a parent of it that isn't a public suffix. Only https origins,
/// and http://localhost for development, as browsers do.
fn rp_id(origin: &str, asked: Option<&str>) -> Result<String, Failure> {
    let url = url::Url::parse(origin).map_err(|_| Failure::SITE)?;
    if url.origin().ascii_serialization() != origin {
        return Err(Failure::SITE);
    }
    let Some(url::Host::Domain(host)) = url.host() else {
        return Err(Failure::SITE);
    };
    match url.scheme() {
        "https" => {}
        "http" if host == "localhost" => {}
        _ => return Err(Failure::SITE),
    }
    let Some(asked) = asked.filter(|a| *a != host) else {
        return Ok(host.to_string());
    };
    // `asked` has to be a whole-label parent of the host...
    if asked.is_empty()
        || !host
            .strip_suffix(asked)
            .is_some_and(|rest| rest.ends_with('.'))
    {
        return Err(Failure::SITE);
    }
    // ...and at least the registrable domain: a public suffix and one label.
    let list: List = PUBLIC_SUFFIXES.parse().map_err(|_| Failure::SITE)?;
    let site = list.domain(host.as_bytes()).ok_or(Failure::SITE)?;
    if asked.len() < site.as_bytes().len() {
        return Err(Failure::SITE);
    }
    Ok(asked.to_string())
}

#[cfg(test)]
pub mod tests {
    use serde_json::json;

    use super::*;

    pub fn create() -> Value {
        json!({
            "type": "create", "challenge": "AAEC", "rp_id": null, "rp_name": "Example",
            "user_id": "AQ", "user_name": "ann", "user_display_name": "Ann",
            "algorithms": [-257, -7], "exclude": ["AQID"],
            "resident": "preferred", "uv": "preferred",
        })
    }

    pub fn get() -> Value {
        json!({ "type": "get", "challenge": "AAEC", "rp_id": null, "allow": [], "uv": "required" })
    }

    pub fn parse(origin: &str, ceremony: Value) -> Result<Request, Failure> {
        let line = json!({ "v": 1, "origin": origin, "ceremony": ceremony });
        Request::parse(line.to_string().as_bytes())
    }

    fn with(mut ceremony: Value, key: &str, value: Value) -> Value {
        ceremony[key] = value;
        ceremony
    }

    #[test]
    fn sites_only_get_their_own_passkeys() {
        for (origin, asked, ok) in [
            ("https://example.com", None, true),
            ("https://example.com", Some("example.com"), true),
            ("https://example.com:8443", Some("example.com"), true),
            ("https://login.example.com", Some("example.com"), true),
            ("https://a.b.example.co.uk", Some("example.co.uk"), true),
            ("https://a.b.example.co.uk", Some("b.example.co.uk"), true),
            ("http://localhost", None, true),
            ("http://localhost:8080", Some("localhost"), true),
            ("https://ann.github.io", Some("ann.github.io"), true),
            // Someone else's.
            ("https://login.example.com", Some(".example.com"), false),
            ("http://localhost.evil.com", Some("localhost"), false),
            ("https://example.com", Some("example.org"), false),
            ("https://example.com", Some("login.example.com"), false),
            ("https://badexample.com", Some("example.com"), false),
            ("https://example.com.evil.org", Some("example.com"), false),
            // Public suffixes, with a private one, a wildcard and an unlisted one.
            ("https://example.com", Some("com"), false),
            ("https://example.co.uk", Some("co.uk"), false),
            ("https://ann.github.io", Some("github.io"), false),
            ("https://ann.github.io", Some("io"), false),
            ("https://a.b.ck", Some("b.ck"), false),
            ("https://a.example.notatld", Some("notatld"), false),
            // In punycode, as WebKit reports it.
            ("https://a.xn--55qx5d.cn", Some("xn--55qx5d.cn"), false),
            // Not a domain at all.
            ("https://example.com", Some(""), false),
            ("https://example.com", Some(".com"), false),
            ("https://example.com", Some("EXAMPLE.com"), false),
            ("https://example.com", Some("example.com."), false),
            ("https://192.168.1.1", None, false),
            ("https://192.168.1.1", Some("1.1"), false),
            ("https://[::1]", None, false),
            // Not a secure origin, or not an origin.
            ("http://example.com", None, false),
            ("http://localhost.example.com", None, false),
            ("https://example.com/", None, false),
            ("https://user@example.com", None, false),
            ("https://EXAMPLE.com", None, false),
            ("file:///etc/passwd", None, false),
            ("null", None, false),
            ("", None, false),
        ] {
            let result = parse(origin, with(get(), "rp_id", json!(asked)));
            match result {
                Ok(r) => {
                    assert!(ok, "{origin} got {}", r.rp_id);
                    if let Some(asked) = asked {
                        assert_eq!(r.rp_id, asked);
                    }
                }
                Err(e) => {
                    assert!(!ok, "{origin} was refused {asked:?}");
                    assert_eq!(e, Failure::SITE);
                }
            }
        }
    }

    #[test]
    fn client_data_is_the_specs_text() {
        assert_eq!(
            parse("https://example.com", create()).unwrap().client_data,
            r#"{"type":"webauthn.create","challenge":"AAEC","origin":"https://example.com","crossOrigin":false}"#
        );
        assert_eq!(
            parse("http://localhost:80801", get()).unwrap_err(),
            Failure::SITE
        );
        assert_eq!(
            parse("http://localhost:8080", get()).unwrap().client_data,
            r#"{"type":"webauthn.get","challenge":"AAEC","origin":"http://localhost:8080","crossOrigin":false}"#
        );
    }

    #[test]
    fn the_page_cannot_name_its_origin() {
        let asked = with(get(), "origin", json!("https://bank.example"));
        let request = parse("https://evil.example", asked).unwrap();
        assert_eq!(request.rp_id, "evil.example");
        assert!(request.client_data.contains(r#""https://evil.example""#));
        assert!(!request.client_data.contains("bank"));
    }

    #[test]
    fn malformed_requests_are_refused() {
        let origin = "https://example.com";
        let long = |n: usize| json!(base64url(&vec![1; n]));
        for asked in [
            json!(null),
            json!({}),
            json!({ "type": "delete" }),
            with(get(), "challenge", json!("")),
            with(get(), "challenge", json!("AAEC=")),
            with(get(), "challenge", json!("A\"EC")),
            with(get(), "challenge", json!("AB")),
            with(get(), "challenge", long(1025)),
            with(get(), "allow", json!([""])),
            with(get(), "allow", json!([long(1024)])),
            with(get(), "allow", json!(vec!["AQ"; 65])),
            with(get(), "uv", json!("maybe")),
            with(create(), "user_id", json!("")),
            with(create(), "user_id", long(65)),
        ] {
            assert_eq!(parse(origin, asked).unwrap_err(), Failure::INVALID);
        }
        for line in [
            &b""[..],
            b"\xff",
            b"{}",
            br#"{"v":2,"origin":"https://example.com","ceremony":{}}"#,
        ] {
            assert_eq!(Request::parse(line).unwrap_err(), Failure::INVALID);
        }
        let newer = json!({ "v": 2, "origin": origin, "ceremony": get() }).to_string();
        assert_eq!(
            Request::parse(newer.as_bytes()).unwrap_err(),
            Failure::INVALID
        );
    }

    #[test]
    fn only_key_types_that_work_are_asked_for() {
        let algorithms = |list: Value| {
            let request = parse("https://example.com", with(create(), "algorithms", list))?;
            match request.kind {
                Kind::Create { algorithms, .. } => Ok(algorithms),
                Kind::Get { .. } => unreachable!(),
            }
        };
        assert_eq!(algorithms(json!([-257, -8, -7])), Ok(vec![EDDSA, ES256]));
        assert_eq!(algorithms(json!([])), Ok(vec![ES256]));
        assert_eq!(algorithms(json!([-257])), Err(Failure::UNSUPPORTED));
    }
}
