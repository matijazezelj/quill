//! Security keys (WebAuthn over USB) on Linux, until WebKitGTK has its own.
//!
//! assets/webauthn.js gives pages `navigator.credentials.create()` and
//! `get()`; assets/webauthn-bridge.js, in quill's isolated world, passes what
//! they ask on together with the page's real origin. `prepare` decides whether
//! that origin may use the domain (RP ID) it names: nothing the page says
//! about where it is counts. `start` then talks to the key through libfido2 on
//! a thread of its own, which reports each step and waits for PINs.
//!
//! All `unsafe` for libfido2 is in the `ffi`, `Device`, `Cred` and `Assertion`
//! parts below.

use std::ffi::{CStr, CString, c_int};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gtk::glib;
use serde::Deserialize;
use serde_json::{Value, json};

const ES256: i64 = -7;
const EDDSA: i64 = -8;
/// How long to wait for a key to be plugged in.
const INSERT_TIMEOUT: Duration = Duration::from_secs(60);
const INSERT_POLL: Duration = Duration::from_millis(300);
/// How long to wait for one of several keys to be touched.
const CHOOSE_TIMEOUT: Duration = Duration::from_secs(30);
const CHOOSE_POLL_MS: c_int = 50;
/// Longest wait on one exchange with the key, touch included. FIDO2 keys give
/// up on their own sooner.
const DEVICE_TIMEOUT_MS: c_int = 60_000;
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
enum Need {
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
    client_data: String,
    uv: Need,
    kind: Kind,
}

