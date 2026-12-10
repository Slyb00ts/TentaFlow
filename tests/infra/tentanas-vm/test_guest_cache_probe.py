# =============================================================================
# Plik: tests/infra/tentanas-vm/test_guest_cache_probe.py
# Opis: Niezależne regresje odmowy i dowodów sondy E2-03 bez VM i storage tools.
# Przykład: python3 -m unittest discover -s tests/infra/tentanas-vm -p test_guest_cache_probe.py -v
# =============================================================================

import copy
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import stat
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch
import guest_storage as storage_fixture


SOURCE = Path(__file__).with_name('guest_cache_probe.py')
spec = importlib.util.spec_from_file_location('e203_actual_probe', SOURCE)
probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe)
BOOT = '66933281-2e3d-498a-9bfc-38af18a6128c'


def observation():
    result = {'uuid': probe.VM_UUID, 'boot_id': BOOT, 'swaps': [], 'disks': [],
              'mounts': [{'target': '/', 'source': '/dev/vda1', 'fstype': 'ext4', 'maj:min': '252:1'}]}
    for index, (role, size) in enumerate(probe.SIZES.items()):
        result['disks'].append({'name': 'nvme0n1' if role == 'cache' else 'vd' + chr(97 + index),
                               'serial': 'tn-49efc20d4b-' + role, 'size': size * probe.GIB,
                               'type': 'disk', 'ro': False, 'maj:min': f'252:{index * 16}',
                               'fstype': None, 'uuid': None, 'holders': [], 'signatures': [],
                               'children': [{'maj:min': '252:1'}] if role == 'os' else []})
    return result


class Guards(unittest.TestCase):
    def setUp(self):
        self.value = observation()


    def test_identity_negatives_refuse_before_mutating_commands(self):
        cases = []
        for field, value in [('serial', 'foreign'), ('size', 1), ('size', True), ('ro', True),
                             ('type', 'part'), ('maj:min', '252:0'), ('holders', ['dm-0']),
                             ('children', [{'maj:min': '252:17'}]), ('fstype', 'xfs'),
                             ('uuid', BOOT), ('signatures', [{'type': 'gpt'}]), ('name', 'sdb')]:
            changed = copy.deepcopy(self.value)
            changed['disks'][1][field] = value
            cases.append((field, changed))
        for field, value in [('uuid', BOOT), ('boot_id', 'unknown'), ('swaps', ['252:16'])]:
            changed = copy.deepcopy(self.value)
            changed[field] = value
            cases.append((field, changed))
        changed = copy.deepcopy(self.value)
        changed['mounts'][0]['maj:min'] = '252:16'
        cases.append(('root_on_target', changed))
        changed = copy.deepcopy(self.value)
        changed['mounts'].append({'target': '/foreign', 'maj:min': '252:16'})
        cases.append(('foreign_mount', changed))
        changed = copy.deepcopy(self.value)
        changed['disks'].append(copy.deepcopy(changed['disks'][1]))
        cases.append(('extra_disk', changed))
        for name, value in cases:
            with self.subTest(name=name), patch.object(probe, 'command') as mutation:
                with self.assertRaises(ValueError):
                    probe.guard_storage(SimpleNamespace(observe=lambda: value), None, False)
                mutation.assert_not_called()


class LocalIO(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory(prefix='e203-independent-')
        self.addCleanup(self.directory.cleanup)
        self.root = Path(self.directory.name)
        self.mounts = self.root / 'mnt'
        self.base = self.root / 'journal'
        self.base.mkdir(mode=0o700)
        self.mounts.mkdir(mode=0o700)
        for role in ('cache', 'data', 'union'):
            (self.mounts / role).mkdir(mode=0o700)
        self.scoped_patch(probe, 'BASE', self.base)
        self.scoped_patch(probe, 'MOUNTS', self.mounts)
        self.scoped_patch(probe, 'UID', os.getuid())
        self.scoped_patch(probe, 'parents', side_effect=self.parents)
        self.storage = SimpleNamespace(flush_directory=storage_fixture.flush_directory, private=self.private)

    def scoped_patch(self, obj, name, *args, **kwargs):
        handle = patch.object(obj, name, *args, **kwargs)
        self.addCleanup(handle.stop)
        return handle.start()

    def parents(self, path):
        self.assertTrue(Path(path).is_relative_to(self.root))
        self.assertEqual(Path(path).parent.resolve(), Path(path).parent)

    def private(self, path, directory=False):
        value = path.lstat()
        self.assertEqual(value.st_uid, os.getuid())
        self.assertFalse(value.st_mode & 0o077)
        self.assertTrue(stat.S_ISDIR(value.st_mode) if directory else stat.S_ISREG(value.st_mode))

    def state(self):
        return {'schema': 1, 'vm_uuid': probe.VM_UUID, 'boot_id': BOOT, 'pending': None,
                'stage': 'nc', 'filesystems': {}, 'mounted': [], 'measurements': {}}


    def test_format_intent_persisted_before_first_mutating_command(self):
        state = self.state()
        observed, found = {}, {'cache': {'name': 'vdb'}}

        def command(args, lock):
            recorded = json.loads((self.base / 'state.json').read_bytes())
            self.assertEqual(recorded['pending'], 'format_cache')
            self.assertEqual(recorded['expected_format']['role'], 'cache')
            self.assertEqual(args, ['/usr/sbin/mkfs.xfs', '-m',
                                   'uuid=' + recorded['expected_format']['uuid'], '/dev/vdb'])
            raise RuntimeError('odmowa adaptera przed mkfs')

        with patch.object(probe, 'guard_storage', return_value=(observed, found)), \
                patch.object(probe, 'command', side_effect=command) as commands:
            with self.assertRaisesRegex(RuntimeError, 'przed mkfs'):
                probe.nc(self.storage, state, None)
            self.assertEqual(commands.call_count, 1)
        self.assertEqual(json.loads((self.base / 'state.json').read_bytes())['pending'], 'format_cache')


if __name__ == '__main__':
    print('Testowany SHA256:', hashlib.sha256(SOURCE.read_bytes()).hexdigest(), flush=True)
    unittest.main()
