"""Credential-free tests for version ordering, reservations and live package parsing."""
import importlib.util
from pathlib import Path
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / 'scripts/next_version.py'
spec = importlib.util.spec_from_file_location('next_version', SCRIPT)
versions = importlib.util.module_from_spec(spec)
spec.loader.exec_module(versions)


class VersionTests(unittest.TestCase):
    def test_next_patch_skips_every_reserved_candidate(self):
        self.assertEqual(versions.select_version('0.1.0', ['0.1.1', '0.1.3'], ('0.1.2', 1002)), '0.1.4')

    def test_live_version_beats_stale_local_records(self):
        self.assertEqual(versions.select_version('0.1.0', ['0.1.4'], ('0.2.0', 2000)), '0.2.1')

    def test_legacy_version_code_keeps_semantic_version_order(self):
        self.assertEqual(versions.select_version('0.1.0', [], ('0.1.0', 1)), '0.1.1')

    def test_live_code_is_respected_even_when_it_exceeds_the_name(self):
        self.assertEqual(versions.select_version('0.1.0', [], ('0.1.0', 2000)), '0.2.1')

    def test_build_only_can_select_from_local_metadata(self):
        self.assertEqual(versions.select_version('0.1.0', []), '0.1.1')

    def test_component_rollover_and_exhaustion(self):
        self.assertEqual(versions.select_version('0.1.999', []), '0.2.0')
        self.assertEqual(versions.select_version('0.999.999', []), '1.0.0')
        with self.assertRaises(ValueError):
            versions.select_version('999.999.999', [])

    def test_invalid_versions_and_live_codes_fail_closed(self):
        for version in ['1.0', '01.1.0', '1.0.0-beta', '1.0.1000', '1.0.0\n']:
            with self.subTest(version=version), self.assertRaises(ValueError):
                versions.select_version(version, [])
        for code in [True, 0, -1]:
            with self.subTest(code=code), self.assertRaises(ValueError):
                versions.select_version('0.1.0', [], ('0.1.0', code))

    def test_dumpsys_package_version_is_parsed_without_printing_inventory(self):
        self.assertEqual(versions.installed_version('  versionCode=1004 minSdk=31 targetSdk=31\n  versionName=0.1.4\n'), ('0.1.4', 1004))

    def test_missing_or_ambiguous_installed_version_is_rejected(self):
        for text in ['', 'versionName=0.1.0', 'versionCode=1\nversionName=0.1.0\nversionName=0.1.1']:
            with self.subTest(text=text), self.assertRaises(ValueError):
                versions.installed_version(text)


if __name__ == '__main__':
    unittest.main()
