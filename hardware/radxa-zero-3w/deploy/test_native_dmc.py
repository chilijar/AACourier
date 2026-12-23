import os
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest import TestCase
from unittest.mock import Mock, patch

from native_dmc import NativeDmc


class NativeDmcTest(TestCase):
    def setUp(self):
        self.enterContext(patch.dict(os.environ, AAC_DMC_MIN_HZ='780000000'))
        self.root = Path(self.enterContext(TemporaryDirectory()))
        self.dev = self.root / 'dmc'
        self.dev.mkdir()
        for name, value in [('governor', 'dmc_ondemand'), ('min_freq', '324000000'),
                            ('max_freq', '1056000000'), ('available_frequencies', '324000000 528000000 780000000 1056000000')]:
            (self.dev / name).write_text(value)
        self.guard = NativeDmc(self.root, self.dev)
        self.child = Mock(pid=42)
        self.child.poll.return_value = None
        for name in ('native-avc', 'aa-online'):
            (self.root / name).write_text('42')

    def minimum(self):
        return int(self.guard.minimum.read_text())

    def test_requires_live_car_transcoder_and_phone_without_iap_auth(self):
        for name in ('native-avc', 'aa-online'):
            marker = self.root / name
            marker.write_text('41')
            self.guard.update(self.child)
            self.assertEqual(self.minimum(), 324000000)
            marker.write_text('42')
            self.guard.update(self.child)
            self.assertEqual(self.minimum(), 780000000)
            marker.unlink()
            self.guard.update(self.child)
            self.assertEqual(self.minimum(), 324000000)
            marker.write_text('42')

    def test_child_exit_then_supervisor_crash(self):
        self.guard.minimum.write_text('528000000')
        self.guard.update(self.child)
        self.child.poll.return_value = -9
        self.guard.update(self.child)
        self.assertEqual(self.minimum(), 528000000)
        self.child.poll.return_value = None
        self.guard.update(self.child)
        self.guard.update(self.child)
        self.assertEqual(self.minimum(), 780000000)
        NativeDmc(self.root, self.dev).restore()
        self.assertEqual(self.minimum(), 528000000)
        self.assertFalse(self.guard.record.exists())

    def test_preserves_admin_changes_and_limits(self):
        self.guard.update(self.child)
        self.guard.minimum.write_text('1056000000')
        self.guard.update(None)
        self.guard.update(self.child)
        self.assertEqual(self.minimum(), 1056000000)
        self.assertFalse(self.guard.record.exists())
        self.guard.update(None)
        self.guard.minimum.write_text('324000000')
        (self.dev / 'max_freq').write_text('528000000')
        self.guard.update(self.child)
        self.assertEqual(self.minimum(), 324000000)

    def test_disabled_and_missing_device(self):
        with patch.dict(os.environ, AAC_DMC_MIN_HZ='0'):
            self.guard.update(self.child)
        self.assertEqual(self.minimum(), 324000000)
        NativeDmc(self.root, self.dev / 'absent').update(self.child)
        self.assertFalse(self.guard.record.exists())
