# =============================================================================
# Plik: test_guest_writer_gate_probe.py
# Opis: Niezależne testy granic dowodu readonly bez VM, mount i narzędzi storage.
# Przykład: python3 -m unittest discover -s tests/infra/tentanas-vm -p test_guest_writer_gate_probe.py
# =============================================================================

import copy
import errno
import os
import stat
import unittest
import guest_writer_gate_probe as probe


def observation():
    value = {'uuid': probe.VM_UUID, 'boot_id': probe.BOOT_ID, 'swaps': [],
             'mounts': [{'target': '/', 'maj:min': '252:1'}], 'disks': []}
    for index, (role, size) in enumerate(probe.SIZES.items()):
        value['disks'].append({'serial': probe.PREFIX + role, 'type': 'disk',
                              'size': size * 1024**3, 'ro': False, 'maj:min': f'252:{index * 16}',
                              'holders': [], 'signatures': [], 'fstype': None, 'uuid': None,
                              'children': [{'maj:min': '252:1'}] if role == 'os' else []})
    return value


class ObservationTests(unittest.TestCase):

    def test_foreign_identity_and_used_devices_refused(self):
        cases = []
        for field, value in [('uuid', '49efc20d-4b22-44e5-ac25-2ad5063b19eb'),
                             ('uuid', '04bb9cc8-63b2-4562-b6ef-46a5c0663733'),
                             ('uuid', 'b1fa1b6e-bd25-41c9-aa6f-a8f2140544aa'),
                             ('boot_id', '66933281-2e3d-498a-9bfc-38af18a6128c')]:
            item = observation()
            item[field] = value
            cases.append((field, item))
        for field, value in [('serial', 'foreign'), ('type', 'part'), ('size', True),
                             ('ro', True), ('maj:min', '252:0'), ('holders', ['dm-0']),
                             ('children', [{'maj:min': '252:17'}]), ('signatures', ['xfs']),
                             ('fstype', 'xfs'), ('uuid', probe.BOOT_ID)]:
            item = observation()
            item['disks'][1][field] = value
            cases.append((field, item))
        item = observation()
        item['swaps'] = ['252:16']
        cases.append(('swap', item))
        item = observation()
        item['mounts'].append({'target': '/foreign', 'maj:min': '252:16'})
        cases.append(('mounted', item))
        item = observation()
        item['mounts'][0]['maj:min'] = '252:16'
        cases.append(('foreign_root', item))
        for label, item in cases:
            with self.subTest(label=label), self.assertRaises(ValueError):
                probe.validate_observation(item)


    def test_global_readonly_requires_superblock_statvfs_and_all_four_erofs(self):
        expected = []
        for namespace, path, mount_id in [(11, '/union', '41'), (11, '/alias', '42'), (21, '/union', '43')]:
            expected.append({'path': path, 'mnt_ns': namespace,
                             'mounts': [{'id': mount_id, 'number': '0:77', 'root': '/', 'target': path,
                                         'filesystem': 'fuse.mergerfs', 'source': 'cache:data',
                                         'super_options': ['rw'], 'mount_options': ['rw']}],
                             'stat': {'errno': None, 'value': {'readonly': False, 'device': 77}}})
        snapshots = copy.deepcopy(expected)
        for row in snapshots:
            row['mounts'][0]['super_options'] = ['ro']
            row['stat']['value']['readonly'] = True
        opens = [{'path': row['path'], 'mnt_ns': row['mnt_ns'],
                  'outcomes': {name: {'errno': errno.EROFS, 'value': None}
                               for name in ['wronly', 'rdwr', 'create', 'truncate']}} for row in expected]
        self.assertTrue(probe.evaluate_global({'errno': None}, snapshots, opens, expected))
        for code in [errno.EACCES, errno.ENODEV, None]:
            changed = copy.deepcopy(opens)
            changed[0]['outcomes']['rdwr']['errno'] = code
            self.assertFalse(probe.evaluate_global({'errno': None}, snapshots, changed, expected))
        changed = copy.deepcopy(snapshots)
        changed[0]['mounts'][0]['super_options'] = ['rw']
        changed[0]['mounts'][0]['mount_options'] = ['ro']
        self.assertFalse(probe.evaluate_global({'errno': None}, changed, opens, expected))
        changed = copy.deepcopy(snapshots)
        changed[0]['stat']['value']['readonly'] = False
        self.assertFalse(probe.evaluate_global({'errno': None}, changed, opens, expected))
        self.assertFalse(probe.evaluate_global({'errno': errno.EBUSY}, snapshots, opens, expected))
        self.assertFalse(probe.evaluate_global({'errno': None}, [], opens, expected))
        self.assertFalse(probe.evaluate_global({'errno': None}, snapshots, [], expected))
        for field, value in [('path', '/foreign'), ('mnt_ns', 999)]:
            for side in ['snapshots', 'opens']:
                changed = copy.deepcopy(snapshots if side == 'snapshots' else opens)
                changed[0][field] = value
                with self.subTest(field=field, side=side):
                    self.assertFalse(probe.evaluate_global({'errno': None},
                        changed if side == 'snapshots' else snapshots,
                        changed if side == 'opens' else opens, expected))
        for field, value in [('id', 'foreign'), ('number', '0:99'), ('root', '/subdir'),
                             ('target', '/foreign'), ('filesystem', 'tmpfs'), ('source', 'foreign')]:
            changed = copy.deepcopy(snapshots)
            changed[0]['mounts'][0][field] = value
            with self.subTest(field=field):
                self.assertFalse(probe.evaluate_global({'errno': None}, changed, opens, expected))
        changed = copy.deepcopy(snapshots)
        changed[0]['stat']['value']['device'] = 99
        self.assertFalse(probe.evaluate_global({'errno': None}, changed, opens, expected))
        for changed in [snapshots[:1], snapshots[:2], snapshots + snapshots[:1], [snapshots[0]] * 3]:
            self.assertFalse(probe.evaluate_global({'errno': None}, changed, opens, expected))
        for changed in [opens[:1], opens[:2], opens + opens[:1], [opens[0]] * 3]:
            self.assertFalse(probe.evaluate_global({'errno': None}, snapshots, changed, expected))


if __name__ == '__main__':
    unittest.main()
