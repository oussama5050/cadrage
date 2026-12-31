"""Writes THIRD-PARTY-LICENSES.txt: the licences of every crate in the program.

Run it from the project folder after changing dependencies.
"""

import json
import subprocess
from pathlib import Path

NAMES = ("license", "licence", "copying", "notice", "unlicense")
OUTPUT = Path("THIRD-PARTY-LICENSES.txt")

metadata = json.loads(
    subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--locked",
         "--filter-platform", "x86_64-pc-windows-msvc"],
        check=True, capture_output=True, encoding="utf8",
    ).stdout
)
texts: dict[str, list[str]] = {}
without: list[str] = []
for package in sorted(metadata["packages"], key=lambda package: package["name"]):
    if package["source"] is None:
        continue
    title = f"{package['name']} {package['version']} ({package['license']})"
    folder = Path(package["manifest_path"]).parent
    files = [file for file in sorted(folder.iterdir()) if file.is_file() and file.name.lower().startswith(NAMES)]
    if not files:
        without.append(f"{title} {package['repository'] or ''}")
    for file in files:
        text = file.read_text(encoding="utf8", errors="replace").strip()
        texts.setdefault(text, []).append(title)

rule = "=" * 80
parts = ["Cadrage uses the following open source software."]
parts += [f"{rule}\n" + "\n".join(titles) + f"\n{rule}\n\n{text}" for text, titles in texts.items()]
parts.append(f"{rule}\nThese name their licence without including its text:\n{rule}\n\n" + "\n".join(without))
OUTPUT.write_text("\n\n".join(parts) + "\n", encoding="utf8", newline="\n")
print(f"{OUTPUT}: {len(texts)} texts, {len(without)} crates without one")
