#!/usr/bin/env python3
"""Register a local Slint build on Linux without replacing an installed launcher."""
import argparse
import os
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parents[2]
APP = "foxyxplorer"


def exec_field(binary):
    # Escape for Exec quoting first, then for desktop-entry string decoding.
    path = str(binary)
    if any(ord(c) < 32 for c in path):
        raise SystemExit("Unsupported control character in executable path")
    quoted = "".join("\\" + c if c in '\\"$`' else c for c in path)
    # GIO checks the executable before expanding %% field codes. Keep
    # such a path in the argument position, without invoking a shell.
    prefix = "/usr/bin/env -- " if "%" in path else ""
    return prefix + '"' + quoted.replace("\\", "\\\\").replace("%", "%%") + '"'


def create(path, contents):
    path.parent.mkdir(parents=True, exist_ok=True)
    try:
        with path.open("xb") as out:
            out.write(contents)
    except FileExistsError:
        if path.is_symlink() or path.read_bytes() != contents:
            raise SystemExit(f"Existing file left unchanged: {path}")
    else:
        print(f"Installed {path}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", nargs="?", type=Path,
                        default=ROOT / "target/release/foxy-desktop")
    binary = parser.parse_args().binary.resolve()
    if not sys.platform.startswith("linux"):
        parser.error("Linux only")
    if not binary.is_file() or not os.access(binary, os.X_OK):
        parser.error(f"Build foxy-desktop first or specify an executable: {binary}")

    home = Path(os.environ.get("XDG_DATA_HOME") or Path.home() / ".local/share")
    if not home.is_absolute():
        parser.error("XDG_DATA_HOME must be absolute")
    entry = Path("applications") / f"{APP}.desktop"
    icon = Path("icons/hicolor/256x256/apps") / f"{APP}.png"
    # An Iced package already supplies the shared desktop identity. Do not
    # shadow its launcher with a user entry pointing to a development build.
    system = os.environ.get("XDG_DATA_DIRS") or "/usr/local/share:/usr/share"
    for folder in system.split(os.pathsep):
        if Path(folder).is_absolute() and (Path(folder) / entry).is_file():
            print(f"Using installed launcher: {Path(folder) / entry}")
            return

    launcher = ("[Desktop Entry]\nType=Application\nName=FoxyXplorer\n"
                f"Exec={exec_field(binary)}\nIcon={APP}\n"
                f"StartupWMClass={APP}\nTerminal=false\nCategories=Utility;\n").encode()
    existing = home / entry
    if existing.is_symlink() or (existing.exists() and existing.read_bytes() != launcher):
        raise SystemExit(f"Existing launcher left unchanged: {existing}")
    create(home / icon, (ROOT / "foxy/assets/icon.png").read_bytes())
    create(existing, launcher)


if __name__ == "__main__":
    main()
