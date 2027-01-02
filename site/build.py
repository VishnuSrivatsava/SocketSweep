"""Build a static Pages artifact from gh release view --json tagName,assets."""
import argparse
import json
import shutil
import sys
from html import escape
from pathlib import Path

APP_SUFFIXES = (".exe", ".msi", ".dmg", ".AppImage", ".deb")

parser = argparse.ArgumentParser()
parser.add_argument("out", type=Path)
parser.add_argument("--releases", type=Path, required=True)
parser.add_argument("--stars", type=int, required=True)
args = parser.parse_args()

if args.stars <= 0:
    raise SystemExit(f"Invalid star count: {args.stars}")

pages = json.loads(args.releases.read_text(encoding="utf-8"))
if not isinstance(pages, list) or not all(isinstance(page, list) for page in pages):
    raise SystemExit("Expected --paginate --slurp releases array")
releases = [item for page in pages for item in page]
downloads = sum(
    int(asset["download_count"])
    for item in releases
    if not item.get("draft") and not item.get("prerelease")
    for asset in item.get("assets", [])
    if asset["name"].endswith(APP_SUFFIXES)
)
if downloads <= 0:
    raise SystemExit(f"Invalid download count: {downloads}")

root = Path(__file__).resolve().parent
out = args.out
out.mkdir(parents=True, exist_ok=True)
release = json.load(sys.stdin)
page = (
    (root / "index.html")
    .read_text(encoding="utf-8")
    .replace("{{version}}", escape(release["tagName"]))
    .replace("{{downloads}}", f"{downloads:,}")
    .replace("{{stars}}", f"{args.stars:,}")
)
for name, suffix in {
    "x64": "_x64-setup.exe",
    "arm64": "_arm64-setup.exe",
    "mac": "_universal.dmg",
    "appimage": "_amd64.AppImage",
    "deb": "_amd64.deb",
}.items():
    url, = [a["url"] for a in release["assets"] if a["name"].endswith(suffix)]
    page = page.replace("{{" + name + "}}", escape(url))
(out / "index.html").write_text(page)
for file in ["map.js", "style.css", "socket_sweep_mark_96.png", "../assets/tree.png"]:
    shutil.copy(root / file, out)
# The fonts the desktop app bundles; the OFL requires their license files to ship alongside.
(out / "fonts").mkdir(exist_ok=True)
for file in ["../src/assets/fonts/inter-latin.woff2", "../src/assets/fonts/jetbrains-mono-latin.woff2",
             "../public/font-licenses/inter-OFL.txt", "../public/font-licenses/jetbrainsmono-OFL.txt"]:
    shutil.copy(root / file, out / "fonts")
