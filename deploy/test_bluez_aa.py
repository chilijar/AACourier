"""运行：/usr/bin/python3 -B -m unittest discover -s deploy。无需真机或系统总线。"""
from io import StringIO
import socket
import time
import unittest
from unittest.mock import Mock, patch

from bluez_aa import DEVICE, HFP_AG, Phones, Rejected, Wireless, tcp_state, wait_for_adapter
from pair_phone import Pairing
from roles import Roles, PHONE, CAR, CAR_EIR, IAP_SERVER
from tempfile import TemporaryDirectory
from pathlib import Path

ADAPTER = '/org/bluez/hci0'
A = ADAPTER + '/dev_01_02_03_04_05_06'
B = ADAPTER + '/dev_11_12_13_14_15_16'
OTHER = B.replace('hci0', 'hci1')
OK = dict(Paired=True, Trusted=True, Icon='phone')


class PhonesTest(unittest.TestCase):
    @patch('bluez_aa.time.sleep')
    @patch('bluez_aa.dbus.Interface')
    def test_wait_for_adapter_during_bluez_startup(self, interface, sleep):
        from dbus import DBusException
        get = interface.return_value.Get
        get.side_effect = [DBusException(name='org.freedesktop.DBus.Error.NameHasNoOwner'),
                           DBusException(name='org.freedesktop.DBus.Error.UnknownMethod'),
                           'controller']
        wait_for_adapter(Mock(), 'hci0')
        self.assertEqual(get.call_count, 3)
        self.assertEqual(sleep.call_count, 2)

    def test_reconnect_rotates_only_authorized_phones(self):
        phones = Phones(ADAPTER, Roles('controller'))
        devices = {A: OK, B: dict(OK, Icon='', Class=0x5a020c), OTHER: OK,
                   A+'1': dict(OK, Icon='audio-card'), A+'2': dict(OK, Blocked=True)}
        self.assertEqual(phones.candidate(devices, 0, False), A)
        self.assertIsNone(phones.candidate(devices, 2, False))
        self.assertEqual(phones.candidate(devices, 21, False), B)
        self.assertIsNone(phones.candidate(devices, 45, True))
        del devices[B]
        self.assertEqual(phones.candidate(devices, 62, False), A)

    @patch('bluez_aa.dbus.Interface')
    def test_le_connection_does_not_suppress_classic_wakeup(self, interface):
        roles = Roles('controller')
        with patch('bluez_aa.dbus.service.Object.__init__', return_value=None):
            with patch('bluez_aa.Roles'):
                wireless = Wireless(Mock(), Mock(adapter='hci0', state_dir=Path('/unused')), Mock())
        wireless.roles = roles
        peer = interface.return_value
        props = dict(OK, Connected=True, UUIDs=[HFP_AG])
        wireless.reconnect(A, props)
        peer.ConnectProfile.assert_not_called()
        roles.remember(A, PHONE)
        wireless.reconnect(A, props)
        self.assertEqual(peer.ConnectProfile.call_args.args, (HFP_AG,))
        error = Mock()
        error.get_dbus_name.return_value = 'org.bluez.Error.NotAvailable'
        peer.ConnectProfile.call_args.kwargs['error_handler'](error)
        self.assertFalse(wireless.connecting)
        wireless.reconnect(A, props)
        peer.Connect.assert_called_once()
        peer.Connect.call_args.kwargs['reply_handler']()
        self.assertFalse(wireless.connecting)

    def test_switch_after_projection_and_failed_exchange(self):
        phones = Phones(ADAPTER, Roles('controller'))
        for device, props in ((OTHER, OK), (A, dict(OK, Paired=False)),
                              (A, dict(OK, Trusted=False)), (B, dict(OK, Blocked=True))):
            with self.assertRaises(Rejected):
                phones.begin(device, props, 0, False)
        phones.begin(A, OK, 1, False)
        with self.assertRaises(Rejected):
            phones.begin(B, OK, 2, False)
        phones.finish(3, True)
        with self.assertRaises(Rejected):
            phones.begin(B, OK, 4, False)  # Wi-Fi 已连，TCP 尚未到
        with self.assertRaises(Rejected):
            phones.begin(B, OK, 9, True)
        phones.begin(B, OK, 12, False)  # A 已断开，不必删绑定或重启
        phones.finish(13, False)
        phones.begin(A, OK, 14, False)

    def test_listener_and_active_socket_are_distinct(self):
        with socket.socket() as listener:
            listener.bind(('127.0.0.1', 0))
            listener.listen()
            endpoint = '%s:%d' % listener.getsockname()
            self.assertEqual(tcp_state(endpoint), (True, False))
            with socket.create_connection(listener.getsockname()), listener.accept()[0]:
                self.assertEqual(tcp_state(endpoint), (True, True))
            self.assertEqual(tcp_state(endpoint), (True, False))

    @patch('pair_phone.dbus.Interface')
    def test_phone_only_confirmation_trusts_only_the_first_paired_device(self, interface):
        with patch('pair_phone.dbus.service.Object.__init__', return_value=None):
            agent = Pairing(Mock(), ADAPTER, Mock(), confirm_on_phone=True)
        accept, reject = Mock(), Mock()
        agent.RequestConfirmation(A, 123, accept, reject, sender=agent.bluez)
        accept.assert_called_once()
        interface.return_value.Set.assert_not_called()
        with self.assertRaises(Rejected):
            agent.RequestConfirmation(B, 456, Mock(), Mock(), sender=agent.bluez)
        agent.paired(DEVICE, {'Paired': True}, [], B)
        interface.return_value.Set.assert_not_called()
        agent.paired(DEVICE, {'Paired': True}, [], A)
        interface.return_value.Set.assert_called_once_with(DEVICE, 'Trusted', True)

    @patch('pair_phone.dbus.Interface')
    def test_numeric_confirmation_is_bound_to_one_device_and_window(self, interface):
        with patch('pair_phone.dbus.service.Object.__init__', return_value=None):
            agent = Pairing(Mock(), ADAPTER, Mock())
        agent.bluez = ':1.12'
        accept, reject = Mock(), Mock()
        agent.RequestConfirmation(A, 123, accept, reject, sender=agent.bluez)
        with self.assertRaises(Rejected):
            agent.RequestConfirmation(B, 123, accept, reject, sender=agent.bluez)
        agent.answer(StringIO('000123\n'), None)
        accept.assert_called_once()
        agent.paired(DEVICE, {'Paired': True}, [], B)
        interface.return_value.Set.assert_not_called()
        agent.paired(DEVICE, {'Paired': True}, [], A)
        interface.return_value.Set.assert_called_once_with(DEVICE, 'Trusted', True)
        agent.deadline = time.monotonic() - 1
        with self.assertRaises(Rejected):
            agent.AuthorizeService(A, 'service', sender=agent.bluez)


