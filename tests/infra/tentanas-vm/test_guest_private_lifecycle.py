# =============================================================================
# Plik: test_guest_private_lifecycle.py
# Opis: Rzeczywiste testy odmów, trwałych dowodów i protokołu odbioru prywatnej macierzy.
# Przykład: python3 -m unittest discover -s tests/infra/tentanas-vm -p test_guest_private_lifecycle.py
# =============================================================================

import base64
import copy
from contextlib import ExitStack
import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch
import uuid

import guest_private_lifecycle as probe
import guest_storage as storage

# Bajty odpowiedzi lsblk z pierwszego odczytowego preflight stanowiska L.
LIVE_LSBLK = r'''{
   "blockdevices": [
      {
         "name": "sr0",
         "size": 378880,
         "type": "rom",
         "serial": "seed",
         "fstype": "iso9660",
         "uuid": "2026-09-08-14-40-20-00",
         "mountpoints": [],
         "maj:min": "11:0",
         "ro": true
      },{
         "name": "vda",
         "size": 12884901888,
         "type": "disk",
         "serial": "tn-c4a36ec37a-os",
         "fstype": null,
         "uuid": null,
         "mountpoints": [],
         "maj:min": "254:0",
         "ro": false,
         "children": [
            {
               "name": "vda1",
               "size": 12750667264,
               "type": "part",
               "serial": null,
               "fstype": "ext4",
               "uuid": "df4df5bb-613a-4382-8cf9-653304605a1f",
               "mountpoints": [
                   "/"
               ],
               "maj:min": "254:1",
               "ro": false
            },{
               "name": "vda14",
               "size": 3145728,
               "type": "part",
               "serial": null,
               "fstype": null,
               "uuid": null,
               "mountpoints": [],
               "maj:min": "254:14",
               "ro": false
            },{
               "name": "vda15",
               "size": 130023424,
               "type": "part",
               "serial": null,
               "fstype": "vfat",
               "uuid": "6EA5-B51D",
               "mountpoints": [
                   "/boot/efi"
               ],
               "maj:min": "254:15",
               "ro": false
            }
         ]
      },{
         "name": "vdb",
         "size": 34359738368,
         "type": "disk",
         "serial": "tn-c4a36ec37a-data1",
         "fstype": null,
         "uuid": null,
         "mountpoints": [],
         "maj:min": "254:16",
         "ro": false
      },{
         "name": "vdc",
         "size": 34359738368,
         "type": "disk",
         "serial": "tn-c4a36ec37a-data2",
         "fstype": null,
         "uuid": null,
         "mountpoints": [],
         "maj:min": "254:32",
         "ro": false
      },{
         "name": "vdd",
         "size": 42949672960,
         "type": "disk",
         "serial": "tn-c4a36ec37a-parity",
         "fstype": null,
         "uuid": null,
         "mountpoints": [],
         "maj:min": "254:48",
         "ro": false
      },{
         "name": "vde",
         "size": 42949672960,
         "type": "disk",
         "serial": "tn-c4a36ec37a-spare",
         "fstype": null,
         "uuid": null,
         "mountpoints": [],
         "maj:min": "254:64",
         "ro": false
      },{
         "name": "nvme0n1",
         "size": 1073741824,
         "type": "disk",
         "serial": "tn-c4a36ec37a-cache",
         "fstype": null,
         "uuid": null,
         "mountpoints": [],
         "maj:min": "259:0",
         "ro": false
      }
   ]
}
'''


