"""Linux: cargo build --locked && python3 tests/sessions.py target/debug/quill

Requires xvfb, xauth, xdotool and dbus-run-session. Uses a disposable profile
and its own X display so keyboard input cannot reach the desktop.
"""

import json
import os
import socket
import subprocess as sp
import sys
import tempfile
import threading
import time
from collections import Counter
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path


class Page(BaseHTTPRequestHandler):
    loads = Counter()

    def do_GET(self):
        self.loads[self.path] += 1
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(f"""<!doctype html><title>{self.path}-{self.loads[self.path]}</title>
            <textarea oninput="document.title='draft='+this.value"></textarea>""".encode())


def wait_for(predicate):
    deadline = time.monotonic() + 10
    while not predicate():
        if time.monotonic() > deadline:
            raise TimeoutError(f"condition at line {predicate.__code__.co_firstlineno}")
        time.sleep(0.05)


def x(*args):
    return sp.check_output(["xdotool", *args], text=True, timeout=10).strip()


def keys(*names):
    x("key", "--delay", "80", *names)
    time.sleep(0.35)


def enter(text):
    keys("ctrl+a")
    x("type", "--delay", "25", text)
    time.sleep(0.3)
    keys("Return")


def check(binary, home, url):
    env = dict(
        os.environ,
        HOME=str(home),
        XDG_DATA_HOME=str(home / "data"),
        XDG_CACHE_HOME=str(home / "cache"),
        XDG_CONFIG_HOME=str(home / "config"),
        XDG_RUNTIME_DIR=str(home),
        GDK_BACKEND="x11",
    )
    profile = home / "data/quill"
    manifest = profile / "sessions.json"
    sock = profile / "ctl.sock"

    @contextmanager
    def launch(*args):
        with sp.Popen([binary, *args], env=env) as app:
            try:
                wait_for(sock.exists)
                windows = x("search", "--sync", "--onlyvisible", "--pid", str(app.pid))
                window = windows.splitlines()[-1]
                x("windowfocus", "--sync", window)
                yield window
                keys("ctrl+q")
                assert app.wait(timeout=5) == 0
            finally:
                if app.poll() is None:
                    app.kill()

    def control(cmd, **params):
        with socket.socket(socket.AF_UNIX) as conn:
            conn.settimeout(4)
            conn.connect(str(sock))
            conn.sendall(json.dumps(dict(id=1, cmd=cmd, **params)).encode() + b"\n")
            reply = json.loads(conn.makefile().readline())
            assert reply["ok"], reply
            return reply["data"]

    def active():
        return next(t for t in control("list_tabs") if t["active"])

    def current():
        data = json.loads(manifest.read_text())
        return next(s for s in data["sessions"] if s["id"] == data["active"])

    def edit(window, text):
        x("mousemove", "--window", window, "50", "24")
        x("click", "1")
        keys("ctrl+End")
        x("type", text)
        keys("Escape")

    with launch(url + "/normal") as window:
        wait_for(lambda: active()["title"] == "/normal-1")
        edit(window, "unsaved")
        wait_for(lambda: active()["title"] == "draft=unsaved")
        keys("space", "s", "n")
        enter("secondary")
        wait_for(lambda: current()["name"] == "secondary")
        work_id = current()["id"]
        assert not current()["session"]["tabs"]
        control("open", url=url + "/other")
        wait_for(lambda: active()["title"] == "/other-1")
        keys("space", "s", "r")
        enter("work")
        keys("space", "s", "c")
        enter("#3388aa")
        wait_for(lambda: current()["color"] == "#3388aa")
        keys("space", "s", "l")
        wait_for(lambda: current()["name"] == "Default")
        edit(window, "more")
        wait_for(lambda: active()["title"] == "draft=unsavedmore")
        keys("space", "s", "s")
        enter("work")
        wait_for(lambda: current()["id"] == work_id)
        keys("space", "p")
        enter(url + "/incognito")
        wait_for(lambda: active()["private"] and active()["title"] == "/incognito-1")
        keys("space", "s", "l")
        wait_for(lambda: current()["name"] == "Default")
        keys("space", "s", "l")
        wait_for(lambda: active()["private"])

    for path in (manifest, profile / "sessions.json.bak"):
        assert "incognito" not in path.read_text()
    with launch():
        wait_for(lambda: active()["title"] == "/other-2")
        assert current()["id"] == work_id and current()["name"] == "work"
        assert current()["color"] == "#3388aa"
        assert len(control("list_tabs")) == 1
        assert Page.loads["/normal"] == Page.loads["/incognito"] == 1
        keys("space", "s", "l")
        wait_for(lambda: active()["title"] == "/normal-2")


if __name__ == "__main__":
    if len(sys.argv) == 2:
        os.execvp("xvfb-run", ["xvfb-run", "-a", "dbus-run-session", "--",
                               sys.executable, __file__, sys.argv[1], "--in-xvfb"])
    if len(sys.argv) != 3 or sys.argv[2] != "--in-xvfb":
        sys.exit("usage: python3 tests/sessions.py target/debug/quill")
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), Page) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            check(sys.argv[1], Path(tmp), f"http://127.0.0.1:{server.server_port}")
        finally:
            server.shutdown()
    print("Session checks passed")
