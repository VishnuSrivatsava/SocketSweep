"""Build a static Pages artifact from gh release view --json tagName,assets."""
import json
import shutil
import sys
from html import escape
from pathlib import Path

root = Path(__file__).resolve().parent
out = Path(sys.argv[1])
out.mkdir(parents=True, exist_ok=True)
release = json.load(sys.stdin)
page = (root / "index.html").read_text().replace("{{version}}", escape(release["tagName"]))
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
for file in ["map.js", "style.css", "../assets/socket_sweep_mark.png", "../assets/tree.png"]:
    shutil.copy(root / file, out)
# The fonts the desktop app bundles; the OFL requires their license files to ship alongside.
(out / "fonts").mkdir(exist_ok=True)
for file in ["../src/assets/fonts/inter-latin.woff2", "../src/assets/fonts/jetbrains-mono-latin.woff2",
             "../public/font-licenses/inter-OFL.txt", "../public/font-licenses/jetbrainsmono-OFL.txt"]:
    shutil.copy(root / file, out / "fonts")
