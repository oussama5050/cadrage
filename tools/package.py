"""Builds the setup and the portable copy into the folder dist.

Run it from the project folder. It needs Node.js for the Tauri command line, which can also be
given as arguments: python tools/package.py node path/to/tauri.js
"""

import os
import shutil
import subprocess
import sys
import tomllib
from pathlib import Path
from zipfile import ZIP_DEFLATED, ZipFile

# Compiled files name the source folders. These replace the private part of those paths.
CARGO_HOME = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo"))
HIDDEN_PATHS = {CARGO_HOME: "cargo", Path.cwd(): "cadrage"}

# Apart from the usual builds, because other compiler flags compile everything again.
TARGET = Path("target/package").resolve()

# `portable.txt` beside the program makes it keep its settings in the folder `data` there.
NOTE = """This copy of Cadrage needs no installation.
Extract the whole folder and open cadrage.exe.

Settings and history stay in the folder "data" beside the program. Delete this file, and the
program uses the same settings as an installed copy instead.
Videos go to Videos\\Cadrage and screenshots to Pictures\\Cadrage. Both can be changed.

Cadrage is free software under the GNU General Public License, version 3, in LICENSE.txt. Its
source code is at https://github.com/oussama5050/cadrage

Cadrage needs Microsoft Edge WebView2, which is part of Windows 11 and of most Windows 10
computers.
"""

command = sys.argv[1:] or [shutil.which("npx") or "npx", "--yes", "@tauri-apps/cli@2"]
flags = [f"--remap-path-prefix={path}={name}" for path, name in HIDDEN_PATHS.items()]
subprocess.run(
    [*command, "build"],
    check=True,
    cwd="crates/recorder-app",
    env=os.environ | {"CARGO_ENCODED_RUSTFLAGS": "\x1f".join(flags), "CARGO_TARGET_DIR": str(TARGET)},
)
program = TARGET / "release" / "cadrage.exe"
if str(Path.home()).encode() in program.read_bytes():
    sys.exit("the program still names the home folder of this computer")

version = tomllib.loads(Path("Cargo.toml").read_text(encoding="utf8"))["workspace"]["package"]["version"]
output = Path("dist") / f"Cadrage_{version}_x64-portable.zip"
output.parent.mkdir(exist_ok=True)
setup = f"Cadrage_{version}_x64-setup.exe"
shutil.copy2(TARGET / "release" / "bundle" / "nsis" / setup, output.parent / setup)
with ZipFile(output, "w", ZIP_DEFLATED, compresslevel=9) as archive:
    archive.write(program, "Cadrage/cadrage.exe")
    archive.write("LICENSE", "Cadrage/LICENSE.txt")
    archive.write("THIRD-PARTY-LICENSES.txt", "Cadrage/THIRD-PARTY-LICENSES.txt")
    archive.writestr("Cadrage/portable.txt", NOTE.replace("\n", "\r\n"))
for file in (output.parent / setup, output):
    print(f"{file}: {file.stat().st_size / 1e6:.1f} MB")
