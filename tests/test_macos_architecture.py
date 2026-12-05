import importlib.util
import pathlib
import unittest


MODULE_PATH = pathlib.Path(__file__).parents[1] / "packaging/macos/architecture.py"
SPEC = importlib.util.spec_from_file_location("aum_architecture", MODULE_PATH)
ARCH = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(ARCH)


class ArchitectureValidationTests(unittest.TestCase):
    def test_matching_intel_arm_and_universal_pairs_are_supported(self):
        for value in ("x86_64", "arm64", "x86_64 arm64", "arm64 x86_64"):
            self.assertEqual(ARCH.validate_pair(value, value), ARCH.parse_arches(value))

    def test_missing_unknown_duplicate_and_mismatched_architectures_fail(self):
        for value in ("", "i386", "x86_64 x86_64"):
            with self.assertRaises(ValueError):
                ARCH.parse_arches(value)
        with self.assertRaises(ValueError):
            ARCH.validate_pair("x86_64", "arm64")
        with self.assertRaises(ValueError):
            ARCH.validate_pair("x86_64 arm64", "x86_64")
        with self.assertRaises(ValueError):
            ARCH.validate_pair("x86_64", "x86_64", "arm64")
        with self.assertRaises(ValueError):
            ARCH.validate_pair("x86_64 arm64", "x86_64 arm64", "x86_64")

    def test_signing_team_must_match_expected_identity(self):
        self.assertEqual(ARCH.parse_team_id("Executable=app\nTeamIdentifier=K9XMA8AGM9\n"), "K9XMA8AGM9")
        with self.assertRaises(ValueError):
            ARCH.parse_team_id("Executable=app\nTeamIdentifier=not set\n")
        with self.assertRaises(ValueError):
            ARCH.validate_team_id("P5BQTVYAYZ", "K9XMA8AGM9", "main executable")

    def test_macho_minimum_is_read_and_compared_per_bundle_target(self):
        text = "cmd LC_BUILD_VERSION\nminos 10.14\nsdk 15.0\ncmd LC_SOURCE_VERSION"
        self.assertEqual(ARCH.parse_macho_minimums(text), frozenset({"10.14"}))
        with self.assertRaises(ValueError):
            ARCH.parse_macho_minimums("cmd LC_SOURCE_VERSION")


if __name__ == "__main__":
    unittest.main()
