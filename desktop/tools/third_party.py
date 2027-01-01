"""Makes THIRD_PARTY_LICENSES.md: every library that is built into the apps for Mac, Windows and Linux, with its license texts.

Run in desktop/ after a change of Cargo.lock: python3 tools/third_party.py
"""
import json
import re
import subprocess
from collections import defaultdict
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TARGETS = ["aarch64-apple-darwin", "x86_64-pc-windows-msvc", "x86_64-unknown-linux-gnu"]
NAMES = re.compile(r"(licen[sc]e|copying|notice|unlicense|copyright)", re.I)
MIT = """Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation
files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy,
modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software
is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF
MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE
LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN
CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE."""
MODELS_DEV = "https://raw.githubusercontent.com/anomalyco/models.dev/dev/LICENSE"


def cargo(*args: str) -> str:
    return subprocess.run(["cargo", *args, "--locked"], cwd=ROOT, check=True, capture_output=True, text=True).stdout


def texts(folder: Path) -> list[str]:
    found = [f for f in sorted(folder.rglob("*")) if f.is_file() and NAMES.match(f.name) and f.suffix.lower() in ("", ".md", ".txt", ".mit", ".bsd")]
    return [f.read_text(encoding="utf-8", errors="replace").strip() for f in found if f.stat().st_size < 200_000]


def main() -> None:
    packages = {(p["name"], p["version"]): p for p in json.loads(cargo("metadata", "--format-version", "1"))["packages"]}
    with ThreadPoolExecutor() as pool:
        trees = pool.map(lambda t: cargo("tree", "-e", "normal", "-p", "bot-harness", "--target", t, "--prefix", "none", "-f", "{p}"), TARGETS)
    used = {(line.split()[0], line.split()[1].lstrip("v")) for tree in trees for line in tree.splitlines() if line.strip()}
    used = sorted(k for k in used if packages[k]["source"])  # without our own crates

    by_text, without, first = defaultdict(list), [], {}  # texts that differ only in their line breaks count as one
    for key in used:
        found = texts(Path(packages[key]["manifest_path"]).parent)
        for text in {first.setdefault(" ".join(t.split()), t): None for t in found}:
            by_text[text].append(" ".join(key))
        if not found:
            without.append(key)
    models_dev = subprocess.run(["curl", "-fsSL", MODELS_DEV], check=True, capture_output=True, text=True).stdout.strip()
    by_text[models_dev].append("the model catalogue of models.dev")

    out = ["# Third-party licenses", "",
           "Libraries that are built into the Bot Harness apps. Made by `tools/third_party.py` from `Cargo.lock`. Bot Harness itself is",
           "under the [Apache License 2.0](../LICENSE).", "",
           "The libraries under MPL-2.0 are used unchanged; their source is at the address in the table. The AppImage for Linux also",
           "carries unchanged system libraries of Ubuntu 22.04 such as WebKitGTK and GTK (LGPL and others), whose source and licenses are at",
           "<https://packages.ubuntu.com/jammy/>.", "", "| Library | Version | License | Source |", "|---|---|---|---|"]
    for key in used:
        p = packages[key]
        out.append(f"| {key[0]} | {key[1]} | {p['license'] or 'see below'} | {p['repository'] or 'https://crates.io/crates/' + key[0]} |")
    if without:
        out += ["", "These packages carry no license file of their own, so the license in the table applies: "
                + ", ".join(" ".join(k) for k in without) + "."]
        by_text[MIT] += [f"{' '.join(k)} (copyright: its authors)" for k in without if "MIT" in (packages[k]["license"] or "")]
    out += ["", "## License texts"]
    for text, names in sorted(by_text.items(), key=lambda x: (-len(x[1]), x[1])):
        fence = "~" * 4
        out += ["", "For " + ", ".join(names) + ":", "", fence + "text", text, fence]
    (ROOT / "THIRD_PARTY_LICENSES.md").write_text("\n".join(out) + "\n", encoding="utf-8")
    print(len(used), "libraries,", len(by_text), "texts,", len(without), "without a text:", [k[0] for k in without])


if __name__ == "__main__":
    main()
