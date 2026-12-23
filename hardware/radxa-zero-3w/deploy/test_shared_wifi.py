import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock

import dbus

from shared_wifi import SharedWifi, unique_car_ap


class CarApTest(unittest.TestCase):
    def test_only_fresh_unique_match(self):
        ap = dict(Ssid=dbus.ByteArray(b'lab'), LastSeen=10, HwAddress='02:00:00:00:00:01')
        other = dict(ap, Ssid=b'other')
        self.assertEqual(unique_car_ap(b'lab', [ap, other], 100), bytes.fromhex('020000000001'))
        for candidates in ([], [other], [ap, dict(ap, HwAddress='02:00:00:00:00:02')],
                           [dict(ap, LastSeen=-1)], [dict(ap, HwAddress='ff:ff:ff:ff:ff:ff')]):
            self.assertIsNone(unique_car_ap(b'lab', candidates, 100))
        self.assertIsNone(unique_car_ap(b'lab', [ap], 131))

    def test_failed_pin_retries_without_restriction_then_rediscovers(self):
        with tempfile.TemporaryDirectory() as tmp:
            link = SharedWifi.__new__(SharedWifi)
            link.cfg = Mock(runtime_dir=Path(tmp), iface='wlan0')
            link.nic = '/nic'
            link.active = link.child = link.key = None
            link.skip_pin_once = False
            link.dmc = Mock()
            link.props = Mock()
            link.props.return_value.Get.return_value = '/'
            link.nm = Mock()
            link.nm.AddAndActivateConnection2.return_value = ('/s', '/a', {})
            link.cached_ap = Mock(return_value=dbus.ByteArray(bytes.fromhex('020000000001')))
            for pinned in (True, False, True):
                self.assertTrue(link.join('profile', b'\x02\x03\x08lab12345678'))
                args = link.nm.AddAndActivateConnection2.call_args.args
                self.assertEqual('bssid' in args[0]['802-11-wireless'], pinned)
                self.assertEqual(args[3]['persist'], 'volatile')
                self.assertFalse(link.join('profile', b'\x02\x03\x08lab12345678'))
                link.close()
