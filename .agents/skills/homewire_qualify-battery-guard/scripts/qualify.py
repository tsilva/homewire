#!/usr/bin/env python3
"""Read-only battery qualification evidence through an existing managed SSH master."""
import argparse
import base64
import hashlib
import json
import math
import os
from pathlib import Path
import re
import shlex
import stat
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[4]
sys.path.insert(0, str(ROOT / 'scripts' / 'android'))
import battery_guard

STATE = battery_guard.STATE
FAULTS = ('latched', 'control-latched', 'critical.json', 'control.json', 'trial-stop.json',
          'recovery-check-stop.json', 'external-hold')
ARCHIVE_NAMES = {*FAULTS, 'manifest.json', 'status.json', 'event', 'delivered', 'held',
                 'votable-owned-CHG_DISABLE', 'votable-owned-PL_DISABLE'}
MAX_FILES = 200


class CheckError(ValueError):
    pass


def private_dir(path):
    path = Path(path).absolute()
    if path.exists() or path.is_symlink():
        raise CheckError('Use a fresh output directory')
    parent = path.parent
    if parent.is_symlink() or not parent.is_dir() or parent.stat().st_uid != os.getuid() or parent.stat().st_mode & 0o077:
        raise CheckError('Output parent must be an existing owner-only directory')
    if any(p.is_symlink() for p in parent.parents):
        raise CheckError('Output ancestry must not contain symlinks')
    if any((p / '.obsidian').is_dir() for p in (parent, *parent.parents)):
        raise CheckError('Output must not be inside an Obsidian vault')
    repo = subprocess.run(['git', '-C', str(parent), 'rev-parse', '--show-toplevel'], capture_output=True)
    if repo.returncode == 0:
        ignored = subprocess.run(['git', '-C', str(parent), 'check-ignore', '--quiet', '--', str(path)], capture_output=True)
        if ignored.returncode:
            raise CheckError('Evidence must be ignored by its containing Git repository')
    path.mkdir(mode=0o700)
    return path


def save(path, value):
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW
    fd = os.open(path, flags, 0o600)
    with os.fdopen(fd, 'w') as handle:
        json.dump(value, handle, indent=2)
        handle.write('\n')
        handle.flush()
        os.fsync(handle.fileno())


def private_json(path):
    path = Path(path)
    if path.is_symlink() or not path.is_file() or path.stat().st_mode & 0o077 or path.stat().st_size > 524288:
        raise CheckError('Expected a bounded owner-only regular evidence file')
    return json.loads(path.read_text())


