"""Synthetic qualification evidence tests. No phone, credentials or network access."""
import base64
import copy
import importlib.util
import io
import json
import os
from pathlib import Path
import tempfile
import types
import unittest
from unittest.mock import patch

PATH = Path(__file__).resolve().parents[1] / 'scripts' / 'qualify.py'
spec = importlib.util.spec_from_file_location('qualify', PATH)
q = importlib.util.module_from_spec(spec)
spec.loader.exec_module(q)
PROFILE = {'ssh': 'synthetic', 'su': '/system/bin/su', 'prefix': '/synthetic/usr',
           'current_path': '/sys/class/power_supply/qualified-gauge/current_now',
           'charge_counter_path': '/sys/class/power_supply/qualified-gauge/charge_counter',
           'charging_current_sign': -1, 'flash_charge_current_limit_ua': 1000000,
           'votable_cutoffs': ['CHG_DISABLE'],
           'extra_controls': [{'path': '/sys/class/power_supply/battery/charging_enabled', 'inhibit': 0, 'release': 1},
                              {'path': '/sys/class/power_supply/qualified-auxiliary/charging_enabled', 'inhibit': 0, 'release': None}]}


def row(at=100, percent=65, held=True, current=100000, counter=1500000):
    return {'at': at, 'percent': percent, 'temp': 330, 'voltage': 3900000, 'current': current,
            'counter': counter, 'usb': 1, 'input_suspend': int(held), 'gate_0': int(not held),
            'gate_1': 0, 'cap': 1000000, 'CHG_DISABLE_force_val': 1, 'CHG_DISABLE_force_active': int(held),
            'external_hold': 0, 'health': 'Good',
            'guard': {'at': at, 'pid': 123, 'samples': at // 30, 'percent': percent, 'event': 'ok',
                      'held': held, 'valid': True, 'measured': True, 'latched': False,
                      'control_latched': False, 'flash_charge_limit_ua': 1000000}}


class ObservationTests(unittest.TestCase):
    def test_held_requires_independent_measurements_not_status(self):
        for key, value in [('current', -100000), ('gate_0', 1), ('CHG_DISABLE_force_active', 0), ('cap', 0)]:
            with self.subTest(key=key):
                sample = row(); sample[key] = value
                with self.assertRaises(q.CheckError): q.Observation(PROFILE, 'held').add(sample)

    def test_fresh_native_samples_and_counter_trend_are_required(self):
        observation = q.Observation(PROFILE, 'held')
        for at in (100, 130, 160, 200): observation.add(row(at=at, counter=1500000 - at))
        observation.finish_held()
        observation.rows[-1]['counter'] += 10000
        with self.assertRaisesRegex(q.CheckError, 'counter'): observation.finish_held()
        observation.rows[-1]['counter'] -= 10000
        for sample in observation.rows: sample['guard']['samples'] = 1
        with self.assertRaisesRegex(q.CheckError, 'fresh_guard'): observation.finish_held()

    def test_malformed_stale_and_latched_telemetry_fails(self):
        for change in ('malformed', 'stale', 'latched', 'temperature', 'health', 'polarity'):
            sample = row()
            if change == 'malformed': sample['guard']['at'] = '100'
            if change == 'stale': sample['guard']['at'] = 1
            if change == 'latched': sample['guard']['latched'] = True
            if change == 'temperature': sample['temp'] = 400
            if change == 'health': sample['health'] = 'Over voltage'
            if change == 'polarity': sample['current'] = -100000
            with self.subTest(change=change), self.assertRaises(q.CheckError):
                q.Observation(PROFILE, 'held').add(sample)

    def test_primary_only_requires_qualified_auxiliary_and_stays_off(self):
        sample = row(held=False, current=-100000); sample['gate_1'] = 1
        with self.assertRaisesRegex(q.CheckError, 'parallel_path'):
            q.Observation(PROFILE, 'ceiling', primary_only=True).add(sample)
        profile = {**PROFILE, 'extra_controls': PROFILE['extra_controls'][:1]}
        with self.assertRaisesRegex(q.CheckError, 'auxiliary_gate'):
            q.Observation(profile, 'ceiling', primary_only=True).add(row())

    def test_actual_charge_then_automatic_ceiling_and_gauge_drop_pass(self):
        observation = q.Observation(PROFILE, 'ceiling')
        observation.add(row(at=100, percent=50, held=False, current=-100000))
        observation.add(row(at=110, percent=51, held=False, current=-100000))
        self.assertFalse(observation.add(row(at=120, percent=70, current=100000)))
        self.assertFalse(observation.add(row(at=150, percent=69, counter=1499000)))
        self.assertFalse(observation.add(row(at=180, percent=69, counter=1498000)))
        self.assertTrue(observation.add(row(at=210, percent=69, counter=1497000)))

    def test_existing_hold_temperature_pause_or_operator_hold_cannot_prove_ceiling(self):
        observation = q.Observation(PROFILE, 'ceiling')
        for at in (100, 130, 160, 200): self.assertFalse(observation.add(row(at=at, percent=70)))
        for field in ('external_hold', 'event'):
            observation = q.Observation(PROFILE, 'ceiling')
            observation.add(row(percent=50, held=False, current=-100000))
            sample = row(percent=70)
            if field == 'external_hold': sample[field] = 1
            else: sample['guard']['event'] = 'paused'
            with self.subTest(field=field), self.assertRaisesRegex(q.CheckError, 'cannot_be_isolated'):
                observation.add(sample)

    def test_cached_startup_event_without_fault_does_not_prevent_waiting(self):
        observation = q.Observation(PROFILE, 'ceiling')
        initial = row(percent=54); initial['guard']['event'] = 'critical'
        self.assertFalse(observation.add(initial))
        self.assertIsNone(observation.cutoff)
        initial['guard']['latched'] = True
        with self.assertRaisesRegex(q.CheckError, 'fault_latched'): observation.add(initial)

    def test_worker_restart_cannot_count_as_a_stable_observation(self):
        observation = q.Observation(PROFILE, 'held'); observation.add(row(at=100))
        sample = row(at=130); sample['guard']['pid'] = 456
        with self.assertRaisesRegex(q.CheckError, 'restarted'): observation.add(sample)

    def test_released_cutoff_and_rising_counter_never_pass(self):
        for failure in ('released', 'counter'):
            observation = q.Observation(PROFILE, 'ceiling')
            observation.add(row(at=100, percent=50, held=False, current=-100000))
            observation.add(row(at=110, percent=51, held=False, current=-100000))
            observation.add(row(at=120, percent=70))
            observation.add(row(at=150, percent=69, counter=1500000))
            observation.add(row(at=180, percent=69, counter=1500000))
            sample = row(at=210, percent=69, held=failure != 'released', counter=1510000)
            with self.subTest(failure=failure), self.assertRaises(q.CheckError): observation.add(sample)


