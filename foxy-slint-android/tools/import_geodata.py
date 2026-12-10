#!/usr/bin/env python3
"""Transfer explicit desktop geodata to the private A3.1 Android test app."""
import argparse
import io
import os
from pathlib import Path
import re
import subprocess
import tarfile
import tempfile
import uuid

PACKAGE = "org.foxyxplorer.slint.androidtest"
EXTENSIONS = {".gpx", ".plt", ".wpt", ".kml", ".klm", ".fit", ".trk", ".ms"}
MAX_FILE = 256 * 1024 * 1024  # same per-file cap as geometry.rs
MAX_TOTAL = 512 * 1024 * 1024  # additional experimental transfer cap


def collect(data, grids):
    """Match Geometry::load: explicit grids win; directories non-recursive."""
    seen = set()
    result = {"data": [], "grid": []}

    def add(path, role):
        if not path.is_file() or path.suffix.lower() not in EXTENSIONS:
            raise ValueError(f"Not a supported geodata file: {path}")
        key = path.resolve(strict=True)
        if key not in seen:
            seen.add(key)
            result[role].append(path)

    for path in grids:
        add(path, "grid")
    for path in data:
        if path.is_dir():
            for child in sorted(path.iterdir()):
                # Match desktop's non-recursive directory handling; explicit
                # symlink file arguments are allowed, directory links are not.
                if not child.is_symlink() and child.is_file() and child.suffix.lower() in EXTENSIONS:
                    add(child, "data")
        else:
            add(path, "data")
    return result


def adb(*args, **kwargs):
    return subprocess.run(["adb", "shell", "-T", *args], check=True, **kwargs)


def private(*args, **kwargs):
    return adb("run-as", PACKAGE, *args, **kwargs)


def add_bytes(archive, name, data):
    info = tarfile.TarInfo(name)
    info.size = len(data)
    info.mode = 0o600
    archive.addfile(info, io.BytesIO(data))


def transfer(files, stress):
    token = uuid.uuid4().hex
    selected = "stress" if stress else token
    base = "files/geodata"
    pending = f"{base}/pending-{token}"
    directory = f"{base}/{token}"
    total = 0
    # Build the whole bounded archive before changing the device. All archive
    # names are generated ASCII components; the original host files are read-only.
    with tempfile.TemporaryFile() as bundle:
        with tarfile.open(fileobj=bundle, mode="w") as archive:
            for role, paths in files.items():
                for index, path in enumerate(paths):
                    with path.open("rb") as stream:
                        size = os.fstat(stream.fileno()).st_size
                        total += size
                        if not 0 < size <= MAX_FILE or total > MAX_TOTAL:
                            raise ValueError(f"Empty file or import size limit exceeded: {path}")
                        info = tarfile.TarInfo(f"geodata/{token}/{role}/{index:08d}{path.suffix.lower()}")
                        info.size = size
                        info.mode = 0o600
                        archive.addfile(info, stream)
            add_bytes(archive, f"geodata/pending-{token}", (selected + "\n").encode("ascii"))
        private("mkdir", "-p", base)
        # Read the previous pointer only to clean up our own prior generation.
        previous = subprocess.run(["adb", "shell", "-T", "run-as", PACKAGE, "cat", f"{base}/current"],
                                  capture_output=True, text=True).stdout.strip()
        if not stress:
            private("mkdir", "-p", f"{directory}/data", f"{directory}/grid")
        bundle.seek(0)
        # Do not publish a partial transfer. Old current stays intact on error.
        private("tar", "-xf", "-", "-C", "files", stdin=bundle)
        # Stop the old process before activating the new startup dataset.
        adb("am", "force-stop", PACKAGE)
        private("mv", pending, f"{base}/current")
        # Delete only the preceding generation created by this helper, never
        # map caches or host originals. Other app-private paths are untouched.
        if re.fullmatch(r"[0-9a-f]{32}", previous) and previous != selected:
            try:
                private("rm", "-rf", f"{base}/{previous}")
            except subprocess.CalledProcessError:
                print("Warning: old imported dataset could not be removed.")
    print(f"Import OK: mode={'stress' if stress else 'files'} data={len(files['data'])} "
          f"grid={len(files['grid'])} MiB={total / 1048576:.2f}")
    print("The app was stopped. Launch it again from the phone icon.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--data", type=Path, action="append", default=[], metavar="FILE_OR_DIR")
    parser.add_argument("--grid", type=Path, action="append", default=[], metavar="FILE")
    parser.add_argument("--stress", action="store_true", help="restore synthetic scene, remove previous imported dataset")
    args = parser.parse_args()
    if args.stress and (args.data or args.grid):
        parser.error("--stress cannot be combined with --data or --grid")
    try:
        files = collect(args.data, args.grid)
        if not args.stress and not (files["data"] or files["grid"]):
            parser.error("no supported files; specify --data or --grid (or --stress)")
        transfer(files, args.stress)
    except (OSError, ValueError, subprocess.CalledProcessError) as err:
        raise SystemExit(f"Import failed: {err}") from err


if __name__ == "__main__":
    main()
