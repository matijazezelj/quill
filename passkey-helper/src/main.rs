use std::io::Write as _;
use std::process::exit;
use std::time::Duration;

use quill_passkey::request::{MAX_REQUEST, Request};
use quill_passkey::{Event, Failure, phone};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, BufReader, Stdin};

const LIMIT: Duration = Duration::from_secs(120);

fn report(event: Event) {
    let mut out = std::io::stdout().lock();
    if writeln!(out, "{}", event.to_json())
        .and_then(|()| out.flush())
        .is_err()
    {
        // quill is gone.
        exit(1);
    }
}

/// One line, or nothing if it's too long or cut off.
async fn read_request(stdin: &mut BufReader<Stdin>) -> Option<Vec<u8>> {
    let mut line = Vec::new();
    stdin
        .take(MAX_REQUEST as u64 + 1)
        .read_until(b'\n', &mut line)
        .await
        .ok()?;
    (line.pop() == Some(b'\n')).then_some(line)
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    // A panic message could quote what the phone or the page sent.
    std::panic::set_hook(Box::new(|_| {}));

    let mut stdin = BufReader::new(tokio::io::stdin());
    let line = read_request(&mut stdin).await;
    match line
        .ok_or(Failure::INVALID)
        .and_then(|l| Request::parse(&l))
    {
        Ok(request) => {
            // quill cancels by closing stdin, which also happens if it dies.
            let closed = async {
                let _ = tokio::io::copy(&mut stdin, &mut tokio::io::sink()).await;
            };
            phone::run(&request, LIMIT, closed, report).await;
        }
        Err(failure) => report(Event::Failed(failure)),
    }
    // Not a return: tokio would wait for the thread that reads stdin.
    exit(0);
}
