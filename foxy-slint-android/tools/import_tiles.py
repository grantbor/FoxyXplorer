#!/usr/bin/env python3
"""Copy a bounded selection of EXISTING desktop OSM HOT tiles to a debug APK.

No network, no modification of the desktop cache. Preserve supplemental expiry.
Run after installing the APK, with one authorized Android device connected.
"""
import argparse
import math
import os
from pathlib import Path
import subprocess
import tarfile
import tempfile
import time

PACKAGE = "org.foxyxplorer.slint.androidtest"
CENTER = (55.518843, 59.587983)
MAX_BYTES = 8 * 1024 * 1024


def tile_center(z):
    lat, lon = CENTER
    n = 2 ** z
    return (int((lon + 180) / 360 * n),
            int((1 - math.asinh(math.tan(math.radians(lat))) / math.pi) / 2 * n))


def valid_file(path, limit):
    try:
        return path.is_file() and 0 < path.stat().st_size <= limit
    except OSError:
        return False


def fresh(path):
    sidecar = path.with_suffix(".slint-expiry")
    try:
        return valid_file(sidecar, 64) and int(sidecar.read_text().strip()) > time.time()
    except (OSError, ValueError):
        return False


def add_file(archive, path, name):
    # Dereference local symlinks to regular files, never archive a link or a
    # host path. Only bounded existing files with numeric XYZ names are used.
    with path.open("rb") as stream:
        info = tarfile.TarInfo(name.as_posix())
        info.size = os.fstat(stream.fileno()).st_size
        if not 0 < info.size <= MAX_BYTES:
            raise ValueError(f"Invalid file size: {path}")
        info.mode = 0o600
        archive.addfile(info, stream)


def main():
    default = Path(os.environ.get("XDG_CACHE_HOME") or Path.home() / ".cache")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cache", type=Path, default=default / "foxy")
    parser.add_argument("--extra", type=Path, default=default / "foxy-slint")
    parser.add_argument("--radius", type=int, default=8, choices=range(1, 13),
                        metavar="1..12", help="radius in XYZ tiles around test centre")
    args = parser.parse_args()
    counts = {13: 0, 14: 0}
    centres = {13: False, 14: False}
    with tempfile.TemporaryFile() as bundle:
        with tarfile.open(fileobj=bundle, mode="w") as archive:
            for z in counts:
                x0, y0 = tile_center(z)
                for x in range(x0 - args.radius, x0 + args.radius + 1):
                    for y in range(y0 - args.radius, y0 + args.radius + 1):
                        rel = Path("osm") / str(z) / str(x) / f"{y}.png"
                        primary, extra = args.cache / rel, args.extra / rel
                        # Keep the original desktop precedence. Do not copy
                        # stale supplemental files into the primary cache.
                        if valid_file(primary, MAX_BYTES):
                            add_file(archive, primary, Path("foxy") / rel)
                        elif valid_file(extra, MAX_BYTES) and fresh(extra):
                            target = Path("foxy-slint") / rel
                            add_file(archive, extra, target)
                            add_file(archive, extra.with_suffix(".slint-expiry"),
                                     target.with_suffix(".slint-expiry"))
                        else:
                            continue
                        counts[z] += 1
                        if (x, y) == (x0, y0):
                            centres[z] = True
        if not sum(counts.values()):
            raise SystemExit(f"No cached tiles found in {args.cache} or {args.extra}. Check paths or use --cache/--extra.")
        print(f"Local tiles: z13={counts[13]} z14={counts[14]}", flush=True)
        for z, found in centres.items():
            if not found:
                print(f"Warning: centre tile missing at z{z}; blank areas are expected.", flush=True)
        # run-as enters the debug app's data directory. NativeActivity's
        # internal data path is its files directory. Stream without a PTY.
        subprocess.run(["adb", "shell", "-T", "run-as", PACKAGE, "mkdir", "-p", "files"], check=True)
        bundle.seek(0)
        subprocess.run(["adb", "shell", "-T", "run-as", PACKAGE, "tar", "-xf", "-", "-C", "files"],
                       stdin=bundle, check=True)
    print("Import OK. Tap 'Обновить' in the app, or restart it.")


if __name__ == "__main__":
    main()
