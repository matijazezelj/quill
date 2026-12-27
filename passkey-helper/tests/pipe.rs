//! The program itself, over pipes. No phone takes part; without Bluetooth the
//! request simply fails sooner.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const REQUEST: &str = r#"{"v":1,"origin":"https://example.com","ceremony":{"type":"get","challenge":"AAEC","rp_id":null,"allow":[],"uv":"required"}}"#;

/// Starts it the way quill does: no arguments, empty environment.
fn helper() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_quill-passkey"));
    command
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

/// What it says to `input` when stdin is closed right after.
fn events(input: &[u8]) -> Vec<Value> {
    let mut child = helper().spawn().unwrap();
    // It may stop reading a line that's too long.
    let _ = child.stdin.take().unwrap().write_all(input);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    assert!(output.stderr.is_empty(), "stderr has to stay empty");
    let text = String::from_utf8(output.stdout).unwrap();
    text.lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn failed(error: &str, reason: &str) -> Vec<Value> {
    vec![json!({ "event": "failed", "error": error, "reason": reason })]
}

#[test]
fn bad_requests_get_no_qr_code() {
    let invalid = failed("TypeError", "invalid");
    assert_eq!(events(b""), invalid);
    assert_eq!(events(b"hello\n"), invalid);
    assert_eq!(events(REQUEST.as_bytes()), invalid, "no end of line");
    assert_eq!(events(&vec![b' '; 70_000]), invalid);
    let wrong = REQUEST.replace(r#""rp_id":null"#, r#""rp_id":"example.org""#) + "\n";
    assert_eq!(events(wrong.as_bytes()), failed("SecurityError", "site"));
}

#[test]
#[cfg_attr(target_os = "macos", ignore = "macOS asks to allow Bluetooth first")]
fn closing_stdin_cancels() {
    let mut child = helper().spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    writeln!(stdin, "{REQUEST}").unwrap();
    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    let qr: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(qr["event"], "qr");
    assert_eq!(qr["site"], "example.com");
    assert!(qr["size"].as_u64().unwrap() >= 21);

    let start = Instant::now();
    drop(stdin);
    let mut rest = String::new();
    stdout.read_to_string(&mut rest).unwrap();
    assert!(child.wait().unwrap().success());
    assert!(start.elapsed() < Duration::from_secs(3));
    let last: Value = serde_json::from_str(rest.lines().last().unwrap()).unwrap();
    assert_eq!(last["event"], "failed");
    assert_eq!(last["error"], "NotAllowedError");
    let reason = last["reason"].as_str().unwrap();
    assert!(["cancelled", "bluetooth"].contains(&reason), "{reason}");
}