class Remote:
    def __init__(self, profile):
        self.profile = profile
        self.phone = battery_guard.Phone(profile)

    def read(self, script):
        command = 'set -eu; unset LD_PRELOAD LD_LIBRARY_PATH; export PATH=/system/bin:/system/xbin; ' + script
        try:
            result = subprocess.run(self.phone.ssh + [self.profile['su'] + ' -c ' + shlex.quote(command)],
                                    capture_output=True, timeout=12)
        except subprocess.TimeoutExpired as error:
            raise CheckError('telemetry_timeout') from error
        if result.returncode or len(result.stdout) > 262144:
            raise CheckError('telemetry_unavailable')
        return result.stdout.decode()

    def sample(self):
        pairs = {'percent': '/sys/class/power_supply/battery/capacity',
                 'temp': '/sys/class/power_supply/battery/temp',
                 'voltage': '/sys/class/power_supply/battery/voltage_now',
                 'current': self.profile['current_path'], 'counter': self.profile['charge_counter_path'],
                 'usb': '/sys/class/power_supply/usb/present',
                 'input_suspend': '/sys/class/power_supply/battery/input_suspend'}
        pairs.update({'gate_' + str(i): c['path'] for i, c in enumerate(self.profile['extra_controls'])})
        for name in self.profile.get('votable_cutoffs', []):
            for field in ('force_val', 'force_active'):
                pairs[name + '_' + field] = '/sys/kernel/debug/pmic-votable/' + name + '/' + field
        if 'flash_charge_current_limit_ua' in self.profile:
            pairs['cap'] = battery_guard.FLASH_LIMIT
        commands = ["printf 'at='; date +%s",
                    "printf 'external_hold='; if [ -e " + STATE + "/external-hold ] || [ -L " + STATE + "/external-hold ]; then echo 1; else echo 0; fi"]
        commands.extend('printf ' + shlex.quote(key + '=') + '; head -c 64 ' + shlex.quote(value)
                        for key, value in pairs.items())
        commands += ["printf 'health='; head -c 64 /sys/class/power_supply/battery/health",
                     "printf 'guard='; test ! -L " + STATE + "/status.json; head -c 4096 " + STATE + '/status.json']
        values = {}
        try:
            for line in self.read('\n'.join(commands)).splitlines():
                key, value = line.split('=', 1)
                if key in values:
                    raise ValueError('duplicate field')
                values[key] = json.loads(value) if key == 'guard' else value if key == 'health' else int(value)
            if set(values) != {*pairs, 'at', 'health', 'guard', 'external_hold'}:
                raise ValueError('missing or extra field')
        except (ValueError, TypeError) as error:
            raise CheckError('invalid_telemetry') from error
        return values

    def capture(self):
        active = self.read('test ! -L ' + STATE + '/active; test -f ' + STATE + '/active; head -c 512 ' + STATE + '/active').strip()
        if not re.fullmatch(re.escape(STATE) + '/releases/[0-9a-f]{20}', active):
            raise CheckError('invalid_active_release')
        if self.read('if [ -d ' + STATE + '/trials ]; then find ' + STATE + '/trials -type l | head -n 1; fi').strip():
            raise CheckError('fault_archive_symlink')
        raw_paths = self.read('if [ -d ' + STATE + '/trials ]; then find ' + STATE
                              + '/trials -type f | head -n 201; fi').splitlines()
        if len(raw_paths) > MAX_FILES:
            raise CheckError('fault_archive_limit_exceeded')
        for path in raw_paths:
            if (not re.fullmatch(re.escape(STATE) + r'/trials/(?:[A-Za-z0-9_.-]+/)+[A-Za-z0-9_.-]+', path)
                    or Path(path).name not in ARCHIVE_NAMES or '..' in Path(path).parts):
                raise CheckError('unrecognized_fault_archive_path')
        current = self.read('for n in ' + ' '.join(FAULTS) + '; do '
                            'if [ -e ' + STATE + '/$n ] || [ -L ' + STATE + '/$n ]; then test ! -L ' + STATE + '/$n; '
                            'test -f ' + STATE + '/$n; printf "%s\\n" ' + STATE + '/$n; fi; done').splitlines()
        expected_current = {STATE + '/' + n for n in FAULTS}
        if len(current) != len(set(current)) or not set(current) <= expected_current:
            raise CheckError('invalid_current_fault_paths')
        fixed = [battery_guard.BOOT, active + '/guard', active + '/battery/control_config.h',
                 active + '/SHA256SUMS', active + '/notification-binding.json']
        optional = [active + '/alerts-approved', active + '/chat-id'] + [active + '/messages/' + n + '.txt' for n in battery_guard.EVENTS]
        present = []
        for path in optional:
            if self.read('if [ -f ' + shlex.quote(path) + ' ]; then echo present; fi').strip():
                present.append(path)
        paths = sorted(set(raw_paths + current + fixed + present))
        hashes = self.hashes(paths)
        payloads = {}
        payload_bytes = 0
        for path in current:
            encoded = self.read('test "$(wc -c < ' + shlex.quote(path) + ')" -le 65536; '
                                'base64 ' + shlex.quote(path) + " | tr -d '\\n'").strip()
            data = base64.b64decode(encoded, validate=True)
            payload_bytes += len(data)
            if payload_bytes > 131072:
                raise CheckError('active_fault_payload_limit_exceeded')
            if hashlib.sha256(data).hexdigest() != hashes[path]:
                raise CheckError('fault_changed_during_capture')
            payloads[path] = encoded
        if self.hashes(paths) != hashes:
            raise CheckError('preserved_file_changed_during_capture')
        boot = self.read('cat /proc/sys/kernel/random/boot_id').strip()
        sample = self.sample()
        pid = sample['guard'].get('pid')
        if type(pid) is not int or pid < 2 or self.read('readlink /proc/' + str(pid) + '/exe').strip() != active + '/guard':
            raise CheckError('guard_runtime_identity_failed')
        self.read('cd ' + shlex.quote(active) + '; sha256sum -c SHA256SUMS >/dev/null')
        return {'active_release': active, 'boot_id': boot, 'manifest': hashes,
                'alerts_enabled': active + '/alerts-approved' in present,
                'current_record_payloads_base64': payloads, 'sample': sample,
                'profile_sha256': hashlib.sha256(json.dumps(self.profile, sort_keys=True).encode()).hexdigest()}

    def hashes(self, paths):
        if not paths:
            return {}
        checks = '; '.join('test ! -L ' + shlex.quote(path) + '; test -f ' + shlex.quote(path) for path in paths)
        output = self.read(checks + '; sha256sum ' + ' '.join(shlex.quote(path) for path in paths))
        found = {}
        for line in output.splitlines():
            digest, path = line.split(None, 1)
            path = path.strip()
            if not re.fullmatch('[0-9a-f]{64}', digest) or path not in paths or path in found:
                raise CheckError('invalid_hash_response')
            found[path] = digest
        if set(found) != set(paths):
            raise CheckError('incomplete_hash_response')
        return found


