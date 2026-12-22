# =============================================================================
# Plik: test_guest_e2_snapraid.py
# Opis: Lokalne testy faz E2, trwałych plików, parserów i dziedziczenia locka.
# Przykład: python3 -B -m unittest discover -s tests/infra/tentanas-vm -p test_guest_e2_snapraid.py
# =============================================================================

import contextlib
import io
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest import mock

import guest_e2_snapraid as harness
import guest_storage as storage

CHECKPOINT = {'bootId': 'boot', 'journalSha256': 'journal', 'stationSha256': 'station'}


class PayloadTests(unittest.TestCase):


    def test_timeout_preserves_pending_and_never_retries(self):
        with tempfile.TemporaryDirectory() as directory, mock.patch.object(harness, 'BASE', Path(directory)):
            base = Path(directory)
            (base / 'logs').mkdir()
            measured = {'binary_sha256': 'binary', 'files': ['config'], 'config': '/fixed/config'}
            state = {'initial': measured, 'original': {}}
            with mock.patch.object(harness, 'guard', return_value=measured), mock.patch.object(harness, 'corpus_metrics', return_value={}), \
                    mock.patch.object(harness.subprocess, 'run', side_effect=subprocess.TimeoutExpired('snapraid', 300)) as run, \
                    mock.patch.object(harness.os, 'fsync', wraps=os.fsync) as sync, \
                    self.assertRaises(subprocess.TimeoutExpired):
                harness.run_snap(mock.Mock(), storage, mock.Mock(), state, '02-sync', ['sync'], 0, {})
            self.assertEqual(json.loads((base / 'state.json').read_text())['pending'], '02-sync')
            run.assert_called_once()
            self.assertGreaterEqual(sync.call_count, 6)

    def test_no_mutation_on_foreign_phase_or_failed_guard(self):
        with mock.patch.object(harness, 'load_fixture') as load, contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(harness.main(['corrupt']), 1)
            load.assert_not_called()
        for phase in harness.PHASES:
            with mock.patch.object(harness, 'guard', side_effect=ValueError('identity mismatch')), \
                    mock.patch.object(harness, 'persist') as persist, mock.patch.object(harness.subprocess, 'run') as run, \
                    self.assertRaises(ValueError):
                harness.execute(phase, mock.Mock(), storage, mock.Mock(), {}, CHECKPOINT)
            persist.assert_not_called()
            run.assert_not_called()


if __name__ == '__main__':
    unittest.main()
