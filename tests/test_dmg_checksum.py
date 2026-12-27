"""Regression tests for safe DMG checksum sidecar replacement."""

from __future__ import annotations

import hashlib
import importlib.util
import tempfile
import unittest
from pathlib import Path


MODULE_PATH = Path(__file__).parents[1] / "packaging/macos/write_dmg_checksum.py"
SPEC = importlib.util.spec_from_file_location("aum_write_dmg_checksum", MODULE_PATH)
WRITER = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(WRITER)


class WriteDmgChecksumTests(unittest.TestCase):
    def test_existing_sidecar_symlink_does_not_overwrite_its_target(self) -> None:
        with tempfile.TemporaryDirectory() as temporary_directory:
            directory = Path(temporary_directory)
            artifact = directory / "Agent-Usage-Monitor.dmg"
            artifact.write_bytes(b"fixture DMG bytes")
            protected_target = directory / "owner-data.txt"
            protected_target.write_text("keep this file", encoding="utf-8")
            sidecar = directory / "Agent-Usage-Monitor.dmg.sha256"
            sidecar.symlink_to(protected_target.name)

            WRITER.write_checksum(artifact, sidecar)

            expected = hashlib.sha256(artifact.read_bytes()).hexdigest()
            self.assertEqual(protected_target.read_text(encoding="utf-8"), "keep this file")
            self.assertFalse(sidecar.is_symlink())
            self.assertEqual(
                sidecar.read_text(encoding="utf-8"),
                f"{expected}  {artifact.name}\n",
            )


if __name__ == "__main__":
    unittest.main()
