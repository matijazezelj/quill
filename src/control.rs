//! Control socket: newline-delimited JSON over a unix socket. Requests are
//! parsed here and handed to the main thread as `UserEvent::Control`.

use std::io;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener as StdListener, UnixStream as StdStream};
use std::path::Path;

use serde::Deserialize;
use serde_json::{Value, json};
use tao::event_loop::EventLoopProxy;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::oneshot;

use crate::UserEvent;

const MAX_LINE: usize = 64 * 1024;

#[derive(Debug, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Command {
    Open {
        url: String,
        #[serde(default)]
        new_tab: bool,
    },
    ListTabs,
    FocusTab {
        tab: u64,
    },
    CloseTab {
        tab: u64,
    },
    Back,
    Forward,
    Reload,
    HistorySearch {
        #[serde(default)]
        query: String,
        #[serde(default = "default_limit")]
        limit: usize,
    },
}

fn default_limit() -> usize {
    20
}

#[derive(Debug)]
pub struct Reply {
    pub result: Result<Value, String>,
    /// Quit once the response has been written, so the client still gets it.
    pub quit: bool,
}

impl Reply {
    pub fn ok(data: Value) -> Self {
        Reply {
            result: Ok(data),
            quit: false,
        }
    }

    pub fn err(msg: impl Into<String>) -> Self {
        Reply {
            result: Err(msg.into()),
            quit: false,
        }
    }
}

pub type ReplySender = oneshot::Sender<Reply>;

/// Binds the socket, replacing a stale one. Fails if another instance is listening.
pub fn bind(path: &Path) -> io::Result<StdListener> {
    if path.exists() {
        if StdStream::connect(path).is_ok() {
            return Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                "another instance is already running",
            ));
        }
        std::fs::remove_file(path)?;
    }
    let listener = StdListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

/// Asks the instance listening on `path` to open `url` in a new tab. macOS
/// hands URLs to the running app itself; elsewhere a second `quill <url>`,
/// which is what a default browser gets, does it this way.
#[cfg(not(target_os = "macos"))]
pub fn open_in_running(path: &Path, url: &str) -> io::Result<()> {
    use std::io::{BufRead, Write};
    let mut stream = StdStream::connect(path)?;
    stream.set_read_timeout(Some(std::time::Duration::from_secs(5)))?;
    let request = json!({ "id": 1, "cmd": "open", "url": url, "new_tab": true });
    stream.write_all(format!("{request}\n").as_bytes())?;
    let mut reply = String::new();
    io::BufReader::new(stream).read_line(&mut reply)?;
    match serde_json::from_str::<Value>(&reply) {
        Ok(reply) if reply["ok"] == true => Ok(()),
        Ok(reply) => Err(io::Error::other(reply["error"].to_string())),
        Err(e) => Err(io::Error::other(e)),
    }
}

pub fn spawn(listener: StdListener, proxy: EventLoopProxy<UserEvent>) {
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .build()
            .expect("cannot start control runtime");
        runtime.block_on(async move {
            let listener = UnixListener::from_std(listener).expect("cannot use control socket");
            loop {
                match listener.accept().await {
                    Ok((stream, _)) => {
                        tokio::spawn(serve(stream, proxy.clone()));
                    }
                    Err(e) => eprintln!("quill: control socket accept failed: {e}"),
                }
            }
        });
    });
}

async fn serve(stream: UnixStream, proxy: EventLoopProxy<UserEvent>) {
    let (read, mut write) = stream.into_split();
    let mut reader = BufReader::new(read);
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = (&mut reader)
            .take(MAX_LINE as u64 + 1)
            .read_until(b'\n', &mut line)
            .await;
        if !matches!(read, Ok(n) if n > 0) {
            return;
        }
        if line.len() > MAX_LINE {
            let _ = write_line(
                &mut write,
                &response(Value::Null, Reply::err("request too long")),
            )
            .await;
            return;
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let (resp, quit) = handle(&line, &proxy).await;
        let written = write_line(&mut write, &resp).await;
        if quit {
            let _ = proxy.send_event(UserEvent::Quit);
        }
        if written.is_err() {
            return;
        }
    }
}

async fn write_line(write: &mut tokio::net::unix::OwnedWriteHalf, text: &str) -> io::Result<()> {
    write.write_all(text.as_bytes()).await?;
    write.write_all(b"\n").await?;
    write.flush().await
}

async fn handle(line: &[u8], proxy: &EventLoopProxy<UserEvent>) -> (String, bool) {
    let value: Value = match serde_json::from_slice(line) {
        Ok(v) => v,
        Err(e) => {
            return (
                response(Value::Null, Reply::err(format!("invalid JSON: {e}"))),
                false,
            );
        }
    };
    let id = value.get("id").cloned().unwrap_or(Value::Null);
    if id.is_null() {
        return (response(id, Reply::err("missing id")), false);
    }
    let cmd: Command = match serde_json::from_value(value) {
        Ok(c) => c,
        Err(e) => return (response(id, Reply::err(format!("bad request: {e}"))), false),
    };
    let (tx, rx) = oneshot::channel();
    if proxy.send_event(UserEvent::Control(cmd, tx)).is_err() {
        return (response(id, Reply::err("browser is shutting down")), false);
    }
    let reply = rx
        .await
        .unwrap_or_else(|_| Reply::err("browser is shutting down"));
    let quit = reply.quit;
    (response(id, reply), quit)
}

fn response(id: Value, reply: Reply) -> String {
    match reply.result {
        Ok(data) => json!({ "id": id, "ok": true, "data": data }),
        Err(error) => json!({ "id": id, "ok": false, "error": error }),
    }
    .to_string()
}