#[derive(Debug)]
enum Kind {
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
    fn new(name: &'static str, message: impl Into<String>) -> Self {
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

fn sha256(data: &[u8]) -> Vec<u8> {
    let mut sum = glib::Checksum::new(glib::ChecksumType::Sha256).expect("GLib has SHA-256");
    sum.update(data);
    sum.digest()
}

/// The bytes inside a CBOR byte string, which is how libfido2 gives
/// authenticator data in every version.
fn cbor_bytes(data: &[u8]) -> Option<&[u8]> {
    let (&first, rest) = data.split_first()?;
    let (len, body) = match first {
        0x40..=0x57 => (usize::from(first - 0x40), rest),
        0x58 => (usize::from(*rest.first()?), &rest[1..]),
        0x59 => (
            usize::from(u16::from_be_bytes([*rest.first()?, *rest.get(1)?])),
            &rest[2..],
        ),
        _ => return None,
    };
    (body.len() == len).then_some(body)
}

/// Where the authenticator's model ID is in the data for a new credential.
const AAGUID: std::ops::Range<usize> = 37..53;

/// An attestation object with no attestation: quill doesn't tell sites which
/// model of key this is, so that ID is zeroed too, as the spec has it.
fn attestation_object(auth_data: &[u8]) -> Vec<u8> {
    let mut out = b"\xa3\x63fmt\x64none\x67attStmt\xa0\x68authData\x59".to_vec();
    out.extend((auth_data.len() as u16).to_be_bytes());
    out.extend(auth_data);
    out
}

/// `getPublicKey()`: the key as a DER SubjectPublicKeyInfo.
fn public_key_der(algorithm: i64, key: &[u8]) -> Option<Vec<u8>> {
    let prefix: &[u8] = match (algorithm, key.len()) {
        (ES256, 64) => {
            b"\x30\x59\x30\x13\x06\x07\x2a\x86\x48\xce\x3d\x02\x01\x06\x08\x2a\x86\x48\xce\x3d\x03\x01\x07\x03\x42\x00\x04"
        }
        (EDDSA, 32) => b"\x30\x2a\x30\x05\x06\x03\x2b\x65\x70\x03\x21\x00",
        _ => return None,
    };
    Some([prefix, key].concat())
}

/// The part of libfido2's API used here, from its <fido.h>.
mod ffi {
    use std::ffi::{c_char, c_int, c_uchar};

    macro_rules! opaque {
        ($($name:ident),*) => {$(
            #[repr(C)]
            pub struct $name {
                _private: [u8; 0],
            }
        )*};
    }
    opaque!(Dev, DevInfo, Cred, Assert);

    pub const OK: c_int = 0;
    pub const ERR_CREDENTIAL_EXCLUDED: c_int = 0x19;
    pub const ERR_UNSUPPORTED_ALGORITHM: c_int = 0x26;
    pub const ERR_OPERATION_DENIED: c_int = 0x27;
    pub const ERR_KEY_STORE_FULL: c_int = 0x28;
    pub const ERR_UNSUPPORTED_OPTION: c_int = 0x2b;
    pub const ERR_NO_CREDENTIALS: c_int = 0x2e;
    pub const ERR_USER_ACTION_TIMEOUT: c_int = 0x2f;
    pub const ERR_PIN_INVALID: c_int = 0x31;
    pub const ERR_PIN_BLOCKED: c_int = 0x32;
    pub const ERR_PIN_AUTH_BLOCKED: c_int = 0x34;
    pub const ERR_PIN_REQUIRED: c_int = 0x36;
    pub const ERR_ACTION_TIMEOUT: c_int = 0x3a;
    pub const ERR_UV_BLOCKED: c_int = 0x3c;
    pub const ERR_UV_INVALID: c_int = 0x3f;
    pub const ERR_RX: c_int = -2;

    pub const OPT_TRUE: c_int = 2;

    #[link(name = "fido2")]
    unsafe extern "C" {
        pub fn fido_init(flags: c_int);
        pub fn fido_strerr(error: c_int) -> *const c_char;

        pub fn fido_dev_info_new(n: usize) -> *mut DevInfo;
        pub fn fido_dev_info_free(list: *mut *mut DevInfo, n: usize);
        pub fn fido_dev_info_manifest(list: *mut DevInfo, n: usize, found: *mut usize) -> c_int;
        pub fn fido_dev_info_ptr(list: *const DevInfo, i: usize) -> *const DevInfo;
        pub fn fido_dev_info_path(info: *const DevInfo) -> *const c_char;

        pub fn fido_dev_new() -> *mut Dev;
        pub fn fido_dev_free(dev: *mut *mut Dev);
        pub fn fido_dev_open(dev: *mut Dev, path: *const c_char) -> c_int;
        pub fn fido_dev_close(dev: *mut Dev) -> c_int;
        pub fn fido_dev_cancel(dev: *mut Dev) -> c_int;
        pub fn fido_dev_get_touch_begin(dev: *mut Dev) -> c_int;
        pub fn fido_dev_get_touch_status(dev: *mut Dev, touched: *mut c_int, ms: c_int) -> c_int;
        pub fn fido_dev_set_timeout(dev: *mut Dev, ms: c_int) -> c_int;
        pub fn fido_dev_is_fido2(dev: *const Dev) -> bool;
        pub fn fido_dev_has_pin(dev: *const Dev) -> bool;
        pub fn fido_dev_has_uv(dev: *const Dev) -> bool;
        pub fn fido_dev_get_retry_count(dev: *mut Dev, tries: *mut c_int) -> c_int;
        pub fn fido_dev_make_cred(dev: *mut Dev, cred: *mut Cred, pin: *const c_char) -> c_int;
        pub fn fido_dev_get_assert(dev: *mut Dev, a: *mut Assert, pin: *const c_char) -> c_int;

        pub fn fido_cred_new() -> *mut Cred;
        pub fn fido_cred_free(cred: *mut *mut Cred);
        pub fn fido_cred_set_type(cred: *mut Cred, algorithm: c_int) -> c_int;
        pub fn fido_cred_set_clientdata_hash(c: *mut Cred, p: *const c_uchar, n: usize) -> c_int;
        pub fn fido_cred_set_rp(c: *mut Cred, id: *const c_char, name: *const c_char) -> c_int;
        pub fn fido_cred_set_user(
            cred: *mut Cred,
            id: *const c_uchar,
            id_len: usize,
            name: *const c_char,
            display_name: *const c_char,
            icon: *const c_char,
        ) -> c_int;
        pub fn fido_cred_set_rk(cred: *mut Cred, option: c_int) -> c_int;
        pub fn fido_cred_set_uv(cred: *mut Cred, option: c_int) -> c_int;
        pub fn fido_cred_exclude(cred: *mut Cred, id: *const c_uchar, n: usize) -> c_int;
        pub fn fido_cred_authdata_ptr(cred: *const Cred) -> *const c_uchar;
        pub fn fido_cred_authdata_len(cred: *const Cred) -> usize;
        pub fn fido_cred_id_ptr(cred: *const Cred) -> *const c_uchar;
        pub fn fido_cred_id_len(cred: *const Cred) -> usize;
        pub fn fido_cred_pubkey_ptr(cred: *const Cred) -> *const c_uchar;
        pub fn fido_cred_pubkey_len(cred: *const Cred) -> usize;

        pub fn fido_assert_new() -> *mut Assert;
        pub fn fido_assert_free(a: *mut *mut Assert);
        pub fn fido_assert_set_rp(a: *mut Assert, id: *const c_char) -> c_int;
        pub fn fido_assert_set_clientdata_hash(
            a: *mut Assert,
            p: *const c_uchar,
            n: usize,
        ) -> c_int;
        pub fn fido_assert_set_uv(a: *mut Assert, option: c_int) -> c_int;
        pub fn fido_assert_allow_cred(a: *mut Assert, id: *const c_uchar, n: usize) -> c_int;
        pub fn fido_assert_count(a: *const Assert) -> usize;
        pub fn fido_assert_authdata_ptr(a: *const Assert, i: usize) -> *const c_uchar;
        pub fn fido_assert_authdata_len(a: *const Assert, i: usize) -> usize;
        pub fn fido_assert_sig_ptr(a: *const Assert, i: usize) -> *const c_uchar;
        pub fn fido_assert_sig_len(a: *const Assert, i: usize) -> usize;
        pub fn fido_assert_id_ptr(a: *const Assert, i: usize) -> *const c_uchar;
        pub fn fido_assert_id_len(a: *const Assert, i: usize) -> usize;
        pub fn fido_assert_user_id_ptr(a: *const Assert, i: usize) -> *const c_uchar;
        pub fn fido_assert_user_id_len(a: *const Assert, i: usize) -> usize;
        pub fn fido_assert_user_name(a: *const Assert, i: usize) -> *const c_char;
        pub fn fido_assert_user_display_name(a: *const Assert, i: usize) -> *const c_char;
    }
}

/// A libfido2 error as the user gets it.
fn failure(code: c_int) -> Failure {
    match code {
        ffi::ERR_CREDENTIAL_EXCLUDED => {
            Failure::new("InvalidStateError", "this key is already registered here")
        }
        ffi::ERR_UNSUPPORTED_ALGORITHM => Failure::new(
            "NotSupportedError",
            "this key can't make the kind of key asked for",
        ),
        ffi::ERR_NO_CREDENTIALS => Failure::refused("this key isn't registered here"),
        ffi::ERR_KEY_STORE_FULL => Failure::refused("no room for another passkey on this key"),
        ffi::ERR_UNSUPPORTED_OPTION => Failure::refused("this key can't do what the site needs"),
        ffi::ERR_PIN_BLOCKED => {
            Failure::refused("this key's PIN is blocked after too many wrong tries")
        }
        ffi::ERR_PIN_AUTH_BLOCKED => {
            Failure::refused("too many wrong PINs: unplug the key, plug it in and try again")
        }
        ffi::ERR_USER_ACTION_TIMEOUT | ffi::ERR_ACTION_TIMEOUT => {
            Failure::refused("the key wasn't touched in time")
        }
        ffi::ERR_OPERATION_DENIED => Failure::refused("the key refused"),
        ffi::ERR_RX => Failure::refused("the key stopped answering"),
        _ => {
            // SAFETY: fido_strerr returns a static string for any code.
            let text = unsafe { CStr::from_ptr(ffi::fido_strerr(code)) };
            Failure::refused(format!("security key error {}", text.to_string_lossy()))
        }
    }
}

fn check(code: c_int) -> Result<(), c_int> {
    if code == ffi::OK { Ok(()) } else { Err(code) }
}

/// # Safety
/// `ptr` is null or points to `len` bytes that outlive the call.
unsafe fn copy(ptr: *const u8, len: usize) -> Vec<u8> {
    if ptr.is_null() {
        return Vec::new();
    }
    // SAFETY: the caller's promise.
    unsafe { std::slice::from_raw_parts(ptr, len) }.to_vec()
}

struct OpenDev(*mut ffi::Dev);
// SAFETY: only used under `Stop::open`'s lock, to cancel; libfido2 keeps no
// thread-local state about a device.
unsafe impl Send for OpenDev {}

/// Ends a request from another thread.
#[derive(Default)]
pub struct Stop {
    stopped: AtomicBool,
    /// The key in use, from after it's opened until just before it's closed.
    open: Mutex<Option<OpenDev>>,
}

impl Stop {
    fn stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    /// Tells the key to stop waiting for a touch, again until the thread has
    /// let go of it: a single cancel sent just before the wait starts is lost.
    fn stop(self: Arc<Self>) {
        self.stopped.store(true, Ordering::SeqCst);
        std::thread::spawn(move || {
            loop {
                match &*self.open.lock().unwrap() {
                    // SAFETY: the device is freed only after being taken out
                    // under this lock. A cancel is one write on the device's
                    // file, made while the other thread waits reading it.
                    Some(dev) => unsafe { ffi::fido_dev_cancel(dev.0) },
                    None => return,
                };
                std::thread::sleep(Duration::from_millis(200));
            }
        });
    }
}

struct Device {
    dev: *mut ffi::Dev,
    stop: Arc<Stop>,
}

impl Device {
    /// Paths of the keys plugged in.
    fn list() -> Vec<CString> {
        const MAX: usize = 16;
        // SAFETY: the list is made, read within `found`, and freed here.
        unsafe {
            let mut list = ffi::fido_dev_info_new(MAX);
            if list.is_null() {
                return Vec::new();
            }
            let mut found = 0;
            let mut paths = Vec::new();
            if ffi::fido_dev_info_manifest(list, MAX, &mut found) == ffi::OK {
                for i in 0..found.min(MAX) {
                    let path = ffi::fido_dev_info_path(ffi::fido_dev_info_ptr(list, i));
                    if !path.is_null() {
                        paths.push(CStr::from_ptr(path).to_owned());
                    }
                }
            }
            ffi::fido_dev_info_free(&mut list, MAX);
            paths
        }
    }

    fn open(path: &CStr, stop: &Arc<Stop>) -> Result<Device, c_int> {
        // SAFETY: `dev` is freed on failure, and by `Drop` otherwise.
        unsafe {
            let mut dev = ffi::fido_dev_new();
            assert!(!dev.is_null(), "out of memory");
            let opened = check(ffi::fido_dev_open(dev, path.as_ptr()));
            if let Err(e) = opened {
                ffi::fido_dev_free(&mut dev);
                return Err(e);
            }
            ffi::fido_dev_set_timeout(dev, DEVICE_TIMEOUT_MS);
            Ok(Device {
                dev,
                stop: stop.clone(),
            })
        }
    }

    /// Lets `Stop` interrupt what this key does from here on.
    fn interruptible(self) -> Device {
        *self.stop.open.lock().unwrap() = Some(OpenDev(self.dev));
        self
    }

    fn tries_left(&self) -> Option<i32> {
        let mut tries = 0;
        // SAFETY: an open device and a valid out pointer.
        let ok = unsafe { ffi::fido_dev_get_retry_count(self.dev, &mut tries) } == ffi::OK;
        ok.then_some(tries)
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        let mut open = self.stop.open.lock().unwrap();
        if open.as_ref().is_some_and(|d| d.0 == self.dev) {
            open.take();
        }
        drop(open);
        // SAFETY: nobody else has the pointer once it's out of `stop`.
        unsafe {
            ffi::fido_dev_close(self.dev);
            ffi::fido_dev_free(&mut self.dev);
        }
    }
}

struct Cred(*mut ffi::Cred);

impl Drop for Cred {
    fn drop(&mut self) {
        // SAFETY: made by fido_cred_new, freed once.
        unsafe { ffi::fido_cred_free(&mut self.0) }
    }
}

struct Assertion(*mut ffi::Assert);

impl Drop for Assertion {
    fn drop(&mut self) {
        // SAFETY: made by fido_assert_new, freed once.
        unsafe { ffi::fido_assert_free(&mut self.0) }
    }
}

/// How one try with the key is made.
struct Try<'a> {
    pin: Option<&'a CStr>,
    /// Verify the user on the key itself (a fingerprint reader).
    built_in_uv: bool,
    resident: bool,
}

impl Try<'_> {
    fn pin_ptr(&self) -> *const std::ffi::c_char {
        self.pin.map_or(std::ptr::null(), CStr::as_ptr)
    }
}