class PreservationTests(unittest.TestCase):
    def baseline(self):
        return {'profile_sha256': 'synthetic-profile', 'active_release': 'synthetic-release',
                'boot_id': 'before', 'alerts_enabled': False, 'manifest': {'fault': 'a' * 64, 'approved-alert': 'b' * 64},
                'current_record_payloads_base64': {}}

    def test_changed_missing_alert_and_fault_files_fail(self):
        before = self.baseline()
        for field in ('fault', 'approved-alert'):
            after = copy.deepcopy(before); after['manifest'][field] = 'c' * 64
            with self.assertRaises(q.CheckError): q.verify_snapshot(before, after)
            del after['manifest'][field]
            with self.assertRaises(q.CheckError): q.verify_snapshot(before, after)

    def test_profile_release_and_reboot_identity_are_checked(self):
        before = self.baseline()
        for field in ('profile_sha256', 'active_release', 'alerts_enabled'):
            after = copy.deepcopy(before); after[field] = True if field == 'alerts_enabled' else 'changed'
            with self.assertRaises(q.CheckError): q.verify_snapshot(before, after)
        with self.assertRaisesRegex(q.CheckError, 'reboot_not_proven'): q.verify_snapshot(before, before, True)
        after = copy.deepcopy(before); after['boot_id'] = 'after'; after['manifest']['new-fault'] = 'c' * 64
        result = q.verify_snapshot(before, after, True)
        self.assertTrue(result['boot_changed']); self.assertEqual(result['added_files'], 1)

    def test_reviewed_fault_relocation_keeps_exact_bytes_and_rejects_other_moves(self):
        original = q.STATE + '/latched'
        archived = q.STATE + '/trials/synthetic-run/latched'
        before = self.baseline(); before['manifest'][original] = 'd' * 64
        after = copy.deepcopy(before); del after['manifest'][original]; after['manifest'][archived] = 'd' * 64
        self.assertEqual(q.verify_snapshot(before, after, relocations={original: archived})['relocated_files'], 1)
        after['manifest'][archived] = 'e' * 64
        with self.assertRaises(q.CheckError): q.verify_snapshot(before, after, relocations={original: archived})
        for mapping in ({'approved-alert': archived}, {original: q.STATE + '/trials/../latched'},
                        {original: q.STATE + '/trials/synthetic-run/control-latched'}):
            with self.subTest(mapping=mapping), self.assertRaises(q.CheckError):
                q.verify_snapshot(before, after, relocations=mapping)

    def test_private_outputs_refuse_reuse_and_symlinks_and_are_owner_only(self):
        with tempfile.TemporaryDirectory() as directory:
            parent = Path(directory).resolve(); parent.chmod(0o700)
            output = q.private_dir(parent / 'fresh'); q.save(output / 'record.json', {'synthetic': True})
            self.assertEqual((output / 'record.json').stat().st_mode & 0o777, 0o600)
            with self.assertRaises(q.CheckError): q.private_dir(output)
            link = parent / 'link'; link.symlink_to(output, target_is_directory=True)
            with self.assertRaises(q.CheckError): q.private_dir(link / 'other')
            parent.chmod(0o755)
            with self.assertRaises(q.CheckError): q.private_dir(parent / 'unsafe')


