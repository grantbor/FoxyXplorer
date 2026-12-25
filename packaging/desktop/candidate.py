"""Build identity and verification for desktop CI. Python 3.11+, no publishing."""
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parents[2]
VERSION = tomllib.loads((ROOT / "foxy-slint/Cargo.toml").read_text(encoding="utf-8"))["package"]["version"]
ANDROID_VERSION = tomllib.loads(
    (ROOT / "foxy-slint-android/Cargo.toml").read_text(encoding="utf-8"))["package"]["version"]
PLATFORMS = {
    "linux": ("ubuntu-24.04", "x86_64", f"FoxyXplorer-{VERSION}-x86_64.AppImage"),
    "arch": ("ubuntu-24.04", "x86_64", f"foxyxplorer-{VERSION}-1-x86_64.pkg.tar.zst"),
    "windows": ("windows-2025", "x86_64", "foxyxplorer.exe"),
    "macos": ("macos-15", "arm64+x86_64", f"FoxyXplorer-{VERSION}-universal.dmg"),
    "android": ("ubuntu-24.04", "arm64-v8a", f"FoxyXplorer-{ANDROID_VERSION}-arm64-v8a.apk"),
    "deb": ("ubuntu-24.04", "x86_64", f"foxyxplorer_{VERSION}_amd64.deb"),
    "msi": ("windows-2025", "x86_64", f"FoxyXplorer-{VERSION}-x64.msi"),
}


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def output(*args, **kwargs):
    return subprocess.check_output(args, text=True, encoding="utf-8", **kwargs).strip()


def selection(value):
    names = list(PLATFORMS) if value == "all" else value.split(",")
    require(set(names) <= PLATFORMS.keys() and len(set(names)) == len(names), "Invalid platforms")
    return names