def station(name='L'):
    vm, data, parity = probe.STATIONS[name]
    prefix = 'tn-' + vm.replace('-', '')[:10] + '-'
    disks = {role: {'serial': prefix + role, 'bytes': size * 1024**3}
             for role, size in probe.SIZES.items()}
    identifiers = iter(str(uuid.UUID(int=i)) for i in range(101, 120))
    spec = {'array_id': next(identifiers), 'operation_id': next(identifiers),
            'owner': {'org_id': 'org-default', 'addon_id': 'tentanas-a21'},
            'name': 'a21-' + name.lower(), 'filesystem': 'xfs', 'data': [], 'parity': []}
    for kind, roles in [('data', data), ('parity', parity)]:
        spec[kind] = [dict(disks[role], disk_id='disk-' + role, wwn=None,
                           expected_uuid=next(identifiers)) for role in roles]
    return {'schema': 1, 'station': name, 'vm_uuid': vm,
            'initial_boot': str(uuid.UUID(int=500)), 'source_commit': 'a' * 40,
            'helper_sha256': 'b' * 64, 'tools': {path: 'c' * 64 for path in probe.TOOLS},
            'disks': disks, 'spec': spec,
            'maintenance_ids': {kind: next(identifiers) for kind in ('sync', 'scrub', 'nochange')}
            if parity else {}}


def state_result(spec):
    rows = []
    for kind, role in [('data', 'data'), ('parity', 'parity')]:
        for index, disk in enumerate(spec[kind], start=1):
            kernel = 'vd' + chr(97 + list(probe.SIZES).index(disk['serial'].rsplit('-', 1)[1]))
            rows.append({'role': {role: index}, 'kernel_name': kernel, 'device': '/dev/' + kernel,
                         'observed_uuid': disk['expected_uuid'], 'filesystem': 'xfs',
                         'device_present': True, 'mounted': True, 'size_bytes': disk['bytes'],
                         'used_bytes': 0, 'free_bytes': disk['bytes'], 'detail': None})
    return {'array_id': spec['array_id'], 'operation_id': spec['operation_id'], 'owner': spec['owner'],
            'stage': 'ready', 'disks': rows, 'union_mounted': True, 'sync_completed_at': None,
            'detail': None, 'last_run': None}


def observation(value, created=False):
    disks = []
    expected = {d['serial']: d['expected_uuid'] for kind in ('data', 'parity') for d in value['spec'][kind]}
    for index, (role, disk) in enumerate(value['disks'].items()):
        fs_uuid = expected.get(disk['serial']) if created else None
        disks.append({'serial': disk['serial'], 'size': disk['bytes'], 'type': 'disk', 'ro': False,
                      'name': 'nvme0n1' if role == 'cache' else 'vd' + chr(97 + index),
                      'maj:min': '259:0' if role == 'cache' else f'252:{index * 16}',
                      'holders': [], 'children': [{'maj:min': '252:1'}] if role == 'os' else [],
                      'mountpoints': [], 'fstype': 'xfs' if fs_uuid else None, 'uuid': fs_uuid,
                      'signatures': [{'type': 'xfs'}] if fs_uuid else []})
    disks.append(copy.deepcopy(json.loads(LIVE_LSBLK)['blockdevices'][0]))
    return {'uuid': value['vm_uuid'], 'boot_id': value['initial_boot'], 'disks': disks,
            'mounts': [{'target': '/', 'maj:min': '252:1'}], 'swaps': []}


def device_stat(value):
    rows = {('/dev/' + disk['name']): disk for disk in value['disks']}
    def read(path):
        disk = rows[str(path)]
        major, minor = map(int, disk['maj:min'].split(':'))
        return SimpleNamespace(st_mode=stat.S_IFBLK | 0o600, st_rdev=os.makedev(major, minor))
    return read


class PrivateFixture:
    def setUp(self):
        self.stack = ExitStack()
        self.addCleanup(self.stack.close)
        self.directory = Path(self.stack.enter_context(tempfile.TemporaryDirectory()))
        self.stack.enter_context(patch.object(probe, 'UID', os.geteuid()))
        self.stack.enter_context(patch.object(probe, 'private_parents'))
        self.seed_reader = self.stack.enter_context(patch.object(probe, 'read_seed'))

    def write(self, name, raw, mode=0o600):
        path = self.directory / name
        fd = os.open(path, os.O_CREAT | os.O_EXCL | os.O_WRONLY, mode)
        try:
            os.write(fd, raw)
            os.fsync(fd)
        finally:
            os.close(fd)
        return path


