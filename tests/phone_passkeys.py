"""Linux: cargo build --locked && python3 tests/phone_passkeys.py target/debug/quill [quill-passkey]

Passkeys on a phone, end to end, with a stand-in for quill-passkey that signs
like a phone would. With the real program's path as well, also checks how quill
gets on with that, up to the QR code. Needs what security_keys.py needs. No
phone is involved, and the real program only scans for one briefly.
"""

import json
import os
import shutil
import socket
import subprocess as sp
import sys
import tempfile
import threading
import time
from contextlib import contextmanager
from http.server import ThreadingHTTPServer
from pathlib import Path

from cryptography.hazmat.primitives import serialization

import security_keys as base
from security_keys import PAGES, Page, decode, result, verify, wait_for

# Runs with an empty environment, like the real one, so it finds its files from
# where it is. Does what the file `phone` says, once there is one.
STAND_IN = '''#!/usr/bin/python3
import base64, hashlib, json, os, select, sys, time
from pathlib import Path
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec

home = Path(__file__).resolve().parents[2]
encode = lambda b: base64.urlsafe_b64encode(b).rstrip(b"=").decode()
def log(text):
    with open(home / "helper.log", "a") as f:
        f.write(text + "\\n")
def say(event, **more):
    print(json.dumps(dict(event=event, **more)), flush=True)

request = json.loads(sys.stdin.buffer.readline())
log("request " + json.dumps(request))
log("env " + json.dumps([k for k in os.environ if k != "LC_CTYPE"]) + json.dumps(sys.argv[1:]))
asked = request["ceremony"]
size = 33
bits = bytes(i % 251 for i in range((size * size + 7) // 8))
say("qr", site="localhost", size=size, modules=base64.b64encode(bits).decode())
phone = home / "phone"
while not phone.exists():
    if select.select([sys.stdin.buffer], [], [], 0.05)[0] and not sys.stdin.buffer.read(1):
        log("cancelled")
        say("failed", error="NotAllowedError", reason="cancelled")
        sys.exit()
does = phone.read_text()
phone.unlink()
if does == "crash":
    os._exit(1)
say("connecting")
time.sleep(0.3)
say("approve")
time.sleep(0.3)
if does == "decline":
    say("failed", error="NotAllowedError", reason="declined")
    sys.exit()
key = ec.derive_private_key(0x42, ec.SECP256R1())
client_data = json.dumps({"type": "webauthn." + asked["type"], "challenge": asked["challenge"],
    "origin": request["origin"], "crossOrigin": False}, separators=(",", ":")).encode()
data = hashlib.sha256(b"localhost").digest() + bytes([5, 0, 0, 0, 0])
answer = dict(id=encode(b"phone"), clientDataJSON=encode(client_data), authenticatorData=encode(data))
if asked["type"] == "create":
    der = key.public_key().public_bytes(serialization.Encoding.DER, serialization.PublicFormat.SubjectPublicKeyInfo)
    answer.update(attestationObject=encode(b"attestation"), publicKey=encode(der), publicKeyAlgorithm=-7,
        resident=True, transports=["hybrid", "internal"])
else:
    signature = key.sign(data + hashlib.sha256(client_data).digest(), ec.ECDSA(hashes.SHA256()))
    answer.update(signature=encode(signature), userHandle=encode(b"ann"))
say("done", response=answer)
log("answered")
'''

PAGES["button"] = """const b = document.createElement("button");
    b.textContent = "Sign in";
    b.onclick = () => report("button", () => get());
    document.body.replaceChildren(b);
    report("cancelled", () => get())"""
# After Esc, tries again from a new document: reloaded, or in a tab of its own.
PAGES["reload"] = """const n = Number(sessionStorage.asked ?? 0) + 1;
    sessionStorage.asked = n;
    report("reload" + n, () => get()).then(() => {
      if (n === 1) location.reload();
      else addEventListener("keyup", () => report("reload-key", () => get()), { once: true });
    })"""
