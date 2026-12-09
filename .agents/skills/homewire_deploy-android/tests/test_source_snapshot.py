import hashlib
import importlib.util
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch

SPEC = importlib.util.spec_from_file_location('source_snapshot', Path(__file__).resolve().parents[1] / 'scripts/source_snapshot.py')
snapshot = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(snapshot)


class SnapshotTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.base = Path(self.temp.name)
        self.repo = self.base / 'repo'
        self.repo.mkdir()
        subprocess.run(['git', 'init', '-q', str(self.repo)], check=True)
        (self.repo / 'src').mkdir()
        (self.repo / 'Cargo.toml').write_text('[package]\nname="fixture"\nversion="0.1.0"\n')
        (self.repo / 'Cargo.lock').write_text('version = 4\n')
        (self.repo / 'src/main.rs').write_text('fn main() {}\n')
        subprocess.run(['git', '-C', str(self.repo), 'add', '.'], check=True)
        subprocess.run(['git', '-C', str(self.repo), '-c', 'user.name=Fixture', '-c', 'user.email=fixture@example.invalid',
                        '-c', 'commit.gpgsign=false', 'commit', '-qm', 'Fixture'], check=True)
        self.out = self.base / 'snapshot'

    def test_working_and_untracked_bytes_are_archived_with_canonical_hash(self):
        (self.repo / 'src/a').mkdir()
        (self.repo / 'src/a.rs').write_bytes(b'edited')
        (self.repo / 'src/a/nested.rs').write_bytes(b'untracked')
        receipt = snapshot.freeze(self.repo, self.out)
        self.assertTrue(receipt['source_dirty'])
        self.assertEqual(snapshot.verify(self.repo, self.out), receipt)
        expected = hashlib.sha256()
        with tarfile.open(self.out / 'source.tar') as archive:
            members = archive.getmembers()
            self.assertEqual([Path(m.name) for m in members], sorted(Path(m.name) for m in members))
            for member in members:
                self.assertTrue(member.isfile())
                data = archive.extractfile(member).read()
                self.assertEqual(data, (self.repo / member.name).read_bytes())
                expected.update(member.name.encode() + b'\0' + data + b'\0')
        self.assertEqual(expected.hexdigest(), receipt['source_tree_sha256'])
        self.assertEqual((self.out / 'source.json').stat().st_mode & 0o777, 0o600)
        self.assertEqual(self.out.stat().st_mode & 0o777, 0o700)

    def test_changed_source_or_archive_cannot_verify(self):
        snapshot.freeze(self.repo, self.out)
        source = self.repo / 'src/main.rs'
        original = source.read_bytes()
        source.write_bytes(b'changed')
        with self.assertRaisesRegex(ValueError, 'Working source'):
            snapshot.verify(self.repo, self.out)
        source.write_bytes(original)
        with (self.out / 'source.tar').open('ab') as stream:
            stream.write(b'changed')
        with self.assertRaisesRegex(ValueError, 'archive changed'):
            snapshot.verify(self.repo, self.out)

    def test_symlinks_and_overwriting_an_existing_candidate_are_rejected(self):
        snapshot.freeze(self.repo, self.out)
        with self.assertRaises(FileExistsError):
            snapshot.freeze(self.repo, self.out)
        (self.repo / 'src/link.rs').symlink_to(self.repo / 'Cargo.toml')
        with self.assertRaisesRegex(ValueError, 'Symlinked'):
            snapshot.freeze(self.repo, self.base / 'other')

    def test_concurrent_edit_does_not_create_a_candidate(self):
        entries = snapshot.inputs(self.repo)
        with patch.object(snapshot, 'inputs', side_effect=[entries, [('src/main.rs', b'changed')]]):
            with self.assertRaisesRegex(ValueError, 'changed during capture'):
                snapshot.freeze(self.repo, self.out)
        self.assertFalse(self.out.exists())

    def test_no_snapshot_in_unignored_repository_path(self):
        with self.assertRaisesRegex(ValueError, 'Git-ignored'):
            snapshot.freeze(self.repo, self.repo / 'build-output')
        self.assertFalse((self.repo / 'build-output').exists())

    def test_cli_verification_fails_after_source_changes(self):
        script = Path(__file__).resolve().parents[1] / 'scripts/source_snapshot.py'
        subprocess.run([sys.executable, str(script), 'freeze', '--repo', str(self.repo),
                        '--output', str(self.out)], check=True, capture_output=True)
        command = [sys.executable, str(script), 'verify', '--repo', str(self.repo), '--snapshot', str(self.out)]
        self.assertEqual(subprocess.run(command, capture_output=True).returncode, 0)
        (self.repo / 'src/main.rs').write_text('changed')
        failure = subprocess.run(command, capture_output=True)
        self.assertNotEqual(failure.returncode, 0)
        self.assertIn(b'Source snapshot failed', failure.stderr)


if __name__ == '__main__':
    unittest.main()
