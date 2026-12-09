"""Privilege-boundary regression tests; no phone or root execution."""
from pathlib import Path
import shlex
import subprocess
import tempfile
import unittest
from unittest.mock import patch
import direct_boot


class DirectBootTests(unittest.TestCase):
    def test_privileged_wrapper_never_opens_mutable_log_or_pid_paths(self):
        with patch.object(direct_boot,"ROOT","/data/user_de/0/org.example.owner/files/homewire"):
            script=direct_boot.wrapper(10001,"/system/bin/su")
            subprocess.run(["sh","-n"],input=script.encode(),check=True,capture_output=True)
            root_phase,command=script.split(" -c ",1)
            self.assertNotIn("/log/",root_phase)
            self.assertNotIn("chown",root_phase)
            self.assertNotIn("chcon",root_phase)
            self.assertIn("-g 10001",root_phase)
            runtime=shlex.split(command)[0]
            self.assertIn('>> "$root/log/current"',runtime)
            self.assertIn('"$root/launch"',runtime)

    def test_no_privileged_uid_can_be_rendered(self):
        for uid in [0,9999,True,"10001;id"]:
            with self.assertRaises(ValueError):direct_boot.wrapper(uid)

    def test_root_executable_cannot_use_an_ambient_search_path(self):
        with self.assertRaises(ValueError):direct_boot.wrapper(10001,'su')
        with patch.object(direct_boot.deployment,'_ACTIVE',None):
            with self.assertRaises(ValueError):direct_boot.wrapper(10001)
