"""Synthetic native policy/I/O and notification tests; never access a real phone."""
import json
from pathlib import Path
import shlex
import shutil
import subprocess
import tempfile
import unittest
from unittest.mock import patch
import battery_guard


class GuardTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.temp = tempfile.TemporaryDirectory()
        cls.directory = Path(cls.temp.name)
        cls.binary = cls.directory / 'policy'
        cls.sensors = cls.directory / 'sensors'
        cls.sensors.mkdir()
        cls.flash_limit = cls.sensors / 'flash_current_limit'
        cls.voter = cls.directory / 'votables' / 'CHG_DISABLE'
        cls.voter.mkdir(parents=True)
        (cls.directory / 'synthetic.h').write_text(battery_guard.hardware_header({
            'current_path': str(cls.sensors / 'current_now'), 'charging_current_sign': 1,
            'charge_counter_path': str(cls.sensors / 'charge_counter'),
            'flash_charge_current_limit_ua': 1000000,
            'votable_cutoffs': ['CHG_DISABLE'],
            'extra_controls': [
                {'path': str(cls.sensors / 'gate'), 'inhibit': 0, 'release': 1},
                {'path': str(cls.sensors / 'pump'), 'inhibit': 0, 'release': None},
            ]}).decode())
        source = cls.directory / 'policy.c'
        source.write_text('''#define _GNU_SOURCE
#include <unistd.h>
#include <sys/stat.h>
#include <fcntl.h>
#include <string.h>
static int simulated_hold;
static ssize_t aggregate_read(int fd, void *buf, size_t size) {
    struct stat actual, gate;
    if (simulated_hold && !fstat(fd, &actual) && !stat("''' + str(cls.sensors / 'gate') + '''", &gate)
            && actual.st_dev == gate.st_dev && actual.st_ino == gate.st_ino) {
        int clamp=open("''' + str(cls.voter / 'force_active') + '''", O_RDONLY);
        char value[4]={0};
        if (clamp>=0) { read(clamp, value, 3); close(clamp); }
        if (simulated_hold==2 || value[0]=='1') {
            const char off[]="0\\n";
            if (size<2) return -1;
            memcpy(buf, off, 2); return 2;
        }
    }
    return read(fd, buf, size);
}
#define read aggregate_read
#define main guard_program_main
#define BATTERY_SYSFS "''' + str(cls.sensors) + '''"
#define VOTABLE_SYSFS "''' + str(cls.voter.parent) + '''"
#define FLASH_LIMIT_PATH "''' + str(cls.flash_limit) + '''"
#define BATTERY_CONFIG_HEADER "synthetic.h"
#include "''' + str(battery_guard.SOURCE / 'guard.c') + '''"
#undef main
int main(int argc, char **argv) {
    if (argc == 2 && !strcmp(argv[1], "flash-limit")) return restrict_flash_current() ? 1 : 0;
    if (argc == 2 && !strcmp(argv[1], "flash-limit-changed")) {
        printf("%d\\n", flash_limit_changed()); return 0;
    }
    if (argc == 4 && !strcmp(argv[1], "votable")) {
        root=argv[2];
        return votable_control("CHG_DISABLE", atoi(argv[3])) ? 1 : 0;
    }
    if (argc == 2 && !strcmp(argv[1], "gate-check")) {
        printf("%d %d\\n", gate_changed(0, 1), gate_changed(1, 1)); return 0;
    }
    if (argc == 8 && !strcmp(argv[1], "trend")) {
        struct trend t = {0};
        struct sample s = {.measured=1, .counter=atoi(argv[4])};
        measured_cutoff(&t, &s, 0, 1);
        s.current=atoi(argv[2]); s.counter=atoi(argv[5]);
        int first=measured_cutoff(&t, &s, 1, 1);
        s.current=atoi(argv[3]); s.counter=atoi(argv[6]); s.measured=atoi(argv[7]);
        printf("%d %d\\n", first, measured_cutoff(&t, &s, 1, 1));
        return 0;
    }
    if (argc == 2 && !strcmp(argv[1], "sample-policy")) {
        struct sample s=sample(); struct policy p={0}; decide(&p, &s);
        printf("%d %d\\n", s.valid, p.latch); return 0;
    }
    if (argc == 3 && !strcmp(argv[1], "fault")) {
        root=argv[2]; struct sample s={.valid=1, .temp=340, .voltage=4420000, .current=100000};
        strcpy(s.health, "Over voltage");
        if (fault_record("critical.json", "battery_health", &s)) return 1;
        s.temp=250; s.voltage=3800000; strcpy(s.health, "Good");
        return fault_record("critical.json", "voltage", &s);
    }
    if (argc == 3 && !strcmp(argv[1], "inhibit-failure")) {
        root=argv[2]; return inhibit() == -1 ? 0 : 1;
    }
    if (argc == 6 && !strcmp(argv[1], "cutoff")) {
        printf("%d\\n", cutoff_broken(atoi(argv[2]), atoi(argv[3]), atoi(argv[4]), argv[5]));
        return 0;
    }
    if (argc == 11) {
        struct sample s = {.valid=atoi(argv[1]), .temp=atoi(argv[2]), .percent=atoi(argv[3]), .voltage=atoi(argv[4])};
        snprintf(s.health, sizeof(s.health), "%s", argv[5]);
        struct policy p = {atoi(argv[6]), atoi(argv[7]), atoi(argv[8]), atoi(argv[9]), atoi(argv[10])};
        int allowed = decide(&p, &s);
        printf("{\\"allowed\\":%d,\\"heat\\":%d,\\"cold\\":%d,\\"ceiling\\":%d,\\"latch\\":%d,\\"good\\":%d}\\n",
            allowed, p.heat, p.cold, p.ceiling, p.latch, p.good);
        return 0;
    }
    if (argc == 3 && (!strcmp(argv[1], "io") || !strcmp(argv[1], "io-clamped") || !strcmp(argv[1], "io-oem-held"))) {
        if (!strcmp(argv[1], "io-clamped")) simulated_hold=1;
        if (!strcmp(argv[1], "io-oem-held")) simulated_hold=2;
        root = argv[2];
        if (!sample().valid || inhibit() || !exists("held")) return 1;
        int value;
        if (number(SWITCH, &value) || value != 1 || switch_to(1) || remove_record("held")) return 1;
        return exists("held");
    }
    return guard_program_main(argc, argv);
}
''')
        subprocess.run([shutil.which('cc'), '-std=c11', '-Wall', '-Wextra', '-Werror',
                        '-I' + str(cls.directory), str(source), '-o', str(cls.binary)], check=True)

    @classmethod
    def tearDownClass(cls):
        cls.temp.cleanup()

    def setUp(self):
        self.flash_limit.write_text('1000000\n')
        for name in ('force_val', 'force_active'):
            (self.voter / name).write_text('0\n')

    def policy(self, temp=260, percent=40, voltage=3800000, health='Good', valid=1, heat=0, cold=0, ceiling=0, latch=0, good=2):
        return json.loads(subprocess.check_output([str(self.binary), *map(str, (valid, temp, percent, voltage, health, heat, cold, ceiling, latch, good))]))

    def test_heat_cold_and_charge_hysteresis(self):
        self.assertTrue(self.policy(temp=399)['allowed'])
        self.assertEqual(self.policy(temp=400)['heat'], 1)
        self.assertFalse(self.policy(temp=371, heat=1)['allowed'])
        self.assertTrue(self.policy(temp=370, heat=1)['allowed'])
        self.assertEqual(self.policy(temp=0)['cold'], 1)
        self.assertFalse(self.policy(temp=49, cold=1)['allowed'])
        self.assertTrue(self.policy(temp=50, cold=1)['allowed'])
        self.assertTrue(self.policy(percent=69)['allowed'])
        self.assertEqual(self.policy(percent=70)['ceiling'], 1)
        self.assertFalse(self.policy(percent=51, ceiling=1)['allowed'])
        self.assertTrue(self.policy(percent=50, ceiling=1)['allowed'])

    def test_critical_is_latched_and_unknown_never_recovers(self):
        for args in ({'temp': 500}, {'voltage': 4500000}, {'health': 'Dead'},
                     {'health': 'Over voltage'}, {'health': 'Safety timer expire'},
                     {'temp': 500, 'valid': 0}):
            with self.subTest(args=args):
                result = self.policy(**args)
                self.assertEqual(result['latch'], 1)
                self.assertFalse(result['allowed'])
        self.assertFalse(self.policy(latch=1)['allowed'])
        for health in ('Unknown', 'Overheat', 'Warm', 'Cold', 'unexpected'):
            self.assertFalse(self.policy(health=health)['allowed'])
        self.assertEqual(self.policy(valid=0)['good'], 0)

    def test_requires_three_distinct_runtime_samples_before_resume(self):
        for count in range(3):
            self.assertEqual(bool(self.policy(good=count)['allowed']), count == 2)

    def test_reboot_resets_the_switch_without_proving_a_failed_cutoff(self):
        cases = [(0, 1, 1, 'Charging', 0), (0, 1, 0, 'Charging', 0),
                 (1, 1, 1, 'Charging', 1), (1, 1, 0, 'Charging', 1),
                 (1, 1, 0, 'Not charging', 0), (1, 0, 1, 'Charging', 0)]
        for settled, held, enabled, status, expected in cases:
            with self.subTest(settled=settled, held=held, enabled=enabled, status=status):
                result = subprocess.check_output([str(self.binary), 'cutoff', str(settled), str(held), str(enabled), status])
                self.assertEqual(int(result), expected)

    def test_sensor_parsing_and_durable_control_attempt(self):
        values = {'temp': '260', 'capacity': '40', 'voltage_now': '3800000', 'present': '1',
                  'health': 'Good', 'status': 'Charging', 'input_suspend': '0',
                  'current_now': '-100000', 'charge_counter': '1000000', 'gate': '1', 'pump': '1'}
        for key, value in values.items():
            (self.sensors / key).write_text(value + '\n')
        with tempfile.TemporaryDirectory() as state:
            subprocess.run([str(self.binary), 'io', state], check=True)
            self.assertEqual((self.sensors / 'input_suspend').read_text(), '0\n')
            self.assertEqual((self.sensors / 'gate').read_text(), '1\n')
            self.assertEqual((self.sensors / 'pump').read_text(), '0\n')
        for key, bad in [('temp', ''), ('temp', '260garbage'), ('capacity', '101'),
                         ('present', '0'), ('status', 'Unknown'), ('voltage_now', '9000000')]:
            with self.subTest(key=key, bad=bad):
                (self.sensors / key).write_text(bad + '\n')
                result = subprocess.run([str(self.binary), '--sample'], capture_output=True)
                self.assertNotEqual(result.returncode, 0)
                (self.sensors / key).write_text(values[key] + '\n')

    def test_resume_does_not_expect_enabled_readback_before_clamp_release(self):
        values = {'temp': '260', 'capacity': '40', 'voltage_now': '3800000', 'present': '1',
                  'health': 'Good', 'status': 'Not charging', 'input_suspend': '0',
                  'current_now': '-100000', 'charge_counter': '1000000', 'gate': '1', 'pump': '0'}
        for mode in ('io-clamped', 'io-oem-held'):
            with self.subTest(mode=mode), tempfile.TemporaryDirectory() as state:
                for key, value in values.items():
                    (self.sensors / key).write_text(value + '\n')
                (self.voter / 'force_active').write_text('0\n')
                subprocess.run([str(self.binary), mode, state], check=True)
                self.assertEqual((self.voter / 'force_active').read_text(), '0\n')
                self.assertEqual((self.sensors / 'pump').read_text(), '0\n')

    def test_measured_charging_ignores_misleading_status_and_single_gauge_jump(self):
        cases = [
            (100000, 100000, 1000000, 1000000, 1000000, 1, '0 1'),
            (-100000, -100000, 1000000, 1010000, 1020000, 1, '0 2'),
            (-100000, -100000, 1000000, 1200000, 1199000, 1, '0 0'),
            (-100000, -100000, 1000000, 999000, 998000, 1, '0 0'),
            (-100000, -100000, 1000000, 999000, 998000, 0, '0 3'),
        ]
        for *values, expected in cases:
            with self.subTest(values=values):
                result = subprocess.check_output([str(self.binary), 'trend', *map(str, values)], text=True)
                self.assertEqual(result.strip(), expected)

    def test_failed_earlier_sensor_does_not_hide_later_critical_health(self):
        values = {'temp': '', 'capacity': '40', 'voltage_now': '3800000', 'present': '1',
                  'health': 'Over voltage', 'status': 'Not charging',
                  'current_now': '-100000', 'charge_counter': '1000000'}
        for key, value in values.items():
            (self.sensors / key).write_text(value + '\n')
        result = subprocess.check_output([str(self.binary), 'sample-policy'], text=True)
        self.assertEqual(result.strip(), '0 1')

    def test_first_fault_measurements_survive_later_good_readings(self):
        with tempfile.TemporaryDirectory() as state:
            subprocess.run([str(self.binary), 'fault', state], check=True)
            record = json.loads((Path(state) / 'critical.json').read_text())
            self.assertEqual(record['health'], 'Over voltage')
            self.assertEqual(record['cause'], 'battery_health')
            self.assertEqual(record['temperature_c'], 34)

    def test_one_failed_gate_does_not_skip_other_restrictions(self):
        (self.sensors / 'gate').unlink(missing_ok=True)
        (self.sensors / 'pump').write_text('1\n')
        (self.sensors / 'input_suspend').write_text('0\n')
        with tempfile.TemporaryDirectory() as state:
            subprocess.run([str(self.binary), 'inhibit-failure', state], check=True)
            self.assertTrue((Path(state) / 'held').exists())
        self.assertEqual((self.sensors / 'pump').read_text(), '0\n')
        self.assertEqual((self.sensors / 'input_suspend').read_text(), '1\n')

    def test_kernel_cutoff_owns_only_disable_and_release_restores_election(self):
        with tempfile.TemporaryDirectory() as state:
            subprocess.run([str(self.binary), 'votable', state, '0'], check=True)
            self.assertEqual((self.voter / 'force_val').read_text(), '1\n')
            self.assertEqual((self.voter / 'force_active').read_text(), '1\n')
            self.assertTrue((Path(state) / 'votable-owned-CHG_DISABLE').exists())
            # Reasserting a clamp cannot change its value to a force-enable.
            subprocess.run([str(self.binary), 'votable', state, '0'], check=True)
            subprocess.run([str(self.binary), 'votable', state, '1'], check=True)
            self.assertEqual((self.voter / 'force_active').read_text(), '0\n')
            self.assertEqual((self.voter / 'force_val').read_text(), '1\n')
            self.assertFalse((Path(state) / 'votable-owned-CHG_DISABLE').exists())

    def test_vendor_current_cap_restricts_default_and_preserves_stricter_limit(self):
        for initial, expected in ((0, 1000000), (1500000, 1000000), (500000, 500000)):
            with self.subTest(initial=initial):
                self.flash_limit.write_text(str(initial) + '\n')
                subprocess.run([str(self.binary), 'flash-limit'], check=True)
                self.assertEqual(int(self.flash_limit.read_text()), expected)

    def test_current_cap_removal_is_detected_and_failure_keeps_cutoffs(self):
        for value, changed in ((0, 1), (2000000, 1), (500000, 0), (-1, 1)):
            self.flash_limit.write_text(str(value) + '\n')
            actual = subprocess.check_output([str(self.binary), 'flash-limit-changed'], text=True)
            self.assertEqual(int(actual), changed)
        self.flash_limit.unlink()
        (self.sensors / 'gate').write_text('1\n')
        (self.sensors / 'pump').write_text('1\n')
        (self.sensors / 'input_suspend').write_text('0\n')
        with tempfile.TemporaryDirectory() as state:
            subprocess.run([str(self.binary), 'inhibit-failure', state], check=True)
        self.assertEqual((self.sensors / 'gate').read_text(), '0\n')
        self.assertEqual((self.sensors / 'pump').read_text(), '0\n')
        self.assertEqual((self.sensors / 'input_suspend').read_text(), '1\n')
        self.assertEqual((self.voter / 'force_active').read_text(), '1\n')

    def test_preexisting_kernel_restriction_is_never_released(self):
        (self.voter / 'force_val').write_text('1\n')
        (self.voter / 'force_active').write_text('1\n')
        with tempfile.TemporaryDirectory() as state:
            subprocess.run([str(self.binary), 'votable', state, '0'], check=True)
            self.assertTrue((Path(state) / 'external-hold').exists())
            self.assertFalse((Path(state) / 'votable-owned-CHG_DISABLE').exists())
            subprocess.run([str(self.binary), 'votable', state, '1'], check=True)
        self.assertEqual((self.voter / 'force_active').read_text(), '1\n')

    def test_unknown_override_is_rejected_without_changing_it(self):
        (self.voter / 'force_active').write_text('1\n')
        with tempfile.TemporaryDirectory() as state:
            r = subprocess.run([str(self.binary), 'votable', state, '0'])
            self.assertNotEqual(r.returncode, 0)
            self.assertFalse((Path(state) / 'votable-owned-CHG_DISABLE').exists())
        self.assertEqual((self.voter / 'force_val').read_text(), '0\n')

    def test_gate_reversal_is_detected_before_reassertion(self):
        (self.sensors / 'gate').write_text('1\n')
        (self.sensors / 'pump').write_text('0\n')
        result = subprocess.check_output([str(self.binary), 'gate-check'], text=True)
        self.assertEqual(result.strip(), '0 1')


