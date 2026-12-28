"""Linux: cargo build --locked && python3 tests/security_keys.py target/debug/quill

Requires sway, wtype, dbus-run-session, a C compiler, the libfido2 and OpenSSL
headers, and Python's cryptography. Uses a disposable profile, a headless
compositor of its own and a fake libfido2 (fake_fido2.c), so neither the
desktop nor a real security key is involved.
"""

import base64
import hashlib
import json
import os
import socket
import subprocess as sp
import sys
import tempfile
import threading
import time
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec

SCRIPT = """<!doctype html><title>test</title><input id="typed" autofocus><script>
const b64 = (b) => btoa(String.fromCharCode(...new Uint8Array(b))).replace(/\\+/g, "-").replace(/\\//g, "_").replace(/=+$/, "");
const bytes = (t) => Uint8Array.from(atob(t.replace(/-/g, "+").replace(/_/g, "/")), (c) => c.charCodeAt(0));
const post = (name, value) => fetch("/result?" + name, { method: "POST", body: JSON.stringify(value) });
const fromHash = () => [{ type: "public-key", id: bytes(location.hash.slice(1)) }];
const typed = () => document.getElementById("typed").value;
const create = (name, id, options) => navigator.credentials.create({ publicKey: {
  rp: { name: "Test" }, user: { id: new Uint8Array([id]), name, displayName: "" },
  challenge: new Uint8Array([1, 2, 3, 250]), pubKeyCredParams: [{ type: "public-key", alg: -7 }],
  extensions: { credProps: true }, ...options } });
const get = (options, signal) =>
  navigator.credentials.get({ publicKey: { challenge: new Uint8Array([9, 8, 7]), ...options }, signal });
const report = async (name, run) => {
  try {
    const c = await run();
    await post(name, { ok: c.toJSON(), instance: c instanceof PublicKeyCredential,
      der: c.response.getPublicKey ? b64(c.response.getPublicKey()) : null });
  } catch (e) {
    await post(name, { error: e.name });
  }
};
const later = (ms, run) => setTimeout(run, ms);
// Asks without navigator.credentials, and takes the answer as it's delivered.
const raw = (ceremony) => new Promise((done) => {
  const id = crypto.randomUUID();
  document.addEventListener("quill-key-reply", (e) => {
    const reply = JSON.parse(e.detail);
    if (reply.id === id) done(reply);
  });
  document.dispatchEvent(new CustomEvent("quill-key-request", { detail: JSON.stringify({ id, ceremony }) }));
});
</script><script>%s</script>"""