fn register(dev: &Device, job: &Job, rp: &CStr, how: &Try) -> Result<Cred, c_int> {
    let Kind::Create {
        rp_name,
        user_id,
        user_name,
        user_display_name,
        algorithm,
        exclude,
        ..
    } = &job.kind
    else {
        unreachable!("a Get job is never registered");
    };
    let hash = sha256(job.client_data.as_bytes());
    // SAFETY: every pointer is to data that outlives its call; libfido2 copies it.
    unsafe {
        let cred = Cred(ffi::fido_cred_new());
        assert!(!cred.0.is_null(), "out of memory");
        let c = cred.0;
        check(ffi::fido_cred_set_type(c, *algorithm as c_int))?;
        check(ffi::fido_cred_set_clientdata_hash(
            c,
            hash.as_ptr(),
            hash.len(),
        ))?;
        check(ffi::fido_cred_set_rp(c, rp.as_ptr(), rp_name.as_ptr()))?;
        check(ffi::fido_cred_set_user(
            c,
            user_id.as_ptr(),
            user_id.len(),
            user_name.as_ptr(),
            user_display_name.as_ptr(),
            std::ptr::null(),
        ))?;
        for id in exclude {
            check(ffi::fido_cred_exclude(c, id.as_ptr(), id.len()))?;
        }
        if how.resident {
            check(ffi::fido_cred_set_rk(c, ffi::OPT_TRUE))?;
        }
        if how.built_in_uv {
            check(ffi::fido_cred_set_uv(c, ffi::OPT_TRUE))?;
        }
        check(ffi::fido_dev_make_cred(dev.dev, c, how.pin_ptr()))?;
        Ok(cred)
    }
}