def verify_snapshot(before, after, new_boot=False, relocations=None):
    if before['profile_sha256'] != after['profile_sha256']:
        raise CheckError('profile_changed')
    if before['alerts_enabled'] != after['alerts_enabled']:
        raise CheckError('alert_enablement_changed')
    if before['active_release'] != after['active_release']:
        raise CheckError('active_release_changed')
    relocations = {} if relocations is None else relocations
    if not isinstance(relocations, dict):
        raise CheckError('invalid_fault_relocations')
    allowed = {STATE + '/' + name for name in FAULTS}
    for original, archived in relocations.items():
        if (original not in allowed or original not in before['manifest'] or not isinstance(archived, str)
                or not re.fullmatch(re.escape(STATE) + r'/trials/(?:[A-Za-z0-9_.-]+/)+[A-Za-z0-9_.-]+', archived)
                or '..' in Path(archived).parts or Path(original).name != Path(archived).name):
            raise CheckError('invalid_fault_relocations')
    expected = {relocations.get(path, path): digest for path, digest in before['manifest'].items()}
    if len(expected) != len(before['manifest']):
        raise CheckError('ambiguous_fault_relocations')
    if any(after['manifest'].get(p) != digest for p, digest in expected.items()):
        raise CheckError('preserved_file_changed_or_missing')
    changed_boot = before['boot_id'] != after['boot_id']
    if new_boot and not changed_boot:
        raise CheckError('reboot_not_proven')
    return {'preserved_files': len(before['manifest']), 'added_files': len(set(after['manifest']) - set(expected)), 'relocated_files': len(relocations),
            'boot_changed': changed_boot, 'preservation_unchanged': True,
            'current_record_files': len(after['current_record_payloads_base64'])}


def healthy(row, profile, max_temp, max_voltage, primary_only):
    guard = row.get('guard')
    if (not isinstance(guard, dict)
            or any(type(guard.get(k)) is not bool for k in ('held', 'valid', 'measured', 'latched', 'control_latched'))
            or any(type(guard.get(k)) is not int for k in ('at', 'pid', 'samples', 'percent'))
            or any(type(row.get(k)) is not int for k in ('at', 'usb', 'percent', 'temp', 'voltage', 'current', 'counter', 'external_hold'))):
        raise CheckError('invalid_telemetry_schema')
    if not guard['valid'] or not guard['measured'] or abs(row['at'] - guard['at']) > 45:
        raise CheckError('guard_or_sensor_freshness_failed')
    if (guard['pid'] < 2 or guard['samples'] < 1
            or row['usb'] not in (0, 1) or row['external_hold'] not in (0, 1)
            or not 0 <= row['percent'] <= 100 or not 0 <= guard['percent'] <= 100
            or abs(row['current']) > 20000000 or not 0 <= row['counter'] <= 100000000
            or not 2000000 <= row['voltage'] <= 5000000):
        raise CheckError('invalid_sensor_range')
    if row['health'] != 'Good' or not 0 < row['temp'] < max_temp * 10 or row['voltage'] >= max_voltage * 1e6:
        raise CheckError('battery_left_trial_range')
    if guard.get('latched') or guard.get('control_latched'):
        raise CheckError('guard_fault_latched')
    cap = profile.get('flash_charge_current_limit_ua')
    if cap and (type(guard.get('flash_charge_limit_ua')) is not int
                or not 0 < row.get('cap', 0) <= cap or not 0 < guard['flash_charge_limit_ua'] <= cap):
        raise CheckError('vendor_cap_changed')
    if primary_only:
        auxiliary = [(i, c) for i, c in enumerate(profile['extra_controls']) if c['release'] is None]
        if not auxiliary:
            raise CheckError('no_qualified_auxiliary_gate')
        if any(row['gate_' + str(i)] != c['inhibit'] for i, c in auxiliary):
            raise CheckError('parallel_path_enabled')


def held_controls(row, profile):
    if row['input_suspend'] != 1:
        raise CheckError('input_suspend_changed')
    for i, control in enumerate(profile['extra_controls']):
        if row['gate_' + str(i)] != control['inhibit']:
            raise CheckError('held_gate_changed')
    for name in profile.get('votable_cutoffs', []):
        if row[name + '_force_val'] != 1 or row[name + '_force_active'] != 1:
            raise CheckError('kernel_disable_changed')