class ProfileTests(unittest.TestCase):
    def test_install_rejects_a_cutoff_undone_by_the_charger_manager(self):
        phone = battery_guard.Phone({'ssh': 'synthetic', 'su': '/system/bin/su', 'extra_controls': []})
        release = battery_guard.STATE + '/releases/' + '0' * 20
        phone.release = lambda: release
        phone.stop = lambda: None
        writes = []
        phone.put = lambda name, data, mode='600': writes.append(name)

        def root(command):
            if command == f'cat {battery_guard.STATE}/status.json':
                return json.dumps({'pid': 123, 'at': battery_guard.time.time()})
            if command == 'readlink /proc/123/exe':
                return release + '/guard\n'
            if command == 'cat /sys/class/power_supply/battery/input_suspend':
                return '0\n'  # Readback was correct initially, but the OEM reversed it.
            return ''

        phone.root = root
        with patch.object(battery_guard.time, 'sleep'), self.assertRaisesRegex(RuntimeError, 'did not stay asserted'):
            phone.install()
        self.assertNotIn(release + '/validated', writes)
        self.assertNotIn(battery_guard.STATE + '/active', writes)

    def test_invalid_profiles_and_disabled_notification_default(self):
        profile = {'ssh': 'synthetic', 'su': '/system/bin/su', 'prefix': '/data/user/0/org.example/files/usr',
                   'current_path': '/sys/class/power_supply/gauge/current_now', 'charging_current_sign': -1,
                   'charge_counter_path': '/sys/class/power_supply/gauge/charge_counter',
                   'extra_controls': [{'path': '/sys/class/power_supply/battery/charging_enabled',
                                       'inhibit': 0, 'release': 1}]}
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'profile.json'
            path.write_text(json.dumps(profile)); path.chmod(0o600)
            self.assertEqual(battery_guard.load(path), profile)
            for field, value in [('ssh', '-bad'), ('su', '/data/../bad'), ('prefix', '/data/x;bad'), ('chat_id', '123'),
                                 ('charging_current_sign', True), ('charging_current_sign', 0),
                                 ('current_path', '/sys/class/power_supply/gauge/temp'),
                                 ('extra_controls', []), ('extra_controls', profile['extra_controls'] * 2),
                                 ('votable_cutoffs', ['USB_ICL']), ('votable_cutoffs', ['CHG_DISABLE'] * 2)]:
                path.write_text(json.dumps({**profile, field: value}))
                with self.assertRaises(ValueError): battery_guard.load(path)
            for bad in (True, 0, -1, 2500000, '1000000'):
                path.write_text(json.dumps({**profile, 'flash_charge_current_limit_ua': bad}))
                with self.assertRaises(ValueError): battery_guard.load(path)
            limited = {**profile, 'flash_charge_current_limit_ua': 1000000}
            path.write_text(json.dumps(limited))
            self.assertEqual(battery_guard.load(path), limited)
            self.assertIn('#define FLASH_CURRENT_LIMIT_UA 1000000', battery_guard.hardware_header(limited).decode())
            path.write_text(json.dumps(profile)); path.chmod(0o644)
            with self.assertRaises(ValueError): battery_guard.load(path)
        script = battery_guard.notifier(profile, '/synthetic/release')
        self.assertIn('test -f /synthetic/release/alerts-approved', script)
        self.assertIn('exit 75', script)
        self.assertIn('#define CURRENT_CHARGE_SIGN -1', battery_guard.hardware_header(profile).decode())
        self.assertIn('charging_enabled', battery_guard.cutoff_fallback(profile))
        profile['votable_cutoffs'] = ['CHG_DISABLE']
        fallback = battery_guard.cutoff_fallback(profile)
        self.assertIn('/CHG_DISABLE/force_val && echo 1', fallback)
        self.assertNotIn('echo 0 > /sys/kernel/debug', fallback)

    def test_staging_a_changed_recipient_cannot_reuse_another_releases_approval(self):
        profile = {'telegram_config': '/synthetic/config.toml', 'telegram_section': '[channels.telegram.synthetic]',
                   'prefix': '/synthetic/usr', 'chat_id': '12345'}
        script = battery_guard.notifier(profile, '/synthetic/release-new')
        self.assertIn('test -f /synthetic/release-new/alerts-approved', script)
        self.assertIn('/synthetic/release-new/chat-id', script)
        self.assertNotIn('/data/adb/homewire-battery/chat-id', script)


class NotificationTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(); self.addCleanup(self.temp.cleanup)
        self.path = Path(self.temp.name); self.binary = self.path / 'notify'
        subprocess.run([shutil.which('cc'), '-std=c11', '-Wall', '-Wextra', '-Werror',
                        str(battery_guard.SOURCE / 'notify.c'), '-o', str(self.binary),
                        *shlex.split(subprocess.check_output(['pkg-config', '--cflags', '--libs', 'openssl'], text=True))], check=True)
        self.config = self.path / 'config.toml'
        self.config.write_text('[channels.telegram.synthetic]\nenabled = true\nbot_token = "123456:SYNTHETIC_TOKEN"\n')
        (self.path / 'chat').write_text('12345\n')
        (self.path / 'message').write_text('Approved synthetic message.\n')
        self.curl = self.path / 'curl'
        self.curl.write_text('''#!/usr/bin/env python3
import sys
from pathlib import Path
data = sys.stdin.read()
assert sys.argv[1:] == ['--disable', '--config', '-']
assert 'chat_id=12345' in data and 'Approved synthetic message.' in data
assert '/sendMessage' in data
Path(__file__).with_name('sent').touch()
print('{"ok":true,"result":{"message_id":1}}')
''')
        self.curl.chmod(0o700)

    def send(self):
        return subprocess.run([str(self.binary), str(self.config), '[channels.telegram.synthetic]',
                               str(self.curl), str(self.path / 'chat'), str(self.path / 'message')], capture_output=True)

    def test_exact_text_and_recipient_pass_through_pipe_only(self):
        result = self.send()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, b'')
        self.assertTrue((self.path / 'sent').exists())

    def test_disabled_channel_and_unapproved_content_fail_closed(self):
        self.config.write_text(self.config.read_text().replace('enabled = true', 'enabled = false'))
        self.assertNotEqual(self.send().returncode, 0)
        self.assertFalse((self.path / 'sent').exists())
        self.config.write_text(self.config.read_text().replace('enabled = false', 'enabled = true'))
        for file, text in [('chat', '12345&chat_id=6'), ('message', 'unsafe\nmessage'), ('message', '"injected"')]:
            (self.path / file).write_text(text)
            self.assertNotEqual(self.send().returncode, 0)
            self.assertFalse((self.path / 'sent').exists())

    def test_api_rejection_never_counts_as_delivery(self):
        self.curl.write_text('#!/bin/sh\ncat >/dev/null\nprintf \'{"ok":false,"description":"synthetic"}\'\n')
        self.assertNotEqual(self.send().returncode, 0)


if __name__ == '__main__':
    unittest.main()
