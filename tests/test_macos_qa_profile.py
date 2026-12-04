import importlib.util
import pathlib
import tempfile
import unittest


MODULE_PATH = pathlib.Path(__file__).parents[1] / "packaging/macos/qa_profile.py"
SPEC = importlib.util.spec_from_file_location("aum_qa_profile", MODULE_PATH)
QA_PROFILE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(QA_PROFILE)


class SecureQAProfileTests(unittest.TestCase):
    def test_synthetic_settings_are_created_private(self):
        with tempfile.TemporaryDirectory() as temporary:
            path = pathlib.Path(temporary) / "settings.json"
            QA_PROFILE.write_private_json(path, {"alerts_enabled": True})
            self.assertEqual(path.stat().st_mode & 0o777, 0o600)
            self.assertIn('"alerts_enabled": true', path.read_text())

    def test_existing_file_or_symlink_is_never_overwritten(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = pathlib.Path(temporary)
            target = root / "owner-data"
            target.write_text("preserve")
            link = root / "settings.json"
            link.symlink_to(target)
            with self.assertRaises(FileExistsError):
                QA_PROFILE.write_private_json(link, {"alerts_enabled": True})
            self.assertEqual(target.read_text(), "preserve")


if __name__ == "__main__":
    unittest.main()