class Observation:
    def __init__(self, profile, mode, max_temp=40, max_voltage=4.5, primary_only=False):
        self.profile, self.mode = profile, mode
        self.max_temp, self.max_voltage, self.primary_only = max_temp, max_voltage, primary_only
        self.rows = []
        self.worker_pid = None
        self.charging = None
        self.cutoff = None
        self.charge_samples = 0
        self.held_since = None
        self.ceiling_seen = None
        self.guard_ticks = set()

    def add(self, row):
        healthy(row, self.profile, self.max_temp, self.max_voltage, self.primary_only)
        if self.worker_pid is None:
            self.worker_pid = row['guard']['pid']
        if row['guard']['pid'] != self.worker_pid:
            raise CheckError('guard_restarted_during_observation')
        held = row['guard'].get('held')
        if type(held) is not bool:
            raise CheckError('invalid_guard_hold_state')
        if self.mode == 'held' and not held:
            raise CheckError('charging_was_not_held')
        if self.mode == 'ceiling' and (row['external_hold']
                or row['guard'].get('event') != 'ok' and (self.charging is not None or not held)):
            raise CheckError('percentage_ceiling_cannot_be_isolated')
        if self.cutoff is not None and not held:
            raise CheckError('cutoff_released_during_verification')
        self.rows.append(row)
        charging = row['current'] * self.profile['charging_current_sign'] > 50000
        if not held and charging:
            self.charge_samples += 1
            if self.charging is None:
                self.charging = row
        if row['percent'] >= 70 and self.ceiling_seen is None:
            self.ceiling_seen = row['at']
        if self.ceiling_seen is not None and row['at'] - self.ceiling_seen > 45 and not held:
            raise CheckError('ceiling_not_asserted')
        if held:
            held_controls(row, self.profile)
            if self.held_since is None:
                self.held_since = row['at']
            if charging and (self.mode == 'held' or row['at'] - self.held_since > 30):
                raise CheckError('measured_charging_while_held')
        else:
            self.held_since = None
        if self.mode == 'ceiling' and self.charging and held and row['percent'] >= 70 and row['guard']['percent'] >= 70 and self.cutoff is None:
            self.cutoff = row
        if self.cutoff:
            self.guard_ticks.add((row['guard'].get('pid'), row['guard'].get('samples')))
            if row['at'] - self.cutoff['at'] >= 90 and len(self.guard_ticks) >= 3:
                settled = [r for r in self.rows if r['at'] >= self.cutoff['at'] + 30]
                if settled[-1]['counter'] > settled[0]['counter'] + 1000:
                    raise CheckError('charge_counter_rose_after_cutoff')
                if self.charge_samples < 2:
                    raise CheckError('insufficient_measured_charging')
                return True
        return False

    def finish_held(self):
        if len(self.rows) < 2 or self.rows[-1]['at'] - self.rows[0]['at'] < 90:
            raise CheckError('held_observation_too_short')
        if len({(r['guard'].get('pid'), r['guard'].get('samples')) for r in self.rows}) < 3:
            raise CheckError('too_few_fresh_guard_samples')
        settled = [r for r in self.rows if r['at'] >= self.rows[0]['at'] + 30]
        if settled[-1]['counter'] > settled[0]['counter'] + 1000:
            raise CheckError('charge_counter_rose_while_held')


