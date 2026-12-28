//! Does a `key_job::Job` with a USB security key, through libfido2, on a
//! thread of its own that reports each step and waits for PINs.
//!
//! All `unsafe` for libfido2 is in the `ffi`, `Device`, `Cred` and `Assertion`
//! parts below.

use std::ffi::{CStr, CString, c_int};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::key_job::{EDDSA, ES256, Job, Kind, Need, base64url};
use crate::webauthn::{Answer, Failure, Progress};

/// How long to wait for a key to be plugged in.
const INSERT_TIMEOUT: Duration = Duration::from_secs(60);
const INSERT_POLL: Duration = Duration::from_millis(300);
/// How long to wait for one of several keys to be touched.
const CHOOSE_TIMEOUT: Duration = Duration::from_secs(30);
const CHOOSE_POLL_MS: c_int = 50;
/// Longest wait on one exchange with the key, touch included. FIDO2 keys give
/// up on their own sooner.
const DEVICE_TIMEOUT_MS: c_int = 60_000;

#[cfg(target_os = "macos")]
fn sha256(data: &[u8]) -> Vec<u8> {
    unsafe extern "C" {
        // CommonCrypto, in libSystem.
        fn CC_SHA256(data: *const u8, len: u32, out: *mut u8) -> *mut u8;
    }
    let len = u32::try_from(data.len()).expect("a request is far smaller");
    let mut out = vec![0; 32];
    // SAFETY: `data` is `len` bytes long, and a SHA-256 is 32.
    unsafe { CC_SHA256(data.as_ptr(), len, out.as_mut_ptr()) };
    out
}

#[cfg(target_os = "linux")]
fn sha256(data: &[u8]) -> Vec<u8> {
    use gtk::glib;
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

const USER_PRESENT: u8 = 0x01;
const USER_VERIFIED: u8 = 0x04;
/// More accounts than a key has room for.
const MAX_ACCOUNTS: usize = 256;

/// Whether authenticator data is for this job's site, from a key that was
/// touched, with the user verified if the site insists. libfido2 leaves these
/// checks to the site.
fn fits(job: &Job, auth_data: &[u8]) -> bool {
    let (Some(site), Some(flags)) = (auth_data.get(..32), auth_data.get(32)) else {
        return false;
    };
    site == sha256(job.rp_id.as_bytes())
        && flags & USER_PRESENT != 0
        && (job.uv != Need::Required || flags & USER_VERIFIED != 0)
}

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
    if !fits(job, &auth_data) || id.is_empty() {
        return None;
    }
    auth_data.get_mut(AAGUID)?.fill(0);
    Some(json!({
        "id": base64url(&id),
        "clientDataJSON": base64url(job.client_data.as_bytes()),
        "attestationObject": base64url(&attestation_object(&auth_data)),
        "authenticatorData": base64url(&auth_data),
        "publicKey": base64url(&public_key_der(algorithm, &key)?),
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
    let auth_data = cbor_bytes(&raw)?;
    if id.is_empty() || !allow.is_empty() && !allow.contains(&id) || !fits(job, auth_data) {
        return None;
    }
    Some(json!({
        "id": base64url(&id),
        "clientDataJSON": base64url(job.client_data.as_bytes()),
        "authenticatorData": base64url(auth_data),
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
    (0..unsafe { ffi::fido_assert_count(a) }.min(MAX_ACCOUNTS))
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
    use super::{cbor_bytes, fits, sha256};
    use crate::key_job::{Job, Kind, Need};

    #[test]
    fn answers_have_to_fit_the_request() {
        let job = |uv| Job {
            rp_id: "example.com".into(),
            client_data: String::new(),
            uv,
            kind: Kind::Get { allow: vec![] },
        };
        let data =
            |site: &str, flags| [&sha256(site.as_bytes())[..], &[flags, 0, 0, 0, 1]].concat();
        let (any, required) = (job(Need::Preferred), job(Need::Required));
        assert!(fits(&any, &data("example.com", 1)));
        assert!(fits(&required, &data("example.com", 5)));
        assert!(!fits(&required, &data("example.com", 1)), "not verified");
        assert!(!fits(&any, &data("example.com", 4)), "not touched");
        assert!(!fits(&any, &data("evil.example", 5)), "another site");
        assert!(!fits(&any, &data("example.com", 5)[..32]), "cut short");
        assert!(!fits(&any, &[]));
    }

    #[test]
    fn sha256_of_abc() {
        let hex: String = sha256(b"abc").iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            hex,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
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
