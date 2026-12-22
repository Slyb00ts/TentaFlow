# =============================================================================
# Plik: test_guest_private_maintenance.py
# Opis: Testy rzeczywistych plików receipt i odmów odbioru prywatnej ochrony SnapRAID.
# Przykład: python3 -m unittest discover -s tests/infra/tentanas-vm -p test_guest_private_maintenance.py
# =============================================================================

import unittest
from unittest.mock import patch

import guest_private_lifecycle as probe
import test_guest_private_lifecycle as fixture


class MaintenanceTests(fixture.PrivateFixture, unittest.TestCase):
    def setUp(self):
        super().setUp()
        self.station = fixture.station('P')
        self.root = self.directory / 'root'
        self.root.mkdir(mode=0o700)
        self.stack.enter_context(patch.object(probe, 'ROOT', self.root))
        self.write('root/.storage.lock', b'')
        self.proof = probe.Proof(self.directory / 'proof', 'a' * 64)


    def test_phase_refusal_prevents_all_reads_and_helper_dispatch(self):
        with patch.object(probe, 'invoke_helper') as invoke, patch.object(probe, 'read_namespace', create=True) as read:
            with self.assertRaises(ValueError):
                probe.p_maintenance(self.station, 'sync', self.proof, {}, {}, lambda *args: self.fail('odczyt danych'))
            invoke.assert_not_called()
            read.assert_not_called()


if __name__ == '__main__':
    unittest.main()