class OutputBoundaryTests(unittest.TestCase):
    def test_evidence_stays_out_of_tracked_repo_paths_and_obsidian(self):
        import subprocess
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve(); root.chmod(0o700)
            subprocess.run(['git', 'init', '-q', str(root)], check=True)
            with self.assertRaisesRegex(q.CheckError, 'ignored'): q.private_dir(root / 'tracked-output')
            (root / '.gitignore').write_text('/private-data/\n')
            private = root / 'private-data'; private.mkdir(mode=0o700)
            self.assertTrue(q.private_dir(private / 'allowed').is_dir())
            (private / '.obsidian').mkdir(mode=0o700)
            with self.assertRaisesRegex(q.CheckError, 'Obsidian'): q.private_dir(private / 'blocked')


class RemoteTests(unittest.TestCase):
    def test_wire_telemetry_parses_strictly_and_duplicate_fields_fail(self):
        remote = q.Remote.__new__(q.Remote); remote.profile = PROFILE
        sample = row()
        wire = ''.join(k + '=' + (json.dumps(v) if k == 'guard' else str(v)) + '\n' for k, v in sample.items())
        remote.read = lambda command: wire
        self.assertEqual(remote.sample(), sample)
        remote.read = lambda command: wire + 'cap=0\n'
        with self.assertRaisesRegex(q.CheckError, 'invalid_telemetry'): remote.sample()

    def test_archive_paths_cannot_escape_fault_storage_or_include_symlinks(self):
        active = q.STATE + '/releases/' + '0' * 20
        for candidate in (q.STATE + '/trials/../credential', q.STATE + '/trials/synthetic/unknown.txt'):
            remote = q.Remote.__new__(q.Remote); remote.profile = PROFILE
            replies = iter((active, '', candidate))
            remote.read = lambda command: next(replies)
            with self.assertRaisesRegex(q.CheckError, 'archive_path'): remote.capture()
        remote = q.Remote.__new__(q.Remote); remote.profile = PROFILE
        replies = iter((active, q.STATE + '/trials/synthetic/link'))
        remote.read = lambda command: next(replies)
        with self.assertRaisesRegex(q.CheckError, 'symlink'): remote.capture()

    def test_changed_fault_payload_cannot_be_preserved_as_verified(self):
        active = q.STATE + '/releases/' + '0' * 20
        remote = q.Remote.__new__(q.Remote); remote.profile = PROFILE
        def read(command):
            if command.endswith(q.STATE + '/active'): return active
            if command.startswith('for n in '): return q.STATE + '/critical.json\n'
            if command.startswith('test "$(wc'): return base64.b64encode(b'changed synthetic record').decode()
            return ''
        remote.read = read
        remote.hashes = lambda paths: {path: 'a' * 64 for path in paths}
        with self.assertRaisesRegex(q.CheckError, 'fault_changed'): remote.capture()


class WaitTests(unittest.TestCase):
    def test_wait_timeout_does_not_create_a_phone_fault_or_modify_phone(self):
        sample = row(); sample['usb'] = 0
        remote = types.SimpleNamespace(profile=PROFILE, sample=lambda: copy.deepcopy(sample))
        args = types.SimpleNamespace(mode='held', max_temp_c=38, max_voltage_v=4.4, primary_only=True,
                                     usb=1, wait_seconds=0, seconds=120, max_seconds=120)
        with tempfile.TemporaryDirectory() as directory, patch('sys.stdout', new_callable=io.StringIO):
            out = Path(directory).resolve()
            self.assertEqual(q.observe(remote, args, out), 3)
            result = json.loads((out / 'result.json').read_text())
            self.assertEqual(result['outcome'], 'awaiting_operator')
            self.assertFalse(result['phone_changed']); self.assertFalse(result['electrical_fault_observed'])

    def test_electrical_failure_produces_attention_and_disconnect_instruction(self):
        sample = row(); sample['gate_0'] = 1
        remote = types.SimpleNamespace(profile=PROFILE, sample=lambda: sample)
        args = types.SimpleNamespace(mode='held', max_temp_c=38, max_voltage_v=4.4, primary_only=True,
                                     usb=1, wait_seconds=0, seconds=120, max_seconds=120)
        with tempfile.TemporaryDirectory() as directory, patch('sys.stdout', new_callable=io.StringIO) as output:
            out = Path(directory).resolve()
            self.assertEqual(q.observe(remote, args, out), 2)
            result = json.loads((out / 'result.json').read_text())
            self.assertEqual(result['outcome'], 'attention'); self.assertFalse(result['phone_changed'])
            self.assertIn('Disconnect', output.getvalue())


if __name__ == '__main__': unittest.main()
