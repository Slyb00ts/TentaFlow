# =============================================================================
# Plik: tests/infra/tentanas-vm/test_guest_storage.py
# Opis: Odmowy głównych faz storage oraz trwałość journalu bez urządzeń i VM.
# Przykład: python3 -m unittest discover -s tests/infra/tentanas-vm -p test_guest_storage.py -v
# =============================================================================

import copy
import io
import json
from pathlib import Path
import stat
import tempfile
import unittest
from unittest.mock import patch
import uuid

import guest_storage as storage


class StorageGuards(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="tentanas-storage-unit-")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name) / "state"
        identity = str(uuid.uuid4())
        prefix = uuid.UUID(identity).hex[:10]
        self.request = {"phase": "prepare", "uuid": identity,
                        "disks": {role: {"serial": f"tn-{prefix}-{role}", "bytes": size * 1024**3}
                                  for role, size in storage.SIZES.items()}}
        self.expected = storage.contract(self.request)
        self.base = self.root / identity
        self.observation = {"uuid": identity, "boot_id": str(uuid.uuid4()), "swaps": [], "disks": [],
                            "mounts": [{"source": "/dev/vda1", "target": "/", "fstype": "ext4",
                                        "maj:min": "252:1"}]}
        for index, (role, disk) in enumerate(self.request["disks"].items()):
            self.observation["disks"].append({
                "name": "nvme0n1" if role == "cache" else "vd" + chr(97 + index),
                "serial": disk["serial"], "size": disk["bytes"], "type": "disk", "ro": False,
                "maj:min": f"252:{index * 16}", "fstype": None, "uuid": None,
                "mountpoints": [None], "holders": [], "signatures": [],
                "children": [{"maj:min": "252:1", "type": "part"}] if role == "os" else []})
        self.calls = []
        self.patch(storage, "STATE_ROOT", self.root)
        self.patch(storage.os, "geteuid", return_value=0)
        self.real_observe = storage.observe
        self.patch(storage, "observe", side_effect=lambda: copy.deepcopy(self.observation))
        self.real_command = storage.command
        self.patch(storage, "command", side_effect=self.command)
        self.patch(storage, "private", side_effect=self.private_fixture)
        self.real_automation = storage.automation_guard
        self.automation = self.patch(storage, "automation_guard")

    def patch(self, obj, name, *args, **kwargs):
        handle = patch.object(obj, name, *args, **kwargs)
        self.addCleanup(handle.stop)
        return handle.start()

    def private_fixture(self, path, directory=False):
        info = path.lstat()
        self.assertTrue(stat.S_ISDIR(info.st_mode) if directory else stat.S_ISREG(info.st_mode))
        self.assertEqual(path.resolve(), path)
        self.assertFalse(info.st_mode & 0o077)

    def command(self, args, expected=0):
        self.calls.append((args, expected))
        if args[0] == "/usr/sbin/mkfs.ext4":
            journal = json.loads((self.base / "state.json").read_text())
            role = journal["format_pending"]
            self.assertIn(role, storage.TARGETS)
            self.assertEqual(args[-1], "/dev/" + self.disk(role)["name"])
            self.disk(role).update(fstype="ext4", uuid=str(uuid.uuid4()), signatures=[{"type": "ext4"}])
        elif args[0] == "/usr/bin/mount":
            disk = next(disk for disk in self.observation["disks"] if disk["uuid"] == args[-2])
            self.observation["mounts"].append({"target": args[-1], "source": "/dev/" + disk["name"],
                                               "fstype": "ext4", "maj:min": disk["maj:min"]})
        elif args[0] == "/usr/bin/mergerfs":
            self.observation["mounts"].append({"target": args[-1], "source": args[-2],
                                               "fstype": "fuse.mergerfs", "maj:min": "0:44"})
        return ""

    def disk(self, role):
        serial = self.request["disks"][role]["serial"]
        return next(disk for disk in self.observation["disks"] if disk["serial"] == serial)

    def main(self, phase):
        self.request["phase"] = phase
        with patch.object(storage.sys, "argv", ["guest_storage.py", json.dumps(self.request)]), \
                patch.object(storage.sys, "stdout", io.StringIO()):
            storage.main()

    def assert_no_format(self):
        self.assertFalse(any(args[0] == "/usr/sbin/mkfs.ext4" for args, _ in self.calls))


    def test_main_prepare_rejects_every_identity_boundary_before_any_format(self):
        original = copy.deepcopy(self.observation)
        variants = []
        for field, value in (("serial", "wrong"), ("size", 1), ("ro", True),
                             ("type", "part"), ("maj:min", "252:0"), ("holders", ["dm-0"]),
                             ("fstype", "ext4"), ("signatures", [{"type": "gpt"}]),
                             ("children", [{"type": "part", "maj:min": "252:17"}])):
            altered = copy.deepcopy(original)
            altered["disks"][1][field] = value
            variants.append(altered)
        for update in ({"uuid": str(uuid.uuid4())}, {"swaps": ["252:16"]}):
            altered = copy.deepcopy(original)
            altered.update(update)
            variants.append(altered)
        wrong_root = copy.deepcopy(original)
        wrong_root["mounts"][0]["maj:min"] = "252:16"
        variants.append(wrong_root)
        wrong_mount = copy.deepcopy(original)
        wrong_mount["mounts"].append({"source": "/dev/vdb", "target": "/foreign",
                                     "fstype": "ext4", "maj:min": "252:16"})
        variants.append(wrong_mount)
        duplicate = copy.deepcopy(original)
        duplicate["disks"][2]["serial"] = duplicate["disks"][1]["serial"]
        variants.append(duplicate)
        for observation in variants:
            with self.subTest(observation=observation):
                self.observation = observation
                with self.assertRaises(RuntimeError):
                    self.main("prepare")
                self.assert_no_format()
                self.assertFalse(self.root.exists())


    def test_repeat_prepare_and_interrupted_format_never_format_again(self):
        original_command = self.command

        def fail_first_format(args, expected=0):
            if args[0] == "/usr/sbin/mkfs.ext4":
                self.calls.append((args, expected))
                raise RuntimeError("przerwane mkfs")
            return original_command(args, expected)

        with patch.object(storage, "command", side_effect=fail_first_format):
            with self.assertRaisesRegex(RuntimeError, "przerwane"):
                self.main("prepare")
        self.assertEqual(json.loads((self.base / "state.json").read_text())["format_pending"], "data1")
        self.calls.clear()
        with self.assertRaisesRegex(RuntimeError, "ponawiane"):
            self.main("prepare")
        self.assert_no_format()


if __name__ == "__main__":
    unittest.main()