fn sign(dev: &Device, job: &Job, rp: &CStr, how: &Try) -> Result<Assertion, c_int> {
    let Kind::Get { allow } = &job.kind else {
        unreachable!("a Create job is never signed");
    };
    let hash = sha256(job.client_data.as_bytes());
    // SAFETY: as in `register`.
    unsafe {
        let assertion = Assertion(ffi::fido_assert_new());
        assert!(!assertion.0.is_null(), "out of memory");
        let a = assertion.0;
        check(ffi::fido_assert_set_rp(a, rp.as_ptr()))?;
        check(ffi::fido_assert_set_clientdata_hash(
            a,
            hash.as_ptr(),
            hash.len(),
        ))?;
        for id in allow {
            check(ffi::fido_assert_allow_cred(a, id.as_ptr(), id.len()))?;
        }
        if how.built_in_uv {
            check(ffi::fido_assert_set_uv(a, ffi::OPT_TRUE))?;
        }
        check(ffi::fido_dev_get_assert(dev.dev, a, how.pin_ptr()))?;
        Ok(assertion)
    }
}

/// What `create()` resolves to, for assets/webauthn.js to dress up.
fn registered(cred: &Cred, job: &Job, resident: bool) -> Option<Value> {
    let Kind::Create { algorithm, .. } = job.kind else {
        return None;
    };
    // SAFETY: the pointers are into `cred`, which outlives the copies.
    let (raw, id, key) = unsafe {
        let c = cred.0;
        (
            copy(
                ffi::fido_cred_authdata_ptr(c),
                ffi::fido_cred_authdata_len(c),
            ),
            copy(ffi::fido_cred_id_ptr(c), ffi::fido_cred_id_len(c)),
            copy(ffi::fido_cred_pubkey_ptr(c), ffi::fido_cred_pubkey_len(c)),
        )
    };
    let mut auth_data = cbor_bytes(&raw)?.to_vec();
    auth_data.get_mut(AAGUID)?.fill(0);
    Some(json!({
        "id": base64url(&id),
        "clientDataJSON": base64url(job.client_data.as_bytes()),
        "attestationObject": base64url(&attestation_object(&auth_data)),
        "authenticatorData": base64url(&auth_data),
        "publicKey": public_key_der(algorithm, &key).map(|k| base64url(&k)),
        "publicKeyAlgorithm": algorithm,
        "resident": resident,
    }))
}