PAGES = {
    "alice": """report("alice", () => create("alice", 1,
        { authenticatorSelection: { residentKey: "required", userVerification: "required" } }))""",
    "bob": """report("bob", () => create("bob", 2, { authenticatorSelection: { residentKey: "required" } }))""",
    "excluded": """report("excluded", () => create("alice", 1, { excludeCredentials: fromHash() }))""",
    "get": """report("get", () => get({ allowCredentials: fromHash() }))""",
    "discover": """report("discover", () => get())""",
    "foreign": """report("foreign", () => get({ rpId: "example.com" }))""",
    # Skips quill's script and claims another origin.
    "forged": """document.addEventListener("quill-key-reply", (e) => post("forged", JSON.parse(e.detail)));
        document.dispatchEvent(new CustomEvent("quill-key-request", { detail: JSON.stringify({ id: "x",
          origin: "https://example.com",
          ceremony: { type: "get", challenge: "AQ", rp_id: "example.com", allow: [], uv: "preferred" } }) }))""",
    "abort": """const c = new AbortController();
        later(3500, () => c.abort());
        report("abort", () => get({}, c.signal)).then(() => later(3000, () => post("abort-typed", typed())))""",
    "leave": """get().catch(() => {}); later(3500, () => { location = "/arrived"; })""",
    "arrived": """later(3000, () => post("arrived", typed()))""",
    # Tries to have a tab of its own take over while a PIN is being typed.
    "takeover": """get({ userVerification: "required" }).catch(() => {});
        later(3500, async () => {
          const reply = await raw({ type: "get", challenge: "AQ", rp_id: null, allow: [], uv: "preferred" });
          post("takeover", [reply.error, navigator.userActivation?.isActive ?? false, String(open("/taken"))]);
        });
        later(7000, () => post("takeover-typed", typed()))""",
    "taken": """post("taken", 1)""",
    "invalid": """raw({ type: "nonsense" }).then(async (reply) => post("invalid", [reply.error, String(open("/taken")),
        await document.documentElement.requestFullscreen().then(() => "full screen", () => "refused")]))""",
    # Dialogs would take the keyboard: WebKitGTK has them for scripts and logins.
    "dialogs": """get({ userVerification: "required" }).then(() => post("dialogs", "answered"), (e) => post("dialogs", e.name));
        later(3500, async () => {
          const said = [prompt("?"), confirm("?")];
          print();
          fetch("/login").then((r) => post("login", r.status), () => post("login", "refused"));
          post("said", said);
        })""",
    # A chooser, opened as the user presses a key: right after asking, or right before.
    "chooser": """const input = document.getElementById("typed");
        input.blur();
        input.type = location.hash.slice(1);
        addEventListener("keydown", (e) => {
          if (e.key !== "i") return;
          get({ userVerification: "required" }).then(() => {}, (e) => post("chooser", e.name));
          later(350, () => { input.click(); post("clicked", navigator.userActivation.isActive); });
        })""",
    "chosen": """const input = document.getElementById("typed");
        input.blur();
        input.type = location.hash.slice(1);
        addEventListener("keydown", (e) => {
          if (e.key !== "i") return;
          // Else the file chooser gets it too, and searches for it.
          e.preventDefault();
          input.click();
          later(1000, () => get().then(() => {}, (e) => post("chosen", e.name)));
        })""",
    "waits": """get({ userVerification: "required" }).then(() => post("waits", "answered"), (e) => post("waits", e.name))""",
    "make": """report("make", () => create("carol", 3, { authenticatorSelection: { userVerification: "required" } }))""",
    "strict": """report("strict", () => get({ allowCredentials: fromHash(), userVerification: "required" }))""",
    "again": """report("cancelled", () => get()).then(() => report("again", () => get()))
        .then(() => addEventListener("keyup", () => report("after-key", () => get()), { once: true }))""",
    "frame": """document.body.append(Object.assign(document.createElement("iframe"), { src: "/inner" }))""",
    "inner": """post("inner", typeof PublicKeyCredential)""",
    "off": """post("off", [typeof PublicKeyCredential, typeof navigator.credentials])""",
}


