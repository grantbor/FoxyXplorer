"""Publish one verified desktop package. The workflow serializes writers per tag."""
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile

import candidate as c


def release_info(repo, tag):
    result = subprocess.run(["gh", "api", f"repos/{repo}/releases/tags/{tag}"],
                            text=True, capture_output=True)
    if result.returncode and "(HTTP 404)" in result.stderr:
        return None
    if result.returncode:
        raise RuntimeError(result.stderr)
    info = json.loads(result.stdout)
    c.require(info["tag_name"] == tag and not info["draft"], "Unexpected release or draft")
    c.require(not info.get("immutable"), "This release does not allow additional assets")
    return info


def existing_records(repo, tag, sha, assets):
    """Reuse the original build identities, even when packages came from other runs."""
    saved = {}
    if "manifest.json" in assets:
        previous = json.loads(c.output("gh", "release", "download", tag, "--repo", repo,
                                       "--pattern", "manifest.json", "--output", "-"))
        c.require(previous["sha"] == sha and previous["version"] == c.VERSION,
                  "Release manifest refers to another commit or version")
        saved = {item["platform"]: item for item in previous["packages"]}

    records = {}
    for platform, (runner, arch, name) in c.PLATFORMS.items():
        if name not in assets:
            continue
        asset = assets[name]
        c.require(asset["state"] == "uploaded" and asset["size"] > 0, f"Incomplete asset: {name}")
        record = saved.get(platform)
        digest = asset.get("digest")
        if record is None:
            # Recover after an interrupted metadata upload without attributing
            # an older binary to the current run.
            c.require(re.fullmatch(r"sha256:[0-9a-f]{64}", digest or ""),
                      f"No trustworthy checksum for {name}")
            record = dict(platform=platform, runner=runner, arch=arch, file=name,
                          bytes=asset["size"], sha256=digest[7:], version=c.VERSION, sha=sha)
        c.require(record["sha"] == sha and record["version"] == c.VERSION and
                  record["file"] == name and record["bytes"] == asset["size"] and
                  re.fullmatch(r"[0-9a-f]{64}", record["sha256"]) and
                  (not digest or digest == "sha256:" + record["sha256"]),
                  f"Release asset differs from the manifest: {name}")
        records[platform] = record
    return records


def publish(folder, platform, tag, repo, common):
    c.require(tag == "v" + c.VERSION and re.fullmatch(r"v[0-9]+\.[0-9]+\.[0-9]+", tag),
              "Tag/version mismatch")
    record, = c.verify(folder, [platform], common)
    package = folder / record["file"]
    release = release_info(repo, tag)
    assets = {a["name"]: a for a in release["assets"]} if release else {}
    records = existing_records(repo, tag, common["sha"], assets)
    add = platform not in records
    if add:
        records[platform] = record
    else:
        print("Keeping existing package:", package.name)

    with tempfile.TemporaryDirectory() as tmp:
        manifest = Path(tmp) / "manifest.json"
        sums = Path(tmp) / "SHA256SUMS"
        ordered = [records[p] for p in c.PLATFORMS if p in records]
        # Run ID and attempt belong to individual packages in a combined release.
        c.write_json(manifest, dict(version=c.VERSION, sha=common["sha"], packages=ordered,
                                    complete=records.keys() == c.PLATFORMS.keys()))
        sums.write_text("".join(f"{r['sha256']}  {r['file']}\n" for r in ordered),
                        encoding="utf-8", newline="\n")
        current = c.output("gh", "api", f"repos/{repo}/commits/tags/{tag}", "--jq", ".sha")
        c.require(current == common["sha"], "Release tag moved after checkout")
        if release is None:
            subprocess.run(["gh", "release", "create", tag, "--repo", repo, "--verify-tag",
                            "--generate-notes", "--title", f"FoxyXplorer {tag}",
                            package, manifest, sums], check=True)
        else:
            upload = ["gh", "release", "upload", tag, "--repo", repo]
            if add:
                subprocess.run([*upload, package], check=True)
            # Never pass --clobber to a binary upload.
            subprocess.run([*upload, "--clobber", manifest, sums], check=True)


if __name__ == "__main__":
    publish(Path("artifacts"), os.environ["PLATFORM"], os.environ["RELEASE_TAG"],
            os.environ["GITHUB_REPOSITORY"], c.identity())