/// What `get()` resolves to, for the account at `i`.
fn signed(assertion: &Assertion, i: usize, job: &Job) -> Option<Value> {
    let Kind::Get { allow } = &job.kind else {
        return None;
    };
    let a = assertion.0;
    // SAFETY: the pointers are into `assertion`, which outlives the copies;
    // `i` is below fido_assert_count.
    let (raw, signature, mut id, user) = unsafe {
        (
            copy(
                ffi::fido_assert_authdata_ptr(a, i),
                ffi::fido_assert_authdata_len(a, i),
            ),
            copy(
                ffi::fido_assert_sig_ptr(a, i),
                ffi::fido_assert_sig_len(a, i),
            ),
            copy(ffi::fido_assert_id_ptr(a, i), ffi::fido_assert_id_len(a, i)),
            copy(
                ffi::fido_assert_user_id_ptr(a, i),
                ffi::fido_assert_user_id_len(a, i),
            ),
        )
    };
    // A key may leave the ID out when only one was allowed.
    if id.is_empty() && allow.len() == 1 {
        id.clone_from(&allow[0]);
    }
    if id.is_empty() {
        return None;
    }
    Some(json!({
        "id": base64url(&id),
        "clientDataJSON": base64url(job.client_data.as_bytes()),
        "authenticatorData": base64url(cbor_bytes(&raw)?),
        "signature": base64url(&signature),
        "userHandle": (!user.is_empty()).then(|| base64url(&user)),
    }))
}

