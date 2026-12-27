//! Passkeys on a phone. The work is done by quill-passkey (passkey-helper/), a
//! program of its own that ships with quill: one process per request, which
//! gets it as a line of JSON and reports each step the same way. Closing its
//! stdin, which also happens when quill dies, cancels.
//!
//! The helper decides which domain (RP ID) the page may use; what quill vouches
//! for is the origin.

use std::io::{self, BufRead as _, BufReader, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::webauthn::{Failure, Progress, QrCode, Request};

/// More than any answer takes, for everything the helper says.
const MAX_OUTPUT: u64 = 256 * 1024;
/// The largest QR code there is.
const MAX_QR_SIZE: usize = 177;
/// How long a cancelled helper may take to tell the phone.
const GRACE: Duration = Duration::from_secs(3);

/// Where the helper is, if it was installed with quill. Only ever next to this
/// executable: nothing the user's environment says can replace it.
pub fn helper() -> Option<PathBuf> {
    let place = if cfg!(target_os = "macos") {
        "../Helpers/quill-passkey"
    } else {
        "../lib/quill/quill-passkey"
    };
    let path = std::env::current_exe().ok()?.parent()?.join(place);
    path.is_file().then_some(path)
}

/// What the helper says.
#[derive(Debug, Deserialize)]
#[serde(tag = "event", rename_all = "lowercase")]
enum Event {
    Qr {
        site: String,
        size: usize,
        modules: String,
    },
    Connecting,
    Approve,
    Done {
        response: Value,
    },
    Failed {
        error: String,
        reason: String,
    },
}

/// The helper at work. Dropping this cancels the request.
pub struct Running {
    child: Option<Child>,
    stdin: Option<ChildStdin>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stdin.take();
        let Some(mut child) = self.child.take() else {
            return;
        };
        thread::spawn(move || {
            let start = Instant::now();
            while matches!(child.try_wait(), Ok(None)) {
                if start.elapsed() > GRACE {
                    let _ = child.kill();
                    let _ = child.wait();
                    return;
                }
                thread::sleep(Duration::from_millis(50));
            }
        });
    }
}

/// Starts `helper` on `request`, whose origin has been checked. `report` gets
/// each step from a thread, `Done` last.
pub fn start(
    helper: &Path,
    request: &Request,
    report: impl Fn(Progress) + Send + 'static,
) -> io::Result<Running> {
    let mut child = Command::new(helper)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut stdin = child.stdin.take();
    let stdout = child.stdout.take().map(|out| out.take(MAX_OUTPUT));
    let line = json!({ "v": 1, "origin": request.origin, "ceremony": request.ceremony });
    // The bridge caps requests at 16 KB, which a pipe takes without waiting.
    let sent = match &mut stdin {
        Some(stdin) => writeln!(stdin, "{line}"),
        None => Ok(()),
    };
    let running = Running {
        child: Some(child),
        stdin,
    };
    sent?;
    thread::spawn(move || {
        let lines = stdout
            .into_iter()
            .flat_map(|out| BufReader::new(out).lines());
        report(Progress::Done(follow(lines, &report)));
    });
    Ok(running)
}

/// Reports the steps in `lines` up to the result, which it returns.
fn follow(
    lines: impl Iterator<Item = io::Result<String>>,
    report: &impl Fn(Progress),
) -> Result<Value, Failure> {
    for line in lines.map_while(Result::ok) {
        match serde_json::from_str(&line) {
            Ok(Event::Qr {
                site,
                size,
                modules,
            }) if size <= MAX_QR_SIZE => report(Progress::Scan {
                site,
                code: QrCode { size, modules },
            }),
            Ok(Event::Connecting) => report(Progress::Connecting),
            Ok(Event::Approve) => report(Progress::Approve),
            Ok(Event::Done { response }) => return Ok(response),
            Ok(Event::Failed { error, reason }) => return Err(failure(&error, &reason)),
            _ => break,
        }
    }
    Err(Failure::refused("the passkey helper stopped"))
}

fn failure(error: &str, reason: &str) -> Failure {
    let name = match error {
        "TypeError" => "TypeError",
        "SecurityError" => "SecurityError",
        "NotSupportedError" => "NotSupportedError",
        "InvalidStateError" => "InvalidStateError",
        _ => "NotAllowedError",
    };
    let message = match reason {
        "invalid" => "the page sent an invalid request",
        "site" => "this page can't use the passkeys it asked for",
        "unsupported" => "no key type this site takes works here",
        "registered" => "your phone already has a passkey for this account",
        "declined" => "declined on the phone",
        "no_passkey" => "no passkey for this site on that phone",
        "timeout" => "timed out",
        "cancelled" => "cancelled",
        "bluetooth" => "turn on Bluetooth, and allow quill to use it",
        "network" => "can't reach the phone's server; check the network",
        _ => "lost the connection to the phone",
    };
    Failure::new(name, message)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    fn said(text: &str) -> (Vec<String>, Result<Value, Failure>) {
        let steps = RefCell::new(Vec::new());
        let lines = text.lines().map(|l| Ok(l.to_string()));
        let result = follow(lines, &|step| steps.borrow_mut().push(format!("{step:?}")));
        (steps.into_inner(), result)
    }

    #[test]
    fn steps_then_a_result() {
        let (steps, result) = said(
            r#"{"event":"qr","site":"example.com","size":21,"modules":"AAAA"}
{"event":"connecting"}
{"event":"approve"}
{"event":"done","response":{"id":"AQ"}}
{"event":"connecting"}"#,
        );
        assert_eq!(steps.len(), 3);
        assert!(steps[0].contains("example.com"));
        assert!(!steps[0].contains("AAAA"), "the code holds a secret");
        assert_eq!(result, Ok(json!({ "id": "AQ" })));
    }

    #[test]
    fn failures_have_known_names() {
        let (_, result) = said(r#"{"event":"failed","error":"SecurityError","reason":"site"}"#);
        assert_eq!(result.unwrap_err().name, "SecurityError");
        let (_, result) = said(r#"{"event":"failed","error":"<b>","reason":"<b>"}"#);
        let failure = result.unwrap_err();
        assert_eq!(failure.name, "NotAllowedError");
        assert!(!failure.message.contains('<'));
        for broken in ["", "hello", r#"{"event":"new"}"#, r#"{"event":"qr"}"#] {
            assert_eq!(said(broken).1.unwrap_err().name, "NotAllowedError");
        }
        let huge = r#"{"event":"qr","site":"a","size":1000,"modules":""}"#;
        assert!(said(huge).0.is_empty());
    }
}
