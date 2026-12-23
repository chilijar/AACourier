import unittest
import sys
from unittest.mock import patch

from shared_wifi import CARPLAY_PHONE, ensure_phone_advertised, phone_advertised, management_command


class CarPlayEirTest(unittest.TestCase):
    def test_command_stdin_stays_open_until_management_ack(self):
        # systemd 的 /dev/null 会立即报告可读（EOF），btmgmt 此时可能没有回执就退出。
        probe = 'import select,sys; print(bool(select.select([sys.stdin], [], [], 0)[0]))'
        self.assertEqual(management_command([sys.executable, '-c', probe]).stdout.strip(), 'False')

    def test_ignores_unrelated_events_and_preserves_other_services(self):
        def reply(fields):
            return '> HCI Event: 0x0e plen 245\n  01 51 0c 00 01 ' + fields.ljust(240, b'\x00').hex(' ')

        other = b'\x11\x07' + bytes(range(16))
        self.assertIsNone(phone_advertised('> HCI Event: 0x08 plen 4\n00 81 00 02'))
        self.assertIsNone(phone_advertised(reply(other).replace('51 0c', '52 0c')))
        self.assertIsNone(phone_advertised(reply(other)[:-3]))
        self.assertIsNone(phone_advertised(reply(b'\xff\x07')))
        self.assertIsNone(phone_advertised(reply(b'\x10\x07' + bytes(15))))
        self.assertFalse(phone_advertised(reply(other)))
        self.assertTrue(phone_advertised(reply(other + b'\x11\x06' + CARPLAY_PHONE.bytes[::-1])))
        with patch('shared_wifi.subprocess.run') as run:
            run.return_value.stdout = reply(other + b'\x11\x06' + CARPLAY_PHONE.bytes[::-1])
            self.assertTrue(ensure_phone_advertised('hci1'))
            self.assertEqual(run.call_count, 1)
            run.return_value.stdout = reply(other)
            self.assertFalse(ensure_phone_advertised('hci1'))
            self.assertEqual(run.call_args.args[0], ['btmgmt', '-i', '1', 'add-uuid', str(CARPLAY_PHONE), '0'])