fn account_names(assertion: &Assertion) -> Vec<String> {
    // SAFETY: strings are null or live as long as `assertion`.
    let text = |ptr: *const std::ffi::c_char| unsafe {
        (!ptr.is_null()).then(|| CStr::from_ptr(ptr).to_string_lossy().into_owned())
    };
    let a = assertion.0;
    // SAFETY: `i` stays below the count.
    (0..unsafe { ffi::fido_assert_count(a) })
        .map(|i| unsafe {
            text(ffi::fido_assert_user_name(a, i))
                .filter(|n| !n.is_empty())
                .or_else(|| text(ffi::fido_assert_user_display_name(a, i)))
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| format!("account {}", i + 1))
        })
        .collect()
}

/// The thread's side of a request.
struct Worker<F: Fn(Progress)> {
    report: F,
    answers: Receiver<Answer>,
    stop: Arc<Stop>,
}

impl<F: Fn(Progress)> Worker<F> {
    fn wait_for_key(&self) -> Result<Device, Failure> {
        let since = Instant::now();
        let mut said = false;
        loop {
            if self.stop.stopped() {
                return Err(Failure::refused("cancelled"));
            }
            let keys = Device::list();
            if !keys.is_empty() {
                let mut open: Vec<Device> = keys
                    .iter()
                    .filter_map(|path| Device::open(path, &self.stop).ok())
                    .collect();
                return match open.len() {
                    0 => Err(Failure::refused("cannot open the security key")),
                    1 => Ok(open.remove(0).interruptible()),
                    _ => self.choose(open),
                };
            }
            if since.elapsed() > INSERT_TIMEOUT {
                return Err(Failure::refused("no security key found"));
            }
            if !said {
                said = true;
                (self.report)(Progress::Insert);
            }
            std::thread::sleep(INSERT_POLL);
        }
    }

