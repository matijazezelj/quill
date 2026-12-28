"""Linux: cargo build --locked && python3 tests/icons.py target/debug/quill

The sites' icons in the tab strip, seen in screenshots. Needs grim and what
security_keys.py needs, and like it keeps to a disposable profile and a headless
compositor of its own.
"""

import json
import os
import socket
import struct
import subprocess as sp
import sys
import tempfile
import threading
import time
import zlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from security_keys import wait_for

RED, GREEN, BLUE = (250, 0, 0), (0, 250, 0), (0, 0, 250)


def png(color, size=64):
    chunk = lambda kind, data: struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    rows = (b"\0" + bytes(color) * size) * size
    head = struct.pack(">IIBBBBB", size, size, 8, 2, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", head) + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b"")


def huge(size=16000):
    """Small to send, large to decode."""
    chunk = lambda kind, data: struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    head = struct.pack(">IIBBBBB", size, size, 1, 0, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", head) + chunk(b"IDAT", zlib.compress(bytes((size // 8 + 1) * size), 9)) + chunk(b"IEND", b"")


class Site(BaseHTTPRequestHandler):
    icons = {"/red.png": png(RED), "/green.png": png(GREEN), "/blue.png": png(BLUE), "/blocked.png": png(GREEN), "/cross.png": png(RED), "/broken.png": b"not an image", "/huge.png": huge()}
    asked = []

    def log_message(self, *args):
        pass

    def do_GET(self):
        self.asked.append((self.headers["Host"], self.path, self.headers["Cookie"]))
        icon = self.icons.get(self.path)
        name = self.path.strip("/")
        known = icon is not None or not name.endswith((".png", ".ico"))
        self.send_response(200 if known else 404)
        self.send_header("Content-Type", "text/html" if icon is None else "image/png")
        self.send_header("Set-Cookie", "who=ann")
        if icon is not None:
            self.send_header("Cache-Control", "max-age=3600")
            self.send_header("Access-Control-Allow-Origin", "*")
        self.end_headers()
        if icon is not None:
            self.wfile.write(icon)
        elif known:
            # A page's icon may be on another site.
            place = f"http://localhost:{self.server.server_port}/cross" if name == "cross" else f"/{name}"
            link = "" if name == "none" else f'<link rel="icon" href="{place}.png">'
            self.wfile.write(f"<!doctype html><title>{name}</title>{link}".encode())


def check(binary, home, port):
    runtime = home / "run"
    runtime.mkdir(mode=0o700)
    outside = ("WAYLAND_DISPLAY", "DISPLAY", "SWAYSOCK", "DBUS_SESSION_BUS_ADDRESS")
    env = {k: v for k, v in os.environ.items() if k not in outside}
    env.update(
        HOME=str(home), XDG_DATA_HOME=str(home / "data"), XDG_CACHE_HOME=str(home / "cache"),
        XDG_CONFIG_HOME=str(home / "config"), XDG_RUNTIME_DIR=str(runtime),
        WLR_BACKENDS="headless", WLR_LIBINPUT_NO_DEVICES="1", WLR_RENDERER="pixman",
        WEBKIT_DISABLE_DMABUF_RENDERER="1", GDK_BACKEND="wayland",
    )
    profile = home / "data/quill"
    sock = profile / "ctl.sock"
    (profile / "blocklists").mkdir(parents=True)
    rule = {"trigger": {"url-filter": "/blocked\\.png"}, "action": {"type": "block"}}
    (profile / "blocklists/test.json").write_text(json.dumps([rule]))

    def control(cmd, **params):
        with socket.socket(socket.AF_UNIX) as conn:
            conn.settimeout(5)
            conn.connect(str(sock))
            conn.sendall(json.dumps(dict(id=1, cmd=cmd, **params)).encode() + b"\n")
            reply = json.loads(conn.makefile().readline())
            assert reply["ok"], reply
            return reply["data"]

    def seen():
        """The icons' colours in the strip, left to right."""
        shot = sp.check_output(["grim", "-t", "ppm", "-g", "0,0 900x24", "-"], env=env)
        _, size, _, pixels = shot.split(b"\n", 3)
        width = int(size.split()[0])
        row = pixels[12 * width * 3 : 13 * width * 3]
        found = [None]
        for i in range(0, len(row), 3):
            near = [c for c in (RED, GREEN, BLUE) if all(abs(a - b) < 40 for a, b in zip(c, row[i : i + 3]))]
            color = near[0] if near else None
            if color != found[-1]:
                found.append(color)
        return [c for c in found if c]

    def expect(*colors):
        try:
            wait_for(lambda: seen() == list(colors), "the icons", 8)
        except TimeoutError:
            raise AssertionError(f"expected {colors}, saw {seen()}") from None
        # And they stay.
        time.sleep(0.5)
        assert seen() == list(colors)

    def keys(*args):
        sp.run(["wtype", "-s", "300", "-k", "Shift_L", "-s", "300", *args], env=env, check=True, timeout=10)

    def stored(url):
        """Whether anything on disk names it."""
        return any(url.encode() in p.read_bytes() for p in home.rglob("*") if p.is_file())

    def memory():
        """Megabytes of the largest process of this quill, its pages' included."""
        most = 0
        for proc in Path("/proc").glob("[0-9]*"):
            try:
                if f"HOME={home}\0".encode() in (proc / "environ").read_bytes():
                    status = (proc / "status").read_text()
                    most = max(most, int(status.split("VmHWM:")[1].split()[0]) // 1024)
            except (OSError, IndexError):
                continue
        return most

    site, other = f"http://localhost:{port}", f"http://127.0.0.1:{port}"
    with open(home / "sway.err", "w") as err, sp.Popen(
        ["sway", "-c", str(home / "sway.conf")], env=env, stderr=err
    ) as compositor:
        try:
            display = lambda: next((p.name for p in runtime.glob("wayland-*") if p.suffix != ".lock"), None)
            wait_for(display, "sway to start")
            env["WAYLAND_DISPLAY"] = display()
            with open(home / "quill.err", "w") as err, sp.Popen(
                ["dbus-run-session", "--", binary], env=env, stderr=err
            ) as app:
                try:
                    wait_for(sock.exists, "quill to start")
                    time.sleep(1.5)
                    # The strip only shows with a second tab.
                    control("open", url=f"{site}/red", new_tab=True)
                    control("open", url=f"{site}/green", new_tab=True)
                    expect(RED, GREEN)
                    # Another page's icon in the same tab, then another site without one.
                    control("open", url=f"{site}/blue")
                    expect(RED, BLUE)
                    control("open", url=f"{other}/none")
                    expect(RED)
                    control("back")
                    expect(RED, BLUE)
                    control("open", url=f"{other}/broken", new_tab=True)
                    expect(RED, BLUE)
                    control("open", url=f"{other}/blocked")
                    expect(RED, BLUE)
                    icons = [path for _, path, _ in Site.asked if path.endswith(".png")]
                    assert "/broken.png" in icons and "/blocked.png" not in icons, "blocking covers icons"
                    # Another site's icon is asked for without that site's cookies.
                    Site.asked.clear()
                    control("open", url=f"{other}/cross")
                    expect(RED, BLUE, RED)
                    assert (f"localhost:{port}", "/cross.png", None) in Site.asked, Site.asked
                    control("open", url=f"{other}/none")
                    expect(RED, BLUE)
                    tabs = control("list_tabs")
                    control("close_tab", tab=next(t["id"] for t in tabs if t["title"] == "red"))
                    expect(BLUE)
                    # A session of its own, and back: the strip gets the icons again.
                    keys(" ", "-s", "200", "sn", "-s", "500", "two", "-k", "Return")
                    expect()
                    keys(" ", "-s", "200", "sl")
                    expect(BLUE)
                    # Private tabs have icons, which stay off the disk.
                    keys(" ", "-s", "200", "p")
                    time.sleep(1)
                    assert control("list_tabs") and any(t["private"] for t in control("list_tabs"))
                    control("open", url=f"{other}/green")
                    expect(BLUE, GREEN)
                    time.sleep(1)
                    assert stored(f"{site}/blue.png"), "looked in the wrong place"
                    assert not stored(f"{other}/green"), "a private tab's icon was stored"
                    # An icon that would take up gigabytes isn't decoded.
                    before = memory()
                    control("open", url=f"{other}/huge")
                    wait_for(lambda: any(path == "/huge.png" for _, path, _ in Site.asked), "the huge icon")
                    time.sleep(3)
                    expect(BLUE)
                    assert memory() < before + 150, f"from {before} to {memory()} MB"
                    keys("-M", "ctrl", "q", "-m", "ctrl")
                    assert app.wait(timeout=10) == 0
                finally:
                    if app.poll() is None:
                        app.terminate()
        except BaseException:
            for name in ("sway.err", "quill.err"):
                print(f"--- {name}", (home / name).read_text()[-2000:] if (home / name).exists() else "", sep="\n")
            if os.environ.get("SCREENSHOTS"):
                sp.run(["grim", os.path.join(os.environ["SCREENSHOTS"], "icons.png")], env=env)
            raise
        finally:
            compositor.terminate()


def main():
    binary = str(Path(sys.argv[1]).resolve())
    server = ThreadingHTTPServer(("127.0.0.1", 0), Site)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    with tempfile.TemporaryDirectory(prefix="quill-", ignore_cleanup_errors=True) as home:
        home = Path(home)
        (home / "sway.conf").write_text("output HEADLESS-1 resolution 900x500\nxwayland disable\ndefault_border none\n")
        check(binary, home, server.server_port)
    print("icons: ok")


if __name__ == "__main__":
    main()