def observe(remote, args, out):
    observation = Observation(remote.profile, args.mode, args.max_temp_c, args.max_voltage_v, args.primary_only)
    started = time.monotonic()
    observing = None
    last_print = -100
    last = None
    fd = os.open(out / 'samples.jsonl', os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
    try:
        with os.fdopen(fd, 'w') as log:
            while True:
                last = remote.sample()
                log.write(json.dumps(last) + '\n'); log.flush()
                healthy(last, remote.profile, args.max_temp_c, args.max_voltage_v, args.primary_only)
                now = time.monotonic()
                if observing is None and last['usb'] != args.usb:
                    if not last['guard'].get('held'):
                        raise CheckError('unexpected_charging_during_operator_wait')
                    held_controls(last, remote.profile)
                    if last['current'] * remote.profile['charging_current_sign'] > 50000:
                        raise CheckError('measured_charging_during_operator_wait')
                    if now - started >= args.wait_seconds:
                        save(out / 'result.json', {'outcome': 'awaiting_operator', 'passed': False,
                             'electrical_fault_observed': False, 'phone_changed': False})
                        print('Operator transition not observed. Observation paused; phone state was not changed.', flush=True)
                        return 3
                else:
                    if last['usb'] != args.usb:
                        raise CheckError('charger_changed_during_observation')
                    if observing is None:
                        observing = now
                    complete = observation.add(last)
                    if args.mode == 'held' and now - observing >= args.seconds:
                        observation.finish_held(); complete = True
                    if complete:
                        result = {'outcome': 'passed', 'passed': True, 'mode': args.mode,
                                  'observed_seconds': round(now - observing, 1), 'samples': len(observation.rows),
                                  'charging_start': observation.charging, 'automatic_cutoff': observation.cutoff,
                                  'final': last, 'phone_changed': False}
                        save(out / 'result.json', result)
                        print(json.dumps({k: v for k, v in result.items() if k not in ('charging_start', 'automatic_cutoff', 'final')}), flush=True)
                        return 0
                    if now - observing >= args.max_seconds:
                        raise CheckError('observation_time_limit')
                if now - last_print >= 30:
                    print(json.dumps({'phase': 'waiting' if observing is None else args.mode,
                          'percent': last['percent'], 'temperature_c': last['temp'] / 10,
                          'voltage_v': last['voltage'] / 1e6, 'held': last['guard']['held']}), flush=True)
                    last_print = now
                time.sleep(5)
    except KeyboardInterrupt:
        save(out / 'result.json', {'outcome': 'operator_cancelled', 'passed': False, 'phone_changed': False})
        print('Observation cancelled; phone state was not changed. End the electrical test safely.', flush=True)
        return 130
    except CheckError as error:
        save(out / 'result.json', {'outcome': 'attention', 'passed': False, 'reason': str(error),
                                  'last_sample': last, 'phone_changed': False})
        print('CHECK STOPPED: ' + str(error) + '. Disconnect the charger and review the evidence.', flush=True)
        return 2


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--profile', required=True)
    parser.add_argument('--output', required=True)
    commands = parser.add_subparsers(dest='command', required=True)
    commands.add_parser('capture')
    verify = commands.add_parser('verify')
    verify.add_argument('--snapshot', required=True)
    verify.add_argument('--expect-new-boot', action='store_true')
    verify.add_argument('--relocations', help='Owner-only mapping of reviewed active fault paths to verified archive paths')
    monitor = commands.add_parser('observe')
    monitor.add_argument('--mode', choices=('held', 'ceiling'), required=True)
    monitor.add_argument('--usb', type=int, choices=(0, 1), required=True)
    monitor.add_argument('--seconds', type=int, default=120)
    monitor.add_argument('--wait-seconds', type=int, default=0)
    monitor.add_argument('--max-seconds', type=int, default=10800)
    monitor.add_argument('--max-temp-c', type=float, required=True)
    monitor.add_argument('--max-voltage-v', type=float, required=True)
    monitor.add_argument('--primary-only', action='store_true')
    args = parser.parse_args()
    try:
        if args.command == 'observe':
            if (not 90 <= args.seconds <= 600 or not 0 <= args.wait_seconds <= 1200
                    or not args.seconds <= args.max_seconds <= 10800
                    or not math.isfinite(args.max_temp_c) or not 0 < args.max_temp_c <= 40
                    or not math.isfinite(args.max_voltage_v) or not 2 < args.max_voltage_v <= 4.5
                    or args.mode == 'ceiling' and args.usb != 1):
                raise CheckError('Invalid or weakened observation limits')
        profile_path = Path(args.profile)
        if profile_path.is_symlink() or not stat.S_ISREG(profile_path.stat().st_mode) or profile_path.stat().st_uid != os.getuid():
            raise CheckError('Profile must be an owned regular file, not a symlink')
        profile = battery_guard.load(profile_path)
        out = private_dir(args.output)
        remote = Remote(profile)
        if args.command == 'observe':
            return observe(remote, args, out)
        captured = remote.capture()
        save(out / 'snapshot.json', captured)
        if args.command == 'verify':
            result = verify_snapshot(private_json(args.snapshot), captured, args.expect_new_boot,
                                     private_json(args.relocations) if args.relocations else None)
            save(out / 'result.json', result)
            print(json.dumps(result))
        else:
            print(json.dumps({'captured': True, 'preserved_files': len(captured['manifest']),
                              'current_record_payloads': len(captured['current_record_payloads_base64']),
                              'phone_changed': False}))
        return 0
    except (CheckError, ValueError, OSError, KeyError, TypeError) as error:
        # Do not print provider/SSH stderr, private paths or arbitrary parsed values.
        detail = str(error) if isinstance(error, CheckError) else type(error).__name__
        print('Qualification evidence could not be verified: ' + detail, file=sys.stderr)
        return 2


if __name__ == '__main__':
    raise SystemExit(main())