    /// Makes every key blink and returns the one that's touched.
    fn choose(&self, mut keys: Vec<Device>) -> Result<Device, Failure> {
        (self.report)(Progress::Choose);
        // SAFETY: open devices, each used on this thread only.
        keys.retain(|key| unsafe { ffi::fido_dev_get_touch_begin(key.dev) } == ffi::OK);
        let since = Instant::now();
        let mut chosen = None;
        while chosen.is_none()
            && !keys.is_empty()
            && !self.stop.stopped()
            && since.elapsed() < CHOOSE_TIMEOUT
        {
            let mut i = 0;
            while i < keys.len() && chosen.is_none() {
                let mut touched = 0;
                // SAFETY: as above, with a valid out pointer.
                let code = unsafe {
                    ffi::fido_dev_get_touch_status(keys[i].dev, &mut touched, CHOOSE_POLL_MS)
                };
                if code != ffi::OK {
                    // Unplugged, or it gave up waiting.
                    keys.remove(i);
                } else if touched != 0 {
                    chosen = Some(keys.remove(i));
                } else {
                    i += 1;
                }
            }
        }
        for key in &keys {
            // SAFETY: as above.
            unsafe { ffi::fido_dev_cancel(key.dev) };
        }
        match chosen {
            _ if self.stop.stopped() => Err(Failure::refused("cancelled")),
            Some(key) => Ok(key.interruptible()),
            None => Err(failure(ffi::ERR_ACTION_TIMEOUT)),
        }
    }

    fn ask_pin(&self, wrong: bool, tries_left: Option<i32>) -> Result<CString, Failure> {
        (self.report)(Progress::Pin { wrong, tries_left });
        match self.answers.recv() {
            Ok(Answer::Pin(pin)) => {
                CString::new(pin).map_err(|_| Failure::refused("that can't be a PIN"))
            }
            // The sender is gone: cancelled.
            _ => Err(Failure::refused("cancelled")),
        }
    }

