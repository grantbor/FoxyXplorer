"""Offline checks for the candidate collector. All packages are synthetic."""
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import candidate as c


class Packages(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.folder = Path(tmp.name)
        self.source = dict(version=c.VERSION, sha="a"*40, run_id="42", attempt="1", toolchain="1.95.0")
        for p, (runner, arch, name) in c.PLATFORMS.items():
            dest = self.folder / ("desktop-" + p)
            dest.mkdir()
            (dest / name).write_bytes(b"synthetic")
            c.write_json(dest / "manifest.json", dict(**self.source, runner=runner, arch=arch, platform=p,
                         rustc="rustc 1.95.0 (build)", cargo="cargo 1.95.0 (build)", **c.file_info(dest / name)))

    def verify(self, **overrides):
        return c.verify(self.folder, c.selection("all"), self.source | overrides)

    def test_complete(self):
        self.assertEqual(len(self.verify()), len(c.PLATFORMS))
        self.assertEqual(c.selection("linux,arch"), ["linux", "arch"])

    def test_single_flat_package(self):
        for p in c.PLATFORMS:
            with self.subTest(platform=p):
                folder = self.folder / ("desktop-" + p)
                records = c.verify(folder, [p], self.source)
                self.assertEqual([r["platform"] for r in records], [p])

    def test_single_nested_and_multiple_packages(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            selected = []
            for p in ("macos", "linux"):
                name = "desktop-" + p
                (self.folder / name).rename(folder / name)
                selected.append(p)
                records = c.verify(folder, selected, self.source)
                self.assertEqual([r["platform"] for r in records], selected)

    def test_flat_package_must_match_selection(self):
        folder = self.folder / "desktop-macos"
        for platforms in (["linux"], ["macos", "linux"], c.selection("all")):
            with self.subTest(platforms=platforms), self.assertRaises(ValueError):
                c.verify(folder, platforms, self.source)

    def test_flat_package_still_checks_contents(self):
        folder = self.folder / "desktop-macos"
        extra = folder / "desktop-arch"
        extra.mkdir()
        with self.assertRaises(ValueError):
            c.verify(folder, ["macos"], self.source)
        extra.rmdir()
        (folder / c.PLATFORMS["macos"][2]).write_bytes(b"corrupted")
        with self.assertRaises(ValueError):
            c.verify(folder, ["macos"], self.source)

    def test_wrong_identity(self):
        for key in self.source:
            with self.subTest(key=key), self.assertRaises(ValueError):
                self.verify(**{key: "mismatch"})

    def test_missing_platform(self):
        (self.folder / "desktop-arch").rename(self.folder / "unexpected")
        with self.assertRaises(ValueError):
            self.verify()

    def test_missing_package(self):
        (self.folder / "desktop-windows/foxyxplorer.exe").unlink()
        with self.assertRaises(ValueError):
            self.verify()

    def test_corruption_same_length(self):
        (self.folder / "desktop-windows/foxyxplorer.exe").write_bytes(b"corrupted")
        with self.assertRaises(ValueError):
            self.verify()

    def test_extra_file(self):
        (self.folder / "desktop-linux/session.foxy").touch()
        with self.assertRaises(ValueError):
            self.verify()

    def test_invalid_request(self):
        for platforms in ["", "linux,linux", "../folder"]:
            with self.assertRaises(ValueError):
                c.selection(platforms)
        with patch.dict(c.os.environ, GITHUB_REF="refs/tags/vinvalid"), self.assertRaises(ValueError):
            c.prepare("all")


if __name__ == "__main__":
    unittest.main()
