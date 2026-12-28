#!/usr/bin/env python3
"""python3 -I scripts/licenses.py DEST

Writes quill's licence and THIRD-PARTY.txt, the notices of everything that is
built into quill and quill-passkey or shipped with them, into the folder DEST.
Fails if a crate has a licence that nobody has looked at yet."""

import json
import re
import subprocess
import sys
from collections import defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
# Fine to ship in a program under the MIT licence, given their notices. pxp's
# LGPL has terms of its own: see INTRO.
KNOWN = {
    "0BSD", "Apache-2.0", "BSD-1-Clause", "BSD-2-Clause", "BSD-3-Clause",
    "BSL-1.0", "CC0-1.0", "ISC", "LLVM-exception", "MIT", "MIT-0", "MPL-2.0",
    "Unicode-3.0", "Unlicense", "Zlib",
}
NOTICE = re.compile(r"(licen[cs]e|copying|copyright|notice|unlicense)", re.I)

INTRO = """\
quill and its passkey helper, quill-passkey, are under the MIT licence: see
LICENSE. They contain or come with the work of others, listed here.


pxp, in quill-passkey only
--------------------------
quill-passkey uses the library pxp 0.1.0, by Alfie Fresta and Martin
Sirringhaus, which is under the GNU Lesser General Public License, version 2.1
or later. Its text is below. You may change pxp, and reverse engineer
quill-passkey to debug such changes. The source of quill-passkey, with the
changed copy of pxp it is built from (passkey-helper/vendor/pxp; the changes
are in passkey-helper/vendor/pxp-quill.patch), is in quill's repository, under
the tag of each release: https://github.com/matijazezelj/quill
To use another pxp, change that folder, run "cargo build --release" in
passkey-helper and replace the installed quill-passkey.


Public Suffix List, in quill-passkey, and on macOS in quill too
---------------------------------------------------------------
Under the Mozilla Public License 2.0, https://mozilla.org/MPL/2.0/. The source
is passkey-helper/public_suffix_list.dat in quill's repository, unchanged from
https://publicsuffix.org/list/public_suffix_list.dat


Content-blocking lists
----------------------
Separate data files that quill reads, not under the MIT licence. Converted by
https://github.com/bnema/ublock-webkit-filters (GPL-3.0), at the tag in
blocklists.lock; scripts/fetch-blocklists.sh, in quill's repository, then drops
the hiding rules that apply to every site.
- EasyList and EasyPrivacy, by The EasyList authors (https://easylist.to/):
  GPL-3.0-or-later or CC-BY-SA-3.0-or-later,
  https://easylist.to/pages/licence.html
- uBlock filters (https://github.com/uBlockOrigin/uAssets): GPL-3.0
- Peter Lowe's list (https://pgl.yoyo.org/adservers/): McRae General Public
  License, https://pgl.yoyo.org/license/, which forbids commercial use. Leave
  this list out of anything you sell.
The GPL's text: https://www.gnu.org/licenses/gpl-3.0.txt


Rust's standard library
-----------------------
By The Rust Project contributors, under the MIT licence or Apache License 2.0:
https://www.rust-lang.org/policies/licenses
"""


def shipped(manifest, target):
    """The crates built into the program, without those only used to build it."""
    command = [
        "cargo", "metadata", "--locked", "--format-version", "1",
        "--filter-platform", target, "--manifest-path", str(manifest),
    ]
    data = json.loads(subprocess.run(command, check=True, stdout=subprocess.PIPE).stdout)
    packages = {p["id"]: p for p in data["packages"]}
    nodes = {n["id"]: n for n in data["resolve"]["nodes"]}
    root = data["resolve"]["root"]
    seen, todo = {root}, [root]
    while todo:
        for dep in nodes[todo.pop()]["deps"]:
            if dep["pkg"] not in seen and any(k["kind"] is None for k in dep["dep_kinds"]):
                seen.add(dep["pkg"])
                todo.append(dep["pkg"])
    return [packages[i] for i in seen - {root}]


def main():
    dest = Path(sys.argv[1])
    if sys.platform == "darwin":
        target = "aarch64-apple-darwin"
    else:
        rustc = subprocess.run(["rustc", "-vV"], check=True, stdout=subprocess.PIPE, text=True)
        target = re.search(r"^host: (.+)$", rustc.stdout, re.M).group(1)

    crates = {}
    for folder in ("", "passkey-helper"):
        for p in shipped(ROOT / folder / "Cargo.toml", target):
            crates[p["name"], p["version"]] = p

    # Texts that differ only in their line breaks count as one.
    listed, texts, users = [], {}, defaultdict(list)
    for (name, version), p in sorted(crates.items()):
        licence = p["license"] or ""
        ids = set(re.findall(r"[\w.-]+", licence)) - {"OR", "AND", "WITH"}
        if name == "pxp":
            assert licence == "LGPL-2.1-or-later", licence
        elif not ids or ids - KNOWN:
            sys.exit(f"{name} {version}: look at its licence first: {licence or 'none given'}")
        source = p["repository"] or f"https://crates.io/crates/{name}/{version}"
        by = ", ".join(re.sub(r"\s*<[^>]*>", "", a) for a in p["authors"])
        listed.append(f"{name} {version}: {licence}\n  {source}" + (f"\n  by {by}" if by else ""))
        if "MPL-2.0" in ids:
            listed[-1] += f"\n  unchanged source: https://crates.io/crates/{name}/{version}"
        has_text = False
        for f in sorted(Path(p["manifest_path"]).parent.iterdir()):
            if f.is_file() and NOTICE.match(f.name):
                text = f.read_text("utf-8", "replace").replace("\r\n", "\n").strip("\n")
                key = " ".join(text.split())
                texts.setdefault(key, text)
                users[key].append(f"{name} {version}")
                has_text = True
        if not has_text:
            if "MIT" not in ids:
                sys.exit(f"{name} {version} comes without the text of its licence")
            listed[-1] += "\n  no licence file of its own; the MIT licence's terms are in LICENSE"

    if target.endswith("-darwin"):
        # Linked into quill by build.rs; Linux packages use the system's.
        for f in sorted((ROOT / "target/libfido2/licenses").iterdir()):
            text = f.read_text("utf-8").strip("\n")
            key = " ".join(text.split())
            texts.setdefault(key, text)
            users[key].append(f"{f.name}, in quill on macOS")

    rule = "=" * 78
    parts = [INTRO, "\nRust crates\n-----------\n" + "\n".join(listed) + "\n"]
    for key, names in sorted(users.items(), key=lambda u: u[1]):
        names = ", ".join(dict.fromkeys(names))
        parts.append(f"\n{rule}\n{names}\n{rule}\n\n{texts[key]}\n")
    dest.mkdir(parents=True, exist_ok=True)
    (dest / "LICENSE").write_bytes((ROOT / "LICENSE").read_bytes())
    (dest / "THIRD-PARTY.txt").write_text("".join(parts), "utf-8")
    print(f"licences of {len(crates)} crates in {dest}")


main()