class RolesTest(unittest.TestCase):
    def test_car_service_blocks_phone_even_with_phone_icon(self):
        roles = Roles('controller')
        phones = Phones(ADAPTER, roles)
        for now, service in enumerate((CAR_EIR, IAP_SERVER.upper())):
            car = dict(OK, UUIDs=[service], Alias='Galaxy')
            self.assertTrue(roles.eligible(A, car, CAR))
            with self.assertRaises(Rejected):
                phones.begin(A, car, 0, False)
            self.assertEqual(phones.candidate({A: car, B: dict(OK, Alias='BMW')}, now * 21, False), B)
        with self.assertRaises(Rejected):
            phones.begin(A, dict(OK, Icon='audio-card'), 0, False)
        roles.remember(A, CAR)
        with self.assertRaises(Rejected):
            phones.begin(A, OK, 1, False)
        with self.assertRaises(ValueError):
            roles.remember(A, PHONE)

    def test_no_promotion_without_wpp_and_fresh_handshake(self):
        roles = Roles('controller')
        phones = Phones(ADAPTER, roles)
        phones.begin(B, OK, 0, False)
        phones.finish(1, False)
        phones.handshake(2, True)
        self.assertIsNone(roles.role(B))
        phones.begin(B, OK, 3, False)
        phones.finish(4, True)
        phones.handshake(5, False)
        phones.handshake(25, True)
        self.assertIsNone(roles.role(B))

    def test_tcp_before_aa_ready_preserves_pending_phone(self):
        roles = Roles('controller')
        roles.remember(A, PHONE)
        phones = Phones(ADAPTER, roles)
        phones.begin(B, OK, 1, False)
        phones.finish(2, True)
        phones.handshake(3, False)
        self.assertTrue(phones.busy(3, True))
        self.assertTrue(roles.preferred(A, PHONE))
        phones.handshake(4, True)
        self.assertTrue(roles.preferred(B, PHONE))

    def test_history_survives_restart_without_granting_trust(self):
        with TemporaryDirectory() as tmp:
            state = Path(tmp) / 'devices.json'
            phones = Phones(ADAPTER, Roles('controller', state))
            phones.begin(B, OK, 1, False)
            phones.finish(2, True)
            phones.handshake(3, True)
            self.assertEqual(state.stat().st_mode & 0o777, 0o600)
            roles = Roles('controller', state)
            self.assertEqual(roles.role(OTHER), PHONE)  # 同一本机地址，hci 编号变化
            self.assertIsNone(Roles('other-controller', state).role(B))
            self.assertFalse(roles.eligible(B, dict(OK, UUIDs=[CAR_EIR]), CAR))
            self.assertFalse(roles.eligible(B, dict(OK, Trusted=False), PHONE))
            choices = Phones(ADAPTER, roles)
            self.assertEqual(choices.candidate({A: OK, B: OK}, 0, False), B)
            self.assertEqual(choices.candidate({A: OK, B: OK}, 21, False), A)

    @patch('bluez_car.subprocess.Popen')
    @patch('bluez_car.dbus.Interface')
    def test_car_profiles_share_one_bootstrap_and_require_trust(self, interface, popen):
        import dbus.service
        from bluez_car import Accessory, CAR_PATH, CAR_INCOMING_PATH, IAP_PHONE
        roles = Roles('controller')
        wireless = Mock(roles=roles, phones=Phones(ADAPTER, roles))
        manager = Mock()
        with patch.object(dbus.service.Object, '__init__', return_value=None), \
             patch.object(dbus.service.Object, 'add_to_connection'):
            accessory = Accessory(wireless, manager)
        self.assertEqual([c.args[:2] for c in manager.RegisterProfile.call_args_list],
                         [(CAR_PATH, IAP_SERVER), (CAR_INCOMING_PATH, IAP_PHONE)])
        interface.return_value.GetAll.return_value = dict(OK, Trusted=False)
        fd = Mock()
        with self.assertRaises(dbus.DBusException):
            accessory.NewConnection(A, fd, {}, path=CAR_INCOMING_PATH)
        fd.take.assert_not_called()
        interface.return_value.GetAll.return_value = OK
        local, remote = socket.socketpair()
        with local, remote:
            fd.take.return_value = local.detach()
            accessory.NewConnection(A, fd, {}, path=CAR_INCOMING_PATH)
        self.assertEqual(accessory.owner, A)
        accessory.RequestDisconnection(A, path=CAR_PATH)
        popen.return_value.terminate.assert_not_called()
        with self.assertRaises(dbus.DBusException):
            accessory.NewConnection(A, fd, {}, path=CAR_PATH)
        accessory.RequestDisconnection(A, path=CAR_INCOMING_PATH)
        popen.return_value.terminate.assert_called_once()
        accessory.child = None
        accessory.owner = B
        interface.return_value.GetAll.return_value = dict(OK, UUIDs=[IAP_SERVER])
        local, remote = socket.socketpair()
        with local, remote:
            fd.take.return_value = local.detach()
            accessory.NewConnection(B, fd, {}, path=CAR_PATH)
        self.assertEqual(accessory.owner, B)

    @patch('shared_wifi.subprocess.Popen')
    def test_shared_waits_for_runtime_endpoint_and_uses_dhcp_address(self, popen):
        from shared_wifi import SharedWifi
        from bluez_car import NM
        cfg = Mock(iface='testwifi', courier='/test/aacourier', aa_port=5277)
        shared = object.__new__(SharedWifi)
        shared.cfg = cfg
        shared.wireless = Mock(roles=Roles('02:00:00:00:00:02'))
        shared.wireless.car.device_uuid = 'A5228B06-6704-4B50-9F84-3F84F6401817'
        shared.nic, shared.active = '/nic', '/active'
        shared.network_pending = False
        shared.retry_at = 0
        shared.join_deadline = float("inf")
        shared.hint_deadline = float("inf")
        shared.profile_id = "car-profile"
        shared.hint = None
        shared.child = shared.endpoint = shared.running_target = None
        shared.ssid = 'lab'
        shared.key = Path('/run/test/key')
        cfg.state_dir = Path('/var/lib/test')
        cfg.runtime_dir = Path(self.enterContext(TemporaryDirectory()))
        values = {('/nic', NM + '.Device', 'ActiveConnection'): '/active',
                  ('/active', NM + '.Connection.Active', 'State'): 2,
                  ('/active', NM + '.Connection.Active', 'Ip4Config'): '/address',
                  ('/address', NM + '.IP4Config', 'AddressData'): [{'address': '192.0.2.40', 'prefix': 24}],
                  ('/nic', NM + '.Device.Wireless', 'HwAddress'): '02:00:00:00:00:03',
                  ('/nic', NM + '.Device.Wireless', 'ActiveAccessPoint'): '/ap',
                  ('/ap', NM + '.AccessPoint', 'HwAddress'): '02:00:00:00:00:01'}
        shared.props = lambda path: Mock(**{'Get.side_effect': lambda iface, prop: values[path, iface, prop]})
        shared.update()
        popen.assert_not_called()
        shared.hint_deadline = 0
        shared.update()
        auto = popen.call_args.args[0]
        self.assertEqual(auto[auto.index('--car') + 1], 'auto')
        self.assertEqual(auto[auto.index('--car-iface') + 1], 'testwifi')
        self.assertIn('/var/lib/test/pairing-mdns-car-profile', auto)
        env = popen.call_args.kwargs['env']
        self.assertEqual(env['AAC_IAP2_DEVICE_UUID'], shared.wireless.car.device_uuid)
        self.assertEqual(env['AAC_CAR_LOCAL_IP'], '192.0.2.40')
        self.assertEqual(env['AAC_CAR_BT_ID'], '02:00:00:00:00:02')
        self.assertEqual(env['AAC_CAR_WIFI_ID'], '02:00:00:00:00:03')
        self.assertEqual(shared.active, '/active')
        shared.child.poll.return_value = None
        shared.retry_at = 0
        shared.update()
        popen.assert_called_once()
        shared.set_endpoint(bytes([192, 0, 2, 42, 0x1b, 0x58]))
        shared.update()
        args = popen.call_args.args[0]
        self.assertIn('listen/192.0.2.40:5277', args)
        self.assertIn('192.0.2.42:7000', args)
        self.assertEqual(cfg.bssid, '02:00:00:00:00:01')

    def test_car_network_is_scoped_and_rejects_invalid_credentials(self):
        from bluez_car import wifi_settings
        raw = bytes([2, 3, 8]) + b'car12345678'
        cfg = wifi_settings(raw, 'wlan1', 'test')
        self.assertEqual(cfg['connection']['interface-name'], 'wlan1')
        self.assertEqual(cfg['802-11-wireless']['ssid'], b'car')
        self.assertTrue(cfg['ipv4']['never-default'])
        for malformed in (raw[:-1], b'\x00' + raw[1:], raw + b'extra'):
            with self.assertRaises(ValueError):
                wifi_settings(malformed, 'wlan1', 'test')
