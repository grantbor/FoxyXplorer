"""Release assembly without network access or real executables."""
import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import candidate as c
import publish


class Release(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.folder = Path(tmp.name)
        self.tag = "v" + c.VERSION
        self.sha = "a" * 40
        self.common = dict(version=c.VERSION, sha=self.sha, run_id="1", attempt="1", toolchain="1.95.0")
        self.assets = {}
        self.creates = 0

    def gh(self, args, **kwargs):
        args = list(args)
        if args[:2] == ["gh", "api"]:
            if "/commits/tags/" in args[2]:
                return subprocess.CompletedProcess(args, 0, stdout=self.sha)
            if not self.assets:
                return subprocess.CompletedProcess(args, 1, stderr="gh: Not Found (HTTP 404)")
            info = dict(tag_name=self.tag, draft=False, assets=list(self.assets.values()))
            return subprocess.CompletedProcess(args, 0, stdout=json.dumps(info))
        self.assertEqual(args[:2], ["gh", "release"])
        self.assertEqual(args[3], self.tag)
        if args[2] == "download":
            return subprocess.CompletedProcess(args, 0, stdout=self.manifest)
        if args[2] == "create":
            self.assertFalse(self.assets)
            self.assertIn("--verify-tag", args)
            self.creates += 1
        else:
            self.assertEqual(args[2], "upload")
        for path in (a for a in args if isinstance(a, Path)):
            if path.name == "manifest.json":
                self.manifest = path.read_text()
            elif path.name == "SHA256SUMS":
                self.sums = path.read_text()
            else:
                self.assertNotIn("--clobber", args)
                self.assertNotIn(path.name, self.assets)
            data = c.file_info(path)
            self.assets[path.name] = dict(name=path.name, size=data["bytes"], state="uploaded",
                                          digest="sha256:" + data["sha256"])
        return subprocess.CompletedProcess(args, 0)

    def send(self, platform, corrupt=False):
        runner, arch, name = c.PLATFORMS[platform]
        with tempfile.TemporaryDirectory(dir=self.folder) as tmp:
            folder = Path(tmp)
            package = folder / name
            package.write_bytes((name + self.common["run_id"]).encode())
            c.write_json(folder / "manifest.json", dict(**self.common, platform=platform, runner=runner,
                         arch=arch, rustc="rustc 1.95.0 (build)", cargo="cargo 1.95.0 (build)",
                         **c.file_info(package)))
            if corrupt:
                package.write_bytes(b"bad")
            with patch.object(subprocess, "run", side_effect=self.gh):
                publish.publish(folder, platform, self.tag, "owner/repo", self.common)

    def test_partial_then_manual_macos_and_duplicate(self):
        for p in ["linux", "windows", "arch"]:
            self.send(p)
        self.assertFalse(json.loads(self.manifest)["complete"])
        self.assertEqual(len(self.sums.splitlines()), 3)
        self.common["run_id"] = "2"
        self.send("macos")
        self.assertFalse(json.loads(self.manifest)["complete"])
        self.send("android")
        self.send("deb")
        self.send("msi")
        full = json.loads(self.manifest)
        self.assertTrue(full["complete"])
        self.assertEqual(self.creates, 1)
        self.assertEqual([p["run_id"] for p in full["packages"]], ["1", "1", "1", "2", "2", "2", "2"])
        self.assertEqual(self.sums, "".join(f"{p['sha256']}  {p['file']}\n" for p in full["packages"]))
        self.send("windows")
        self.assertEqual(json.loads(self.manifest), full)
        self.assertEqual(len(self.assets), 9)

    def test_corruption_and_moved_tag(self):
        with self.assertRaises(ValueError):
            self.send("linux", corrupt=True)
        self.sha = "b" * 40
        with self.assertRaises(ValueError):
            self.send("arch")
        self.assertFalse(self.assets)

    def test_prior_identity_and_digest_must_match(self):
        self.send("windows")
        original = self.manifest
        self.manifest = original.replace(self.sha, "b" * 40)
        with self.assertRaises(ValueError):
            self.send("macos")
        self.manifest = original
        self.assets["foxyxplorer.exe"]["digest"] = "sha256:" + "0" * 64
        with self.assertRaises(ValueError):
            self.send("macos")
        self.assertNotIn(c.PLATFORMS["macos"][2], self.assets)

    def test_repair_interrupted_summary(self):
        self.send("linux")
        del self.assets["manifest.json"]
        self.send("macos")
        self.assertEqual(len(self.sums.splitlines()), 2)
        self.assertEqual(len(json.loads(self.manifest)["packages"]), 2)