    fn run(&self, job: &Job) -> Result<Value, Failure> {
        // SAFETY: called before any other libfido2 function on this thread.
        unsafe { ffi::fido_init(0) };
        let rp = CString::new(job.rp_id.as_str()).map_err(|_| Failure::refused("bad domain"))?;
        let dev = self.wait_for_key()?;
        // SAFETY: an open device.
        let (fido2, has_pin, has_uv) = unsafe {
            (
                ffi::fido_dev_is_fido2(dev.dev),
                ffi::fido_dev_has_pin(dev.dev),
                ffi::fido_dev_has_uv(dev.dev),
            )
        };
        if job.uv == Need::Required && !has_pin && !has_uv {
            return Err(Failure::refused(
                "this site needs a key with a PIN, and this one has none set",
            ));
        }
        let (resident, stored) = match &job.kind {
            Kind::Create { resident, .. } => {
                let resident = match resident {
                    Need::Required => true,
                    Need::Preferred => fido2 && (has_pin || has_uv),
                    Need::Discouraged => false,
                };
                (resident, resident)
            }
            // With no credentials named, only the ones stored on the key fit.
            Kind::Get { allow } => (false, allow.is_empty()),
        };
        let verify = job.uv != Need::Discouraged || stored;
        let mut built_in_uv = verify && has_uv;
        let mut pin = None;
        if verify && has_pin && !built_in_uv {
            pin = Some(self.ask_pin(false, None)?);
        }
        loop {
            if self.stop.stopped() {
                return Err(Failure::refused("cancelled"));
            }
            (self.report)(Progress::Touch);
            let how = Try {
                pin: pin.as_deref(),
                built_in_uv,
                resident,
            };
            let result = if job.creates() {
                register(&dev, job, &rp, &how).map(|cred| registered(&cred, job, resident))
            } else {
                match sign(&dev, job, &rp, &how) {
                    Ok(assertion) => Ok(signed(&assertion, self.account(&assertion)?, job)),
                    Err(e) => Err(e),
                }
            };
            match result {
                Ok(Some(value)) => return Ok(value),
                Ok(None) => return Err(Failure::refused("the key's answer makes no sense")),
                Err(_) if self.stop.stopped() => return Err(Failure::refused("cancelled")),
                Err(ffi::ERR_PIN_INVALID) => match dev.tries_left() {
                    Some(0) => return Err(failure(ffi::ERR_PIN_BLOCKED)),
                    left => pin = Some(self.ask_pin(true, left)?),
                },
                // Some keys want their PIN even when the site doesn't.
                Err(ffi::ERR_PIN_REQUIRED | ffi::ERR_UV_INVALID | ffi::ERR_UV_BLOCKED)
                    if has_pin && pin.is_none() =>
                {
                    built_in_uv = false;
                    pin = Some(self.ask_pin(false, None)?);
                }
                Err(code) => return Err(failure(code)),
            }
        }
    }

    /// Which of the key's matching accounts to use: asks when there are several.
    fn account(&self, assertion: &Assertion) -> Result<usize, Failure> {
        let names = account_names(assertion);
        match names.len() {
            0 => Err(failure(ffi::ERR_NO_CREDENTIALS)),
            1 => Ok(0),
            count => {
                (self.report)(Progress::Accounts(names));
                match self.answers.recv() {
                    Ok(Answer::Account(i)) if i < count => Ok(i),
                    _ => Err(Failure::refused("cancelled")),
                }
            }
        }
    }
}

/// A request in progress. Dropping it cancels it.
pub struct Running {
    answers: Sender<Answer>,
    stop: Arc<Stop>,
}

impl Running {
    pub fn answer(&self, answer: Answer) {
        let _ = self.answers.send(answer);
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop.clone().stop();
    }
}

/// Runs `job` on a thread of its own. `report` gets each step, `Done` last.
pub fn start(job: Job, report: impl Fn(Progress) + Send + 'static) -> Running {
    let (answers, from_user) = channel();
    let stop = Arc::<Stop>::default();
    let worker = Worker {
        report,
        answers: from_user,
        stop: stop.clone(),
    };
    std::thread::spawn(move || {
        let result = worker.run(&job);
        (worker.report)(Progress::Done(result));
    });
    Running { answers, stop }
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
    fn cbor_byte_strings() {
        assert_eq!(cbor_bytes(b"\x42ab"), Some(&b"ab"[..]));
        let long = [&[0x58, 200][..], &[7; 200]].concat();
        assert_eq!(cbor_bytes(&long).unwrap(), [7; 200]);
        let longer = [&[0x59, 1, 44][..], &[7; 300]].concat();
        assert_eq!(cbor_bytes(&longer).unwrap(), [7; 300]);
        for bad in [
            &b""[..],
            b"\x42a",
            b"\x42abc",
            b"\x58",
            b"\x59\x01",
            b"\xa0",
        ] {
            assert_eq!(cbor_bytes(bad), None);
        }
    }
}
