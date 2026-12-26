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
import uuid
from collections import Counter
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path


class Page(BaseHTTPRequestHandler):
    loads = Counter()

    def do_GET(self):
        self.loads[self.path] += 1
        self.send_response(200)
        if self.path == "/download":
            self.send_header("Content-Type", "application/octet-stream")
            self.send_header("Content-Disposition", 'attachment; filename="test file.bin"')
            self.end_headers()
            self.wfile.write(b"quill")
            return
        self.send_header("Content-Type", "text/html")
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        if self.path == "/clock":
            self.wfile.write(b"""<script>
                let count = 0;
                const timer = setInterval(() => {
                    document.title = "tick " + ++count;
                    if (count === 30) clearInterval(timer);
                }, 75);
            </script>""")
            return
        if self.path == "/form":
            self.wfile.write(b"<title>form</title><form action=/sent><input name=q autofocus></form>")
            return
        if self.path == "/svg":
            self.wfile.write(b"""<title>svg</title><svg width=300 height=100>
                <a href=/from-svg><rect width=300 height=100 /></a></svg>""")
            return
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
        x("mousemove", "--window", window, "50", "48")
        x("click", "1")
        keys("ctrl+End")
        x("type", text)
        keys("Escape")

    # Capture the filename handed to the desktop editor without opening a GUI.
    config = profile / "config.toml"
    edited = home / "edited"
    editor = home / "editor"
    editor.write_text('#!/bin/sh\nprintf "%s" "$1" > "$HOME/edited"\n')
    editor.chmod(0o700)
    apps = home / "data/applications"
    apps.mkdir(parents=True)
    (apps / "editor.desktop").write_text(
        f"[Desktop Entry]\nType=Application\nName=Editor\nExec={editor} %f\nMimeType=text/plain;\n"
    )
    (home / "config").mkdir()
    (home / "config/mimeapps.list").write_text("[Default Applications]\ntext/plain=editor.desktop;\n")

    with launch(url + "/normal") as window:
        wait_for(lambda: active()["title"] == "/normal-1")
        assert config.read_bytes() == (Path(__file__).resolve().parents[1] / "config.toml").read_bytes()
        keys("ctrl+comma")
        wait_for(lambda: edited.exists() and edited.read_text() == str(config))
        edited.unlink()
        keys("space", "space")
        enter("edit config")
        wait_for(lambda: edited.exists() and edited.read_text() == str(config))
        config.write_text(f'[search.engines]\nlocal = "{url}/search?q={{}}"\n')
        keys("space", "shift+r")
        config.write_text('[search.engines]\nlocal = "invalid"\n')
        keys("space", "shift+r")
        control("open", url="local reload", new_tab=True)
        wait_for(lambda: active()["title"] == "/search?q=reload-1")
        keys("g", "p")
        assert active()["pinned"] and control("list_tabs")[0]["active"]
        keys("g", "u")
        assert active()["muted"]
        keys("g", "u")
        assert not active()["muted"]
        keys("g", "shift+t")
        wait_for(lambda: active()["title"] == "/search?q=reload-2")
        keys("greater", "greater")
        assert control("list_tabs")[2]["active"]
        keys("less", "less")
        assert control("list_tabs")[1]["active"]
        keys("x")
        wait_for(lambda: active()["title"] == "/normal-1")
        config.write_text(f'[search.engines]\nlocal = "{url}/search?q={{}}"\n')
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
        keys("space", "s", "n")
        enter("empty")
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
        keys("space", "shift+a")
        enter("reload")
        wait_for(lambda: active()["title"] == "/search?q=reload-3")
        assert active()["pinned"] and not active()["muted"]
        assert Page.loads["/normal"] == 1
        # A failed manifest write must leave the live tab in the source.
        blocked = profile / "sessions.json.bak.tmp"
        blocked.mkdir()
        keys("space", "s", "m")
        enter("empty")
        assert active()["title"] == "/search?q=reload-3"
        blocked.rmdir()
        keys("space", "s", "s")
        enter("empty")
        wait_for(lambda: current()["name"] == "empty")
        assert active()["url"] == "about:blank"
        keys("space", "s", "d")
        enter("empty")
        wait_for(lambda: active()["title"] == "/search?q=reload-3")
        keys("space", "s", "m")
        enter("work")
        wait_for(lambda: active()["title"] == "/normal-2")
        keys("space", "shift+a")
        enter("reload")
        wait_for(lambda: active()["title"] == "/search?q=reload-3")
        assert current()["id"] == work_id and active()["pinned"]
        keys("space", "s", "d")
        enter("wrong")
        assert current()["id"] == work_id
        keys("space", "s", "d")
        enter("work")
        wait_for(lambda: current()["name"] == "Default")
        data = json.loads(manifest.read_text())
        assert len(data["sessions"]) == 1 and data["previous"] is None
        assert active()["title"] == "/normal-2"
        control("open", url="local two words")
        wait_for(lambda: active()["title"] == "/search?q=two%20words-1")
        control("open", url=url + "/clock")
        wait_for(lambda: active()["title"].startswith("tick "))
        # Each atomic save replaces the file. A changing title must be saved
        # while it is changing, without a disk sync on every event.
        versions = set()

        def clock_saved():
            versions.add(manifest.stat().st_mtime_ns)
            return current()["session"]["tabs"][0]["title"] == "tick 30"

        wait_for(clock_saved)
        assert 2 <= len(versions) <= 6, versions
        control("open", url=url + "/download")
        download = home / "Downloads/test file.bin"
        wait_for(lambda: download.exists() and download.read_bytes() == b"quill")


    # Moving into an unopened session must preserve saved tabs, pin order,
    # the live page, and the ability to search a saved URL past a long title.
    data = json.loads(manifest.read_text())
    source = data["sessions"][0]
    source["session"] = {"active": 0, "tabs": [
        {"url": url + "/moving", "title": "moving", "pinned": True},
        {"url": url + "/left", "title": "left"},
    ]}
    data["sessions"].append({
        "name": "Target", "id": str(uuid.uuid4()), "color": "#112233",
        "session": {"active": 0, "tabs": [
            {"url": url + "/first", "title": "first", "pinned": True},
            {"url": url + "/findme", "title": "a" * 300},
        ]},
    })
    manifest.write_text(json.dumps(data))
    with launch():
        wait_for(lambda: active()["title"] == "/moving-1")
        moved = active()["id"]
        keys("space", "s", "m")
        enter("Target")
        wait_for(lambda: active()["title"] == "/left-1")
        target = json.loads(manifest.read_text())["sessions"][1]["session"]
        assert target["active"] == 1
        assert [t["url"] for t in target["tabs"]] == [
            url + "/first", url + "/moving", url + "/findme"]
        assert Page.loads["/first"] == Page.loads["/findme"] == 0
        keys("space", "shift+a")
        enter("findme")
        wait_for(lambda: active()["title"] == "/findme-1")
        assert control("list_tabs")[1]["id"] == moved
        assert Page.loads["/first"] == 0 and Page.loads["/moving"] == 1

    with launch(url + "/form") as window:
        def title():
            return x("getwindowname", window)

        # Submitting a form leaves its insert mode behind; going back restores it.
        wait_for(lambda: "form [insert]" in title())
        keys("a", "Return")
        wait_for(lambda: active()["title"] == "/sent?q=a-1" and "[insert]" not in title())
        keys("shift+h")
        wait_for(lambda: "form [insert]" in title())
        keys("Escape")
        wait_for(lambda: "[insert]" not in title())
        # SVG links have no click() and no string href.
        control("open", url=url + "/svg")
        wait_for(lambda: active()["title"] == "svg")
        keys("f", "a")
        wait_for(lambda: active()["title"] == "/from-svg-1")
        # A tab opened from outside leaves the open command line its keys.
        keys("o")
        x("type", url)
        control("open", url=url + "/outside", new_tab=True)
        wait_for(lambda: active()["title"] == "/outside-1")
        x("type", "/typed")
        time.sleep(0.3)
        keys("Return")
        wait_for(lambda: active()["title"] == "/typed-1")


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
