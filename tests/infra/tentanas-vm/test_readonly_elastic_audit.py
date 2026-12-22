# =============================================================================
# Plik: test_readonly_elastic_audit.py
# Opis: Lokalne testy parserów i odczytowych granic sondy E2, bez dostępu do VM.
# Przykład: python3 -B -m unittest discover -s tests/infra/tentanas-vm -p test_readonly_elastic_audit.py
# =============================================================================

import hashlib
import copy
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest import mock

loader = importlib.util.spec_from_file_location('audit', Path(__file__).with_name('readonly-elastic-audit.py'))
audit = importlib.util.module_from_spec(loader)
loader.loader.exec_module(audit)


def station(specs=()):
    cases = {name: {'filesystem': fs, 'dataRoles': data, 'parityRoles': parity,
                   'cacheRoles': [], 'spec': None, 'pins': None}
             for name, (fs, data, parity) in audit.CASES.items()}
    for spec in specs:
        cases[spec['name']].update(spec=copy.deepcopy(spec), pins={
            'ownerSha256': hashlib.sha256(json.dumps(spec['owner'], sort_keys=True).encode()).hexdigest(),
            'specSha256': hashlib.sha256(json.dumps(spec, sort_keys=True).encode()).hexdigest(),
            'configSha256': 'c' * 64 if spec['parity'] else None})
    return {'schema': 1, 'stage': 'postcreate' if specs else 'create',
            'vm': {'uuid': audit.VM_UUID, 'baseUrl': 'https://127.0.0.1:34961',
                   'manifestSha256': 'a' * 64,
                   'disks': {role: {'serial': 'tn-561fce56b0-' + role, 'bytes': size * audit.GIB}
                             for role, size in audit.DISK_SIZES.items()}},
            'deployment': {'coreSha256': 'a' * 64, 'helperSha256': 'b' * 64, 'wasmSha256': 'c' * 64,
                           'coreVersion': '0.8.0', 'helperVersion': '0.8.0'},
            'nodeId': 'd' * 64, 'cases': cases}


def journal(name='e2-xfs-two'):
    filesystem, roles, *_ = audit.expected_paths(name)
    spec = {'array_id': '11111111-1111-4111-8111-111111111111',
            'operation_id': '22222222-2222-4222-8222-222222222222',
            'owner': {'org_id': 'private-org', 'addon_id': 'private-addon'},
            'name': name, 'filesystem': filesystem, 'data': [], 'parity': []}
    for role, index, suffix, _ in roles:
        serial = 'tn-561fce56b0-' + suffix
        spec[role].append({'disk_id': suffix, 'serial': serial, 'wwn': None,
                           'bytes': audit.DISK_SIZES[suffix] * audit.GIB, 'expected_uuid': f'33333333-3333-4333-8333-3333333333{0 if role == "data" else 1}{index}'})
    if name == 'e2-ext4-zero':
        spec['array_id'] = '44444444-4444-4444-8444-444444444444'
        spec['operation_id'] = '55555555-5555-4555-8555-555555555555'
        spec['data'][0]['expected_uuid'] = '66666666-6666-4666-8666-666666666666'
    return {'schema': 1, 'spec': spec, 'stage': 'ready', 'pending': None,
            'formatted': [{role: index} for role, index, _, _ in roles], 'boot_id': audit.VM_UUID,
            'sync_completed_at': '2026-09-07T12:00:00Z' if spec['parity'] else None, 'detail': None}


class AuditTests(unittest.TestCase):
    def test_candidate_reads_only_explicit_attempt_without_accepting_ready(self):
        value = journal()
        value['spec']['owner'] = {'org_id': 'org-default', 'addon_id': 'tentanas-07ec21cd'}
        value.update(stage='needs_attention', pending={'format': {'data': 1}}, formatted=[])
        contract = station()
        disks = [{'type': 'disk', 'name': f'/dev/test{i}', 'maj:min': f'8:{i}', 'ro': False,
                  'serial': disk['serial'], 'size': disk['bytes']}
                 for i, disk in enumerate(contract['vm']['disks'].values())]
        with tempfile.TemporaryDirectory() as directory, mock.patch.object(audit, 'UID', os.getuid()), \
                mock.patch.object(audit, 'ROOT', Path(directory)), mock.patch.object(audit, 'safe_parents'), \
                mock.patch.object(Path, 'read_text', return_value=audit.VM_UUID), \
                mock.patch.object(audit, 'command', return_value=subprocess.CompletedProcess([], 0, json.dumps({'blockdevices': disks}), '')):
            root = Path(directory)
            path = root / (value['spec']['array_id'] + '.json')
            path.write_text(json.dumps(value))
            path.chmod(0o600)
            (root / '.storage.lock').touch(mode=0o600)
            config = root / 'config'
            config.write_bytes(b'config fixture')
            config.chmod(0o600)
            paths = audit.expected_paths('e2-xfs-two')
            before = path.read_bytes()
            with mock.patch.object(audit, 'expected_paths', return_value=(*paths[:2], str(config), *paths[3:])):
                report = {}
                audit.candidate('e2-xfs-two', report, contract, value['spec']['array_id'], value['spec']['operation_id'])
                self.assertEqual(report['status'], 'candidate')
                self.assertEqual(report['journal']['stage'], 'needs_attention')
                self.assertEqual(report['journal_sha256'], hashlib.sha256(before).hexdigest())
                self.assertEqual(report['pins']['configSha256'], hashlib.sha256(b'config fixture').hexdigest())
                self.assertEqual(path.read_bytes(), before)
                with self.assertRaisesRegex(ValueError, 'Obca próba'):
                    audit.candidate('e2-xfs-two', {}, contract, value['spec']['array_id'], '77777777-7777-4777-8777-777777777777')
                with (root / '.storage.lock').open('rb') as lock:
                    audit.fcntl.flock(lock, audit.fcntl.LOCK_EX | audit.fcntl.LOCK_NB)
                    with self.assertRaises(BlockingIOError):
                        audit.candidate('e2-xfs-two', {}, contract, value['spec']['array_id'], value['spec']['operation_id'])
                (root / '.storage.lock').unlink()
                with self.assertRaises(FileNotFoundError):
                    audit.candidate('e2-xfs-two', {}, contract, value['spec']['array_id'], value['spec']['operation_id'])
                self.assertFalse((root / '.storage.lock').exists())


    def test_command_uses_no_stdin_no_shell_and_bounded_wait(self):
        with mock.patch.object(audit.subprocess, 'run', return_value='result') as run:
            self.assertEqual(audit.command(['/usr/bin/lsblk', '--json']), 'result')
            self.assertEqual(run.call_args.kwargs['stdin'], subprocess.DEVNULL)
            self.assertNotIn('shell', run.call_args.kwargs)
            self.assertEqual(run.call_args.kwargs['timeout'], 20)


if __name__ == '__main__':
    unittest.main()