class HelperCalls(PrivateFixture, unittest.TestCase):
    def setUp(self):
        super().setUp()
        self.station = station()
        self.request = {'cmd': 'elastic_create', 'operation': self.station['spec']}
        self.proof = probe.Proof(self.directory / 'proof', 'a' * 64)
        self.proof.begin('create')

    def actual_process(self, stdout, stderr=b'', code=0):
        def run(argv, **kwargs):
            self.assertEqual(argv, [str(probe.HELPER)])
            script = ('import os,sys,json,base64; '
                      'state=json.load(open(sys.argv[1])); '
                      'assert state["pending"]=="create"; '
                      'assert json.loads(sys.stdin.buffer.read())==json.loads(sys.argv[2]); '
                      'os.write(1,base64.b64decode(sys.argv[3])); '
                      'os.write(2,base64.b64decode(sys.argv[4])); sys.exit(int(sys.argv[5]))')
            return subprocess.run([sys.executable, '-c', script, str(self.proof.path / 'state.json'),
                                   json.dumps(self.request), base64.b64encode(stdout).decode(),
                                   base64.b64encode(stderr).decode(), str(code)], **kwargs)
        return run


    def test_second_create_refused_even_after_proof_reopen(self):
        value = state_result(self.station['spec'])
        probe.invoke_helper(self.station, self.request, self.proof,
                            self.actual_process(json.dumps(value).encode()))
        self.proof = probe.Proof(self.proof.path, 'a' * 64)
        calls = []
        def run(*args, **kwargs):
            calls.append(args)
            return subprocess.CompletedProcess(args, 0, json.dumps(value).encode(), b'')
        with self.assertRaises(ValueError):
            probe.invoke_helper(self.station, self.request, self.proof, run)
        self.assertEqual(calls, [])


class StorageGuards(PrivateFixture, unittest.TestCase):


    def test_guard_denials_prevent_helper_dispatch(self):
        mutations = [lambda o: o.update(uuid=str(uuid.UUID(int=2))),
                     lambda o: o.update(boot_id=str(uuid.UUID(int=3))),
                     lambda o: o['disks'][1].update(size=1),
                     lambda o: o['disks'][1].update(type='part'),
                     lambda o: o['disks'][1].update(ro=True),
                     lambda o: o['disks'][1].update(children=[{'maj:min': '252:17'}]),
                     lambda o: o['disks'][1].update(holders=['dm-1']),
                     lambda o: o['disks'][1].update(fstype='xfs'),
                     lambda o: o['disks'][1].update(signatures=[{'type': 'xfs'}]),
                     lambda o: o['swaps'].append(o['disks'][1]['maj:min']),
                     lambda o: o['mounts'].append({'target': '/foreign', 'maj:min': o['disks'][1]['maj:min']}),
                     lambda o: o['mounts'][0].update(**{'maj:min': o['disks'][1]['maj:min']}),
                     lambda o: o['disks'].append(copy.deepcopy(o['disks'][1]))]
        value = station()
        for index, mutate in enumerate(mutations):
            observed = observation(value)
            mutate(observed)
            proof = probe.Proof(self.directory / f'guard-{index}', 'a' * 64)
            storage = SimpleNamespace(observe=lambda: observed)
            with self.subTest(index=index), patch.object(probe.os, 'stat', side_effect=device_stat(observed)), \
                    patch.object(probe, 'invoke_helper') as dispatch:
                with self.assertRaises(ValueError):
                    probe.execute('preflight', value, proof, {'guest_storage.py': storage})
                dispatch.assert_not_called()
                self.assertIsNone(proof.state['pending'])