class Page(BaseHTTPRequestHandler):
    results = {}

    def log_message(self, *args):
        pass

    def do_GET(self):
        if self.path == "/login":
            self.send_response(401)
            self.send_header("WWW-Authenticate", 'Basic realm="?"')
            self.end_headers()
            return
        script = PAGES.get(self.path.strip("/"))
        self.send_response(404 if script is None else 200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        if script is not None:
            self.wfile.write((SCRIPT % script).encode())

    def do_POST(self):
        body = self.rfile.read(int(self.headers["Content-Length"]))
        self.results[self.path.split("?")[1]] = json.loads(body)
        self.send_response(200)
        self.end_headers()


def wait_for(predicate, what, seconds=20):
    deadline = time.monotonic() + seconds
    while not predicate():
        if time.monotonic() > deadline:
            raise TimeoutError(what)
        time.sleep(0.05)


def result(name):
    wait_for(lambda: name in Page.results, f"result of {name}")
    return Page.results.pop(name)


def decode(text):
    return base64.urlsafe_b64decode(text + "=" * (-len(text) % 4))


def verify(credential, key):
    """Checks a login's signature as a site would; returns its client data."""
    response = credential["response"]
    client_data = decode(response["clientDataJSON"])
    signed = decode(response["authenticatorData"]) + hashlib.sha256(client_data).digest()
    key.verify(decode(response["signature"]), signed, ec.ECDSA(hashes.SHA256()))
    return json.loads(client_data)


def build_fake_fido2(home):
    sp.run(
        ["cc", "-shared", "-fPIC", "-Wall", "-Wl,-soname,libfido2.so.1", "-o", str(home / "libfido2.so.1"),
         str(Path(__file__).with_name("fake_fido2.c")), "-lcrypto"],
        check=True,
    )


def check(binary, home, origin):
    runtime = home / "run"
    runtime.mkdir(mode=0o700)
    log, plugged, touch_file, wrong = home / "fake.log", home / "keys", home / "touch", home / "wrong"
    log.touch()
    plugged.write_text("2")
    build_fake_fido2(home)
    outside = ("WAYLAND_DISPLAY", "DISPLAY", "SWAYSOCK", "DBUS_SESSION_BUS_ADDRESS")
    env = {k: v for k, v in os.environ.items() if k not in outside}
    env.update(
        HOME=str(home),
        XDG_DATA_HOME=str(home / "data"),
        XDG_CACHE_HOME=str(home / "cache"),
        XDG_CONFIG_HOME=str(home / "config"),
        XDG_RUNTIME_DIR=str(runtime),
        WLR_BACKENDS="headless",
        WLR_LIBINPUT_NO_DEVICES="1",
        WLR_RENDERER="pixman",
        WEBKIT_DISABLE_DMABUF_RENDERER="1",
        GDK_BACKEND="wayland",
    )
    quill_env = dict(
        env, LD_LIBRARY_PATH=str(home), FAKE_LOG=str(log), FAKE_KEYS=str(plugged), FAKE_TOUCH=str(touch_file),
        FAKE_ANSWER=str(wrong),
    )
    libraries = sp.check_output(["ldd", binary], env=quill_env, text=True)
    assert str(home / "libfido2.so.1") in libraries, "quill would use the real libfido2"
    profile = home / "data/quill"
    profile.mkdir(parents=True)
    config = profile / "config.toml"
    sock = profile / "ctl.sock"
    errors = home / "quill.err"

    def count(event):
        return log.read_text().count(event + " ")

    def keys(*args):
        # Each run brings its own keyboard and keymap, and the first key can get
        # lost while quill takes them in: let that be a Shift.
        first = ["-s", "300", "-k", "Shift_L", "-s", "300"]
        sp.run(["wtype", *first, *args], env=env, check=True, timeout=10)

    def control(cmd, **params):
        with socket.socket(socket.AF_UNIX) as conn:
            conn.settimeout(5)
            conn.connect(str(sock))
            conn.sendall(json.dumps(dict(id=1, cmd=cmd, **params)).encode() + b"\n")
            reply = json.loads(conn.makefile().readline())
            assert reply["ok"], reply

    def visit(page, opens=0, **params):
        """Opens a page, and waits until its request has opened that many keys."""
        before = count("open")
        control("open", url=f"{origin}/{page}", **params)
        if opens:
            wait_for(lambda: count("open") >= before + opens, f"{page} to open {opens} keys")
            time.sleep(0.7)

    def pin_and_touch():
        waiting = count("wait")
        keys("1234", "-k", "Return")
        wait_for(lambda: count("wait") > waiting, "the PIN to be taken")
        touch_file.touch()

    @contextmanager
    def launch():
        with open(errors, "a") as err, sp.Popen(
            ["dbus-run-session", "--", binary], env=quill_env, stderr=err
        ) as app:
            try:
                wait_for(sock.exists, "quill to start")
                time.sleep(1.5)
                yield
                keys("-M", "ctrl", "q", "-m", "ctrl")
                assert app.wait(timeout=10) == 0
            finally:
                if app.poll() is None:
                    app.terminate()

    def security_keys():
        # Two keys: the touched one is used. A wrong PIN asks again.
        visit("alice", opens=2)
        touch_file.touch()
        wait_for(lambda: count("chosen"), "a key to be chosen")
        time.sleep(0.7)
        keys("9999", "-k", "Return")
        wait_for(lambda: "wrong 9999" in log.read_text(), "the wrong PIN")
        time.sleep(0.5)
        pin_and_touch()
        reply = result("alice")
        made = reply["ok"]
        alice, alice_key = made["id"], serialization.load_der_public_key(decode(reply["der"]))
        assert reply["instance"]
        assert made["clientExtensionResults"] == {"credProps": {"rk": True}}
        assert json.loads(decode(made["response"]["clientDataJSON"])) == {
            "type": "webauthn.create", "challenge": "AQID-g", "origin": origin, "crossOrigin": False,
        }
        data = decode(made["response"]["authenticatorData"])
        assert data[:32] == hashlib.sha256(b"localhost").digest()
        assert data[32] & 5 == 5, "user present and verified"
        assert data[37:53] == bytes(16), "the key's model stays private"
        assert data[55:71] == decode(alice)
        attestation = decode(made["response"]["attestationObject"])
        assert attestation == b"\xa3cfmtdnonegattStmt\xa0hauthDataY" + len(data).to_bytes(2, "big") + data

        plugged.write_text("1")
        visit("get#" + alice, opens=1)
        pin_and_touch()
        login = result("get")["ok"]
        assert login["id"] == alice
        client_data = verify(login, alice_key)
        assert (client_data["type"], client_data["challenge"]) == ("webauthn.get", "CQgH")

        visit("bob", opens=1)
        pin_and_touch()
        reply = result("bob")
        bob, bob_key = reply["ok"]["id"], serialization.load_der_public_key(decode(reply["der"]))

        visit("excluded#" + alice, opens=1)
        pin_and_touch()
        assert result("excluded") == {"error": "InvalidStateError"}
        keys("-k", "Escape")

        # Both accounts are on the key: the user picks one.
        visit("discover", opens=1)
        pin_and_touch()
        time.sleep(0.7)
        keys("bob")
        time.sleep(0.5)
        keys("-k", "Return")
        login = result("discover")["ok"]
        assert login["id"] == bob and decode(login["response"]["userHandle"]) == b"\x02"
        verify(login, bob_key)

        # A page can't use another site's credentials, nor say where it is.
        opened = count("open")
        visit("foreign")
        assert result("foreign") == {"error": "SecurityError"}
        visit("forged")
        assert result("forged")["error"] == "SecurityError"
        visit("frame")
        assert result("inner") == "undefined"
        assert count("open") == opened

        # The rest of a PIN stays out of a page that withdraws or leaves.
        visit("abort", opens=1)
        keys("12")
        assert result("abort") == {"error": "AbortError"}
        keys("34")
        assert result("abort-typed") == ""
        keys("-k", "Escape")
        visit("leave", opens=1)
        keys("12")
        wait_for(lambda: count("close") == count("open"), "the request to end")
        keys("34")
        assert result("arrived") == ""
        keys("-k", "Escape")

        # Nor does it reach a tab that's shown meanwhile, whoever opens it. An
        # answer from quill doesn't let a page open one.
        visit("takeover", opens=1)
        keys("12")
        assert result("takeover") == ["NotAllowedError", False, "null"]
        keys("34")
        assert result("takeover-typed") == ""
        keys("-k", "Escape")
        visit("invalid")
        assert result("invalid") == ["TypeError", "null", "refused"]
        time.sleep(1)
        assert "taken" not in Page.results, "a page opened a tab on its own"
        visit("waits", opens=1)
        keys("12")
        visit("arrived", new_tab=True)
        assert result("waits") == "NotAllowedError"
        keys("34")
        assert result("arrived") == ""
        keys("-k", "Escape")

        # A page's dialogs don't get it either.
        visit("dialogs", opens=1)
        keys("12")
        assert result("said") == [None, False]
        result("login")
        waiting = count("wait")
        keys("34", "-k", "Return")
        wait_for(lambda: count("wait") > waiting, "the whole PIN to reach the key")
        keys("-k", "Escape")
        assert result("dialogs") == "NotAllowedError"

        # Nor do the choosers a key press lets it open. The key that made the page
        # ask isn't taken for the start of the PIN.
        for kind in ("file", "color"):
            visit("chooser#" + kind)
            time.sleep(1)
            opened = count("open")
            keys("i")
            assert result("clicked") is True
            wait_for(lambda: count("open") > opened, "the page to ask")
            time.sleep(1)
            waiting = count("wait")
            keys("1234", "-k", "Return")
            wait_for(lambda: count("wait") > waiting, f"the PIN, not the {kind} chooser")
            keys("-k", "Escape")
            assert result("chooser") == "NotAllowedError"

            # One that's open already keeps the page from asking, until it's closed.
            opened = count("open")
            visit("chosen#" + kind)
            time.sleep(1)
            keys("i")
            assert result("chosen") == "NotAllowedError"
            assert count("open") == opened, kind
            compositor = next(runtime.glob("sway-ipc.*.sock"))
            sp.run(["swaymsg", "-s", str(compositor), '[title="Select|Pick|Colou?r"] kill'], env=env, check=True)
            time.sleep(1)
            visit("waits", opens=1)
            keys("-k", "Escape")
            assert result("waits") == "NotAllowedError"

        # An answer that doesn't fit the request isn't passed on.
        for how in ("site", "untouched", "unverified", "credential"):
            wrong.write_text(how)
            visit("strict#" + alice, opens=1)
            pin_and_touch()
            assert result("strict") == {"error": "NotAllowedError"}, how
            keys("-k", "Escape")
            if how != "credential":
                visit("make", opens=1)
                pin_and_touch()
                assert result("make") == {"error": "NotAllowedError"}, how
                keys("-k", "Escape")
        wrong.unlink()
        visit("strict#" + alice, opens=1)
        pin_and_touch()
        verify(result("strict")["ok"], alice_key)

        # After Esc the page can't ask again until the user does something.
        visit("again", opens=1)
        opened = count("open")
        keys("-k", "Escape")
        assert result("cancelled") == {"error": "NotAllowedError"}
        assert result("again") == {"error": "NotAllowedError"}
        assert count("open") == opened
        keys("i")
        wait_for(lambda: count("open") > opened, "the request after a key press")
        time.sleep(0.7)
        keys("-k", "Escape")
        assert result("after-key") == {"error": "NotAllowedError"}

        # Esc while the key waits for a touch reaches the key.
        visit("get#" + alice, opens=1)
        waiting = count("wait")
        keys("1234", "-k", "Return")
        wait_for(lambda: count("wait") > waiting, "the PIN to be taken")
        keys("-k", "Escape")
        assert result("get") == {"error": "NotAllowedError"}
        wait_for(lambda: count("cancelled"), "the key to be told")

        plugged.write_text("0")
        opened = count("open")
        visit("get#" + alice)
        time.sleep(1.5)
        plugged.write_text("1")
        wait_for(lambda: count("open") > opened, "the key plugged in later")
        time.sleep(0.7)
        pin_and_touch()
        verify(result("get")["ok"], alice_key)

        wait_for(lambda: count("close") == count("open"), "every key to be closed")

    with open(home / "sway.err", "w") as err, sp.Popen(
        ["sway", "-c", str(home / "sway.conf")], env=env, stderr=err
    ) as compositor:
        try:
            display = lambda: next((p.name for p in runtime.glob("wayland-*") if p.suffix != ".lock"), None)
            wait_for(display, "sway to start")
            env["WAYLAND_DISPLAY"] = quill_env["WAYLAND_DISPLAY"] = display()
            config.write_text("[security_keys]\nenabled = true\n")
            with launch():
                security_keys()
            assert "9999" not in errors.read_text(), "a PIN was logged"
            config.write_text("[search]\n")
            with launch():
                visit("off")
                assert result("off") == ["undefined", "undefined"], "off by default"
        except BaseException:
            for name in ("fake.log", "sway.err", "quill.err"):
                print(f"--- {name}", (home / name).read_text()[-3000:] if (home / name).exists() else "", sep="\n")
            raise
        finally:
            compositor.terminate()


def main():
    binary = str(Path(sys.argv[1]).resolve())
    server = ThreadingHTTPServer(("127.0.0.1", 0), Page)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    with tempfile.TemporaryDirectory(prefix="quill-", ignore_cleanup_errors=True) as home:
        home = Path(home)
        (home / "sway.conf").write_text("output HEADLESS-1 resolution 900x500\nxwayland disable\n")
        check(binary, home, f"http://localhost:{server.server_port}")
    print("security keys: ok")


if __name__ == "__main__":
    main()