def prepare(value):
    require(re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", VERSION), "Expected numeric X.Y.Z for all packages")
    names = selection(value)
    if "android" in names:
        require(ANDROID_VERSION == VERSION,
                f"Android version {ANDROID_VERSION} differs from desktop {VERSION}")
    ref = os.environ["GITHUB_REF"]
    if ref.startswith("refs/tags/"):
        require(ref in {f"refs/tags/v{VERSION}", f"refs/tags/{VERSION}"}, "Tag/version mismatch")
    tag = os.environ.get("REQUESTED_TAG")
    if tag:
        require(tag in {f"v{VERSION}", VERSION}, "Tag/version mismatch")
        require(output("git", "rev-parse", "--verify", f"refs/tags/{tag}^{{commit}}") ==
                output("git", "rev-parse", "HEAD"), "Tag points to another commit")
    matrix = {"include": [{"platform": p, "os": PLATFORMS[p][0]} for p in names if p != "android"]}
    print("sha=" + output("git", "rev-parse", "HEAD"))
    print("version=" + VERSION)
    print("matrix=" + json.dumps(matrix))
    print("android=" + ("true" if "android" in names else "false"))
    print("desktop_count=" + str(sum(1 for p in names if p != "android")))


def check_graph(target):
    packages = output("cargo", "tree", "--locked", "-p", "foxy-slint", "--prefix", "none",
                      "--edges", "normal,build", "--target", target)
    names = {line.split()[0] for line in packages.splitlines() if line}
    require("slint" in names and not any(re.match(r"^(iced|wgpu)($|[-_])", n) for n in names),
            f"Unexpected GUI dependency graph for {target}")


def smoke(path):
    binary = Path(path).resolve(strict=True)
    args = [str(binary)]
    if binary.suffix == ".AppImage":
        args.append("--appimage-extract-and-run")
    # Use redirected pipes even for the GUI subsystem on Windows.
    expected = f"FoxyXplorer {VERSION} (Slint)"
    with tempfile.TemporaryDirectory() as work:
        for option in ("--version", "--help"):
            text = output(*args, option, cwd=work, timeout=90)
            require(text.splitlines()[:1] == [expected], f"Wrong {option} banner: {binary}")
            if option == "--help":
                require("--version" in text, "Missing desktop help")
    print(expected, binary.name)


def apk(path):
    text = output("aapt2", "dump", "badging", path)
    found = re.search(r"package: name='([^']+)' versionCode='([^']+)' versionName='([^']+)'", text)
    require(found is not None, f"Cannot read APK identity: {path}")
    package, code, name = found.groups()
    require(package == "org.foxyxplorer.android", f"Unexpected APK package: {package}")
    require(name == ANDROID_VERSION, f"APK versionName {name} does not match {ANDROID_VERSION}")
    print(package, name, code)


def identity():
    sha = output("git", "rev-parse", "HEAD")
    require(sha == os.environ["FOXY_SHA"], "Checkout does not match the selected source")
    return dict(version=VERSION, sha=sha, run_id=os.environ["GITHUB_RUN_ID"],
                attempt=os.environ["GITHUB_RUN_ATTEMPT"], toolchain=os.environ["RUSTUP_TOOLCHAIN"])


def file_info(path):
    require(path.is_file() and not path.is_symlink() and path.stat().st_size > 0, f"Bad file: {path}")
    with path.open("rb") as stream:
        return dict(file=path.name, bytes=path.stat().st_size,
                    sha256=hashlib.file_digest(stream, "sha256").hexdigest())


def write_json(path, data):
    path.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")


def record(platform):
    runner, arch, name = PLATFORMS[platform]
    folder = Path("dist")
    require({p.name for p in folder.iterdir()} == {name}, "Unexpected package output")
    info = file_info(folder / name)
    if platform in ("windows", "linux"):
        smoke(folder / name)
    if platform == "deb":
        # The installer must unpack to a runnable production binary.
        with tempfile.TemporaryDirectory() as work:
            output("dpkg-deb", "-x", str(folder / name), work)
            smoke(Path(work) / "usr" / "bin" / "foxyxplorer")
    if platform == "android":
        apk(folder / name)
    common = identity()
    rustc = output("rustc", "--version")
    require(rustc.split()[1] == common["toolchain"], "Wrong Rust toolchain")
    write_json(folder / "manifest.json", dict(**common, platform=platform, runner=runner,
               arch=arch, rustc=rustc, cargo=output("cargo", "--version"), **info))


def verify(folder, platforms, common):
    # download-artifact v8 extracts a single match directly into the destination.
    # Multiple matches have separate desktop-<platform> directories.
    entries = {item.name for item in folder.iterdir()}
    flat = len(platforms) == 1 and "manifest.json" in entries
    if not flat:
        expected_dirs = {"desktop-" + p for p in platforms}
        require(entries == expected_dirs,
                f"Expected platform folders {sorted(expected_dirs)}, found {sorted(entries)}")
    result = []
    for p in platforms:
        directory = folder if flat else folder / ("desktop-" + p)
        runner, arch, name = PLATFORMS[p]
        require(directory.is_dir() and not directory.is_symlink(), f"Bad directory: {directory}")
        files = {f.name for f in directory.iterdir()}
        require(files == {"manifest.json", name}, f"Unexpected files for {p}: {sorted(files)}")
        manifest = directory / "manifest.json"
        require(manifest.is_file() and not manifest.is_symlink(), f"Bad manifest: {manifest}")
        data = json.loads(manifest.read_text(encoding="utf-8"))
        expected = dict(**common, platform=p, runner=runner, arch=arch, **file_info(directory / name))
        require(all(data.get(k) == v for k, v in expected.items()), f"Identity or checksum mismatch: {p}")
        require(data["rustc"].startswith("rustc " + common["toolchain"] + " ") and
                data["cargo"].startswith("cargo " + common["toolchain"] + " "), "Wrong tools")
        result.append(data)
    return result


def collect(value):
    platforms = selection(value)
    common = identity()
    records = verify(Path("artifacts"), platforms, common)
    complete = set(platforms) == PLATFORMS.keys()
    folder = Path("summary")
    folder.mkdir()
    write_json(folder / "manifest.json", dict(**common, complete=complete, packages=records))
    (folder / "SHA256SUMS").write_text(
        "".join(f"{r['sha256']}  {r['file']}\n" for r in records), encoding="utf-8", newline="\n")
    print("Verified", len(records), "packages. Complete:", complete)


if __name__ == "__main__":
    commands = {"prepare": prepare, "graph": check_graph, "smoke": smoke,
                "record": record, "collect": collect}
    commands[sys.argv[1]](sys.argv[2])