PAGES["popup"] = """report("cancelled", () => get()).then(() => open("/popped"))"""
PAGES["popped"] = """report("popped", () => get())"""
PAGES["leave-asking"] = """get().catch(() => {}); later(3500, () => { location = "/arrived-asking"; })"""
PAGES["arrived-asking"] = """report("arrived-asking", () => get())"""
PAGES["blank"] = """post("blank", 1)"""
PAGES["capabilities"] = """PublicKeyCredential.getClientCapabilities().then((c) => post("capabilities", c.hybridTransport))"""


def check(binary, real, home, origin):
    runtime = home / "run"
    runtime.mkdir(mode=0o700)
    (home / "bin").mkdir()
    (home / "lib/quill").mkdir(parents=True)
    quill, helper = home / "bin/quill", home / "lib/quill/quill-passkey"
    shutil.copy(binary, quill)
    log, phone, fake_keys = home / "helper.log", home / "phone", home / "keys"
    log.touch()
    fake_keys.write_text("0")
    (home / "fake.log").touch()
    base.build_fake_fido2(home)
    outside = ("WAYLAND_DISPLAY", "DISPLAY", "SWAYSOCK", "DBUS_SESSION_BUS_ADDRESS")
    env = {k: v for k, v in os.environ.items() if k not in outside}
    env.update(
        HOME=str(home), XDG_DATA_HOME=str(home / "data"), XDG_CACHE_HOME=str(home / "cache"),
        XDG_CONFIG_HOME=str(home / "config"), XDG_RUNTIME_DIR=str(runtime),
        WLR_BACKENDS="headless", WLR_LIBINPUT_NO_DEVICES="1", WLR_RENDERER="pixman",
        WEBKIT_DISABLE_DMABUF_RENDERER="1", GDK_BACKEND="wayland",
    )
    quill_env = dict(
        env, LD_LIBRARY_PATH=str(home), FAKE_LOG=str(home / "fake.log"), FAKE_KEYS=str(fake_keys),
        FAKE_TOUCH=str(home / "touch"),
    )
    profile = home / "data/quill"
    profile.mkdir(parents=True)
    config, sock, errors = profile / "config.toml", profile / "ctl.sock", home / "quill.err"

    def count(event):
        return sum(line.startswith(event) for line in log.read_text().splitlines())

    def keys(*args):
        # Each run brings its own keyboard and keymap, and the first key can get
        # lost while quill takes them in: let that be a Shift.
        first = ["-s", "300", "-k", "Shift_L", "-s", "300"]
        sp.run(["wtype", *first, *args], env=env, check=True, timeout=10)

    def open_page(page):
        with socket.socket(socket.AF_UNIX) as conn:
            conn.settimeout(5)
            conn.connect(str(sock))
            conn.sendall(json.dumps(dict(id=1, cmd="open", url=f"{origin}/{page}")).encode() + b"\n")
            reply = json.loads(conn.makefile().readline())
            assert reply["ok"], reply

    def visit(page):
        """Opens a page, and waits until its request has reached the helper."""
        before = count("request")
        open_page(page)
        wait_for(lambda: count("request") > before, f"{page} to ask")
        time.sleep(0.7)

    def screenshot(name):
        if os.environ.get("SCREENSHOTS") and shutil.which("grim"):
            sp.run(["grim", os.path.join(os.environ["SCREENSHOTS"], name + ".png")], env=env, check=True)

    @contextmanager
    def launch(settings):
        config.write_text(settings)
        with open(errors, "a") as err, sp.Popen(
            ["dbus-run-session", "--", str(quill)], env=quill_env, stderr=err
        ) as app:
            try:
                wait_for(sock.exists, "quill to start")
                time.sleep(1.5)
                Page.results.pop("blank", None)
                yield
                # The next launch opens this page again, so not one that asks.
                open_page("blank")
                result("blank")
                time.sleep(1.5)
                keys("-M", "ctrl", "q", "-m", "ctrl")
                assert app.wait(timeout=10) == 0
            finally:
                if app.poll() is None:
                    app.terminate()

    def passkeys():
        open_page("capabilities")
        assert result("capabilities") is True

        visit("alice")
        screenshot("qr")
        phone.write_text("approve")
        reply = result("alice")
        made = reply["ok"]
        assert reply["instance"]
        assert made["response"]["transports"] == ["hybrid", "internal"]
        assert made["clientExtensionResults"] == {"credProps": {"rk": True}}
        key = serialization.load_der_public_key(decode(reply["der"]))
        lines = log.read_text().splitlines()
        request = json.loads(lines[0].split(" ", 1)[1])
        assert request["v"] == 1 and request["origin"] == origin
        assert request["ceremony"]["user_name"] == "alice"
        assert lines[1] == "env [][]", "nothing from the environment, no arguments"

        visit("get#" + made["id"])
        phone.write_text("approve")
        login = result("get")["ok"]
        client_data = verify(login, key)
        assert (client_data["type"], client_data["origin"]) == ("webauthn.get", origin)
        assert decode(login["response"]["userHandle"]) == b"ann"

        # The page isn't told why it failed.
        for does in ("decline", "crash"):
            visit("discover")
            phone.write_text(does)
            assert result("discover") == {"error": "NotAllowedError"}
            screenshot(does)
            keys("-k", "Escape")

        # The page can say it's from elsewhere, but quill says where it is.
        visit("forged")
        last = [l for l in log.read_text().splitlines() if l.startswith("request")][-1]
        assert json.loads(last.split(" ", 1)[1])["origin"] == origin
        keys("-k", "Escape")
        assert result("forged")["error"] == "NotAllowedError"
        asked = count("request")
        open_page("frame")
        assert result("inner") == "undefined"
        assert count("request") == asked

        # Withdrawn by the page, or left: the helper is told, and what's typed
        # doesn't land in the page.
        cancelled = count("cancelled")
        visit("abort")
        assert result("abort") == {"error": "AbortError"}
        wait_for(lambda: count("cancelled") == cancelled + 1, "the helper to be told")
        keys("12")
        assert result("abort-typed") == ""
        keys("-k", "Escape")
        visit("leave")
        wait_for(lambda: count("cancelled") == cancelled + 2, "the helper to be told")
        keys("34")
        assert result("arrived") == ""
        keys("-k", "Escape")

        # The page it went to can't ask on its own. What quill still shows about
        # the old request, or about one that failed, doesn't keep a new tab from
        # asking, and Esc then ends the new request.
        visit("leave-asking")
        asked = count("request")
        assert result("arrived-asking") == {"error": "NotAllowedError"}
        assert count("request") == asked
        visit("discover")
        screenshot("after-leave")
        phone.write_text("decline")
        assert result("discover") == {"error": "NotAllowedError"}
        visit("discover")
        phone.write_text("approve")
        assert "ok" in result("discover")
        cancelled = count("cancelled")
        visit("abort")
        assert result("abort") == {"error": "AbortError"}
        wait_for(lambda: count("cancelled") == cancelled + 1, "the helper to be told")
        visit("discover")
        keys("-k", "Escape")
        assert result("discover") == {"error": "NotAllowedError"}
        wait_for(lambda: count("cancelled") == cancelled + 2, "the helper to be told")

        # After Esc the page can't ask again until the user does something.
        visit("again")
        asked = count("request")
        keys("-k", "Escape")
        assert result("cancelled") == {"error": "NotAllowedError"}
        assert result("again") == {"error": "NotAllowedError"}
        assert count("request") == asked
        keys("i")
        wait_for(lambda: count("request") > asked, "the request after a key press")
        time.sleep(0.7)
        keys("-k", "Escape")
        assert result("after-key") == {"error": "NotAllowedError"}

        # Nor from a new document, until the user does something there.
        visit("reload")
        asked = count("request")
        keys("-k", "Escape")
        assert result("reload1") == {"error": "NotAllowedError"}
        assert result("reload2") == {"error": "NotAllowedError"}
        assert count("request") == asked, "asked again after reloading"
        keys("i")
        wait_for(lambda: count("request") > asked, "the request after a key press")
        time.sleep(0.7)
        keys("-k", "Escape")
        assert result("reload-key") == {"error": "NotAllowedError"}
        visit("popup")
        asked = count("request")
        keys("-k", "Escape")
        assert result("cancelled") == {"error": "NotAllowedError"}
        time.sleep(2)
        assert "popped" not in Page.results, "a page opened a tab on its own"
        assert count("request") == asked, "asked again from a new tab"

        # A link hint counts as doing something. No Shift first, as in keys():
        # the page would see it. If the first key gets lost, the rest still works.
        visit("button")
        asked = count("request")
        keys("-k", "Escape")
        assert result("cancelled") == {"error": "NotAllowedError"}
        hint = ["-s", "300", "f", "-s", "300", "-k", "Escape", "-s", "300", "f", "-s", "300", "a"]
        sp.run(["wtype", *hint], env=env, check=True, timeout=10)
        wait_for(lambda: count("request") > asked, "the request after a link hint")
        time.sleep(0.7)
        keys("-k", "Escape")
        assert result("button") == {"error": "NotAllowedError"}

        # Another tab in front ends it too.
        cancelled = count("cancelled")
        visit("discover")
        keys("-M", "ctrl", "t", "-m", "ctrl")
        time.sleep(0.3)
        if count("cancelled") == cancelled:
            keys("-k", "Escape")
        assert result("discover") == {"error": "NotAllowedError"}

    def phone_or_key():
        asked = count("request")
        open_page("discover")
        time.sleep(1.5)
        screenshot("choice")
        assert count("request") == asked, "nothing starts before the user chose"
        keys("-k", "Return")
        wait_for(lambda: count("request") > asked, "the phone to be chosen")
        phone.write_text("approve")
        assert "ok" in result("discover")

        open_page("discover")
        time.sleep(1.5)
        keys("-k", "Down", "-k", "Return")
        time.sleep(1)
        screenshot("key")
        assert count("request") == asked + 1, "a security key was chosen"
        keys("-k", "Escape")
        assert result("discover") == {"error": "NotAllowedError"}

        open_page("discover")
        time.sleep(1.5)
        keys("-k", "Escape")
        assert result("discover") == {"error": "NotAllowedError"}
        assert count("request") == asked + 1

    def real_helper():
        open_page("foreign")
        assert result("foreign") == {"error": "SecurityError"}
        keys("-k", "Escape")
        open_page("discover")
        time.sleep(1)
        screenshot("real")
        keys("-k", "Escape")
        assert result("discover") == {"error": "NotAllowedError"}

    with open(home / "sway.err", "w") as err, sp.Popen(
        ["sway", "-c", str(home / "sway.conf")], env=env, stderr=err
    ) as compositor:
        try:
            display = lambda: next((p.name for p in runtime.glob("wayland-*") if p.suffix != ".lock"), None)
            wait_for(display, "sway to start")
            env["WAYLAND_DISPLAY"] = quill_env["WAYLAND_DISPLAY"] = display()
            on = "[passkeys]\nenabled = true\n"
            with launch(on):
                open_page("off")
                assert result("off") == ["undefined", "undefined"], "off without the helper"
            helper.write_text(STAND_IN)
            helper.chmod(0o755)
            with launch(on):
                passkeys()
            with launch(on + "[security_keys]\nenabled = true\n"):
                phone_or_key()
            with launch("[search]\n"):
                open_page("off")
                assert result("off") == ["undefined", "undefined"], "off by default"
            if real:
                shutil.copy(real, helper)
                with launch(on):
                    real_helper()
            # The start of the stand-in's code, and any message with a code in it.
            said = errors.read_text()
            assert "AAECAwQFBgcI" not in said and '"modules"' not in said, "a code was logged"
        except BaseException:
            for name in ("helper.log", "sway.err", "quill.err"):
                print(f"--- {name}", (home / name).read_text()[-3000:] if (home / name).exists() else "", sep="\n")
            raise
        finally:
            compositor.terminate()


def main():
    binary, *real = (str(Path(p).resolve()) for p in sys.argv[1:])
    server = ThreadingHTTPServer(("127.0.0.1", 0), Page)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    with tempfile.TemporaryDirectory(prefix="quill-", ignore_cleanup_errors=True) as home:
        home = Path(home)
        (home / "sway.conf").write_text("output HEADLESS-1 resolution 900x500\nxwayland disable\n")
        check(binary, real[0] if real else None, home, f"http://localhost:{server.server_port}")
    print("phone passkeys: ok")


if __name__ == "__main__":
    main()
