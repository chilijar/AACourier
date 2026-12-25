"""运行：/usr/bin/python3 -B -m unittest discover -s hardware/radxa-zero-3w/deploy。无需真机或系统总线。"""
from io import StringIO
from pathlib import Path
import socket
from tempfile import TemporaryDirectory
import time
import unittest
import dbus
import uuid
from unittest.mock import Mock, call, patch

from bluez_aa import ADAPTER as ADAPTER_IFACE
from bluez_aa import (DEVICE, DISCOVERABLE_LEASE, HFP_AG, PAIRING_WINDOW, Phones, Rejected, RepairAgent, SharedVisibility, new_peer_role,
                      Wireless, bluetooth_control, set_discoverable, tcp_state, wait_for_adapter)
from pair_phone import Pairing, run_window
from roles import Roles, PHONE, CAR, CAR_EIR, IAP_SERVER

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

    @patch('pair_phone.GLib.timeout_add')
    @patch('pair_phone.dbus.Interface')
    def test_phone_only_confirmation_trusts_only_the_first_paired_device(self, interface, timer):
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
        self.assertEqual(interface.return_value.Set.call_args_list, [
            call(DEVICE, 'Trusted', True, timeout=2), call(ADAPTER_IFACE, 'Pairable', False, timeout=2)])
        agent.loop.quit.assert_not_called()
        agent.AuthorizeService(A, HFP_AG, sender=agent.bluez)
        with self.assertRaises(Rejected):
            agent.AuthorizeService(B, HFP_AG, sender=agent.bluez)
        with self.assertRaises(Rejected):
            agent.RequestConfirmation(B, 456, Mock(), Mock(), sender=agent.bluez)
        timer.assert_called_once()
        timer.call_args.args[1]()
        agent.loop.quit.assert_called_once()

    @patch('pair_phone.GLib.timeout_add')
    @patch('pair_phone.dbus.Interface')
    def test_fresh_bond_completes_repair_without_paired_transition(self, interface, timer):
        with patch('pair_phone.dbus.service.Object.__init__', return_value=None):
            agent = Pairing(Mock(), ADAPTER, Mock(), confirm_on_phone=True)
        props = interface.return_value
        props.Get.return_value = True  # Paired was already true before re-pairing.
        agent.paired(DEVICE, {'Bonded': True}, [], A)
        agent.RequestConfirmation(A, 123, Mock(), Mock(), sender=agent.bluez)
        agent.paired(DEVICE, {'Connected': True}, [], A)
        agent.paired(DEVICE, {'Bonded': True}, [], B)
        props.Set.assert_not_called()
        agent.paired(DEVICE, {'Bonded': True}, [], A)
        props.Get.assert_called_once_with(DEVICE, 'Paired', timeout=2)
        props.Set.assert_any_call(DEVICE, 'Trusted', True, timeout=2)
        self.assertTrue(agent.complete)
        timer.assert_called_once()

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
        with patch('pair_phone.GLib.timeout_add'):
            agent.paired(DEVICE, {'Paired': True}, [], A)
        interface.return_value.Set.assert_any_call(DEVICE, 'Trusted', True, timeout=2)
        agent.deadline = time.monotonic() - 1
        with self.assertRaises(Rejected):
            agent.AuthorizeService(A, 'service', sender=agent.bluez)


class SharedVisibilityTest(unittest.TestCase):
    def setUp(self):
        tmp = self.enterContext(TemporaryDirectory())
        self.path = Path(tmp)
        interface = self.enterContext(patch('bluez_aa.dbus.Interface'))
        self.set_scan = self.enterContext(patch('bluez_aa.set_discoverable'))
        self.adapter = dict(Powered=True, Discoverable=False, Pairable=False, PairableTimeout=0, DiscoverableTimeout=0,
                            Address='02:00:00:00:00:05', Alias='Box 02:00:00:00:00:05')
        self.props = interface.return_value
        self.props.GetAll.side_effect = lambda *args, **kwargs: self.adapter.copy()
        self.props.Set.side_effect = lambda iface, key, value, **kwargs: self.adapter.update({key: value})
        self.set_scan.side_effect = lambda adapter, lease: self.adapter.update(Discoverable=bool(lease))
        cfg = Mock(adapter='hci0', runtime_dir=self.path, state_dir=self.path, endpoint=None)
        wireless = Mock(cfg=cfg, child=Mock(), phones=Mock(adapter=ADAPTER))
        self.shared = Mock(child=None)
        self.visibility = SharedVisibility(wireless, self.shared)

    def test_connection_transitions_without_listener_or_wpp(self):
        self.assertTrue(self.visibility.tick())
        self.assertTrue(self.adapter['Pairable'])
        self.assertEqual(self.adapter['PairableTimeout'], PAIRING_WINDOW)
        self.assertEqual(self.adapter['DiscoverableTimeout'], 180)
        self.assertEqual(self.adapter['Alias'], 'AACourier')
        self.set_scan.assert_called_once_with('hci0', DISCOVERABLE_LEASE)
        self.shared.child = Mock(pid=123, **{'poll.return_value': None})
        aa, car = self.path / 'aa-online', self.path / 'car-online'
        aa.write_text('123\n')
        car.write_text('124')
        self.visibility.tick()
        self.set_scan.assert_called_once()
        car.write_text('123')
        self.visibility.tick()
        self.assertFalse(self.adapter['Pairable'])
        self.assertEqual(self.set_scan.call_args.args, ('hci0', 0))
        aa.unlink()
        self.visibility.tick()
        self.assertTrue(self.adapter['Pairable'])
        self.assertEqual(self.set_scan.call_args.args, ('hci0', DISCOVERABLE_LEASE))
        aa.write_text('123')
        self.visibility.tick()
        self.assertEqual(self.set_scan.call_args.args, ('hci0', 0))
        car.unlink()
        self.visibility.tick()
        self.assertEqual(self.set_scan.call_args.args, ('hci0', DISCOVERABLE_LEASE))
        car.write_text('123')
        self.shared.child.poll.return_value = 1
        self.visibility.tick()
        self.assertTrue(self.adapter['Discoverable'])
        self.visibility.close()
        self.assertFalse(self.adapter['Discoverable'])
        self.assertFalse(self.adapter['Pairable'])

    def test_renews_finite_lease_and_yields_to_pairing_even_on_exit(self):
        with patch('bluez_aa.time.monotonic', return_value=10) as now:
            self.visibility.tick()
            with bluetooth_control(self.path) as pairing:
                self.assertTrue(pairing)
                with bluetooth_control(self.path) as second_pairing:
                    self.assertFalse(second_pairing)
                self.adapter['Pairable'] = True
                self.props.Set.reset_mock()
                self.set_scan.reset_mock()
                now.return_value = 30
                self.visibility.tick()
                self.visibility.close()
                self.props.Set.assert_not_called()
                self.set_scan.assert_not_called()
            self.visibility.tick()
            self.assertTrue(self.adapter['Pairable'])
            self.set_scan.assert_called_once_with('hci0', DISCOVERABLE_LEASE)
            now.return_value = 30 + DISCOVERABLE_LEASE // 2
            self.visibility.tick()
            self.assertEqual(self.set_scan.call_count, 2)

    @patch('bluez_aa.dbus.Interface')
    @patch('bluez_aa.dbus.SystemBus')
    def test_discoverable_uses_bluez_dbus_without_blocking_mgmt(self, bus, interface):
        set_discoverable('hci0', DISCOVERABLE_LEASE)
        interface.return_value.Set.assert_any_call(
            'org.bluez.Adapter1', 'DiscoverableTimeout', dbus.UInt32(DISCOVERABLE_LEASE), timeout=2)
        interface.return_value.Set.assert_any_call(
            'org.bluez.Adapter1', 'Discoverable', dbus.Boolean(True), timeout=2)


class RepairAgentTest(unittest.TestCase):
    def setUp(self):
        self.roles = Roles('controller')
        self.roles.remember(A, PHONE)
        self.roles.remember(B, CAR)
        self.state_dir = Path(self.enterContext(TemporaryDirectory()))
        self.wireless = Mock(bluez=':1.2', roles=self.roles, phones=Phones(ADAPTER, self.roles),
                             cfg=Mock(state_dir=self.state_dir))
        self.wireless.check_sender.side_effect = lambda sender: Wireless.check_sender(self.wireless, sender)
        self.visibility = Mock(**{'online.return_value': False})
        self.props = self.enterContext(patch('bluez_aa.dbus.Interface')).return_value
        self.props.GetAll.return_value = OK
        self.clock = self.enterContext(patch('bluez_aa.time.monotonic', return_value=10))
        with patch('bluez_aa.dbus.service.Object.__init__', return_value=None):
            self.agent = RepairAgent(self.wireless, self.visibility)

    def confirm(self, device, sender=':1.2'):
        return self.agent.RequestConfirmation(device, 123456, sender=sender)

    def test_new_peer_classification_prefers_car_service_then_device_class(self):
        self.assertEqual(new_peer_role(dict(Icon='phone', UUIDs=[CAR_EIR])), CAR)
        self.assertEqual(new_peer_role(dict(Icon='computer')), CAR)
        self.assertEqual(new_peer_role(dict(Icon='phone')), PHONE)
        self.assertIsNone(new_peer_role(dict(Icon='audio-card')))

    def test_unknown_confirmed_phone_is_staged_for_enrolment(self):
        device = A + '_new'
        self.props.GetAll.return_value = dict(OK, Icon='phone')
        self.wireless.roles.role = Mock(return_value=None)
        self.confirm(device)
        self.assertEqual(self.agent.new_device, (device, PHONE))
        self.assertFalse(self.roles.role(device))

    def test_known_phone_or_car_can_repair_without_accepting_an_unrelated_device(self):
        self.confirm(A)
        self.assertTrue(self.agent.busy())
        with self.assertRaises(Rejected):
            self.confirm(B)
        self.agent.link_ready(B)
        self.assertTrue(self.agent.busy())
        self.agent.link_ready(A)
        self.confirm(B)
        self.assertEqual(self.visibility.online.call_args.args, ('car',))
        self.assertTrue(self.agent.busy())
        self.clock.return_value = 10 + PAIRING_WINDOW
        self.assertFalse(self.agent.busy())
        self.confirm(A)
        self.agent.Cancel(sender=':1.2')
        self.assertFalse(self.agent.busy())

    def test_rejects_unknown_blocked_online_and_non_bluez_requests(self):
        with bluetooth_control(self.state_dir):
            with self.assertRaises(Rejected):
                self.confirm(A)
        for path, sender in ((OTHER, ':1.2'), (A, ':1.9')):
            with self.assertRaises(Rejected):
                self.confirm(path, sender)
        self.props.GetAll.return_value = dict(OK, Blocked=True)
        with self.assertRaises(Rejected):
            self.confirm(A)
        self.props.GetAll.return_value = OK
        self.visibility.online.return_value = True
        with self.assertRaises(Rejected):
            self.confirm(A)
        self.assertFalse(self.agent.busy())
        self.props.Set.assert_not_called()
        with self.assertRaises(Rejected):
            self.agent.RequestAuthorization(A, sender=':1.2')

    def test_registered_trusted_peer_service_authorization(self):
        self.props.GetAll.return_value = OK
        self.agent.AuthorizeService(A, 'aa-service', sender=':1.2')
        self.props.GetAll.return_value = dict(OK, Trusted=False)
        with self.assertRaises(Rejected):
            self.agent.AuthorizeService(A, 'aa-service', sender=':1.2')


class PairingWindowTest(unittest.TestCase):
    @patch('pair_phone.set_discoverable')
    @patch('pair_phone.GLib')
    @patch('pair_phone.dbus.Interface')
    @patch('pair_phone.dbus.service.Object.__init__', return_value=None)
    def test_window_opens_when_already_visible_and_closes_default_pairable(self, init, interface, glib, scan):
        bus = Mock(**{'get_name_owner.return_value': ':1.2'})
        props = interface.return_value
        props.GetAll.return_value = dict(Powered=True, Discoverable=True, Pairable=True,
                                         PairableTimeout=0, DiscoverableTimeout=180,
                                         Address='02:00:00:00:00:05', Alias='AACourier')
        args = Mock(adapter='hci0', confirm_on_phone=True, scan_car=False)
        self.assertFalse(run_window(bus, args, ADAPTER))
        self.assertEqual(props.Set.call_args_list, [
            call(ADAPTER_IFACE, 'Pairable', False, timeout=2),
            call(ADAPTER_IFACE, 'PairableTimeout', 120, timeout=2),
            call(ADAPTER_IFACE, 'Pairable', True, timeout=2),
            call(ADAPTER_IFACE, 'Pairable', False, timeout=2),
            call(ADAPTER_IFACE, 'PairableTimeout', 0, timeout=2),
        ])
        props.UnregisterAgent.assert_called_once()
        self.assertEqual(scan.call_args_list, [call('hci0', 120), call('hci0', 0)])
        glib.timeout_add.assert_called_once_with(120_000, glib.MainLoop.return_value.quit)


class PhoneHintTest(unittest.TestCase):
    def setUp(self):
        tmp = self.enterContext(TemporaryDirectory())
        self.path = Path(tmp) / 'phone-hint'
        self.path.write_text('old')
        self.interface = self.enterContext(patch('bluez_aa.dbus.Interface')).return_value
        self.enterContext(patch('bluez_aa.dbus.service.Object.__init__', return_value=None))
        self.clock = self.enterContext(patch('bluez_aa.time.monotonic', return_value=0))
        self.tcp = self.enterContext(patch('bluez_aa.tcp_state', return_value=(True, False)))
        self.popen = self.enterContext(patch('bluez_aa.subprocess.Popen'))
        self.interface.Get.return_value = '02:00:00:00:00:05'
        self.interface.GetAll.return_value = OK
        cfg = Mock(adapter='hci0', runtime_dir=self.path.parent, state_dir=self.path.parent,
                   endpoint='10.0.0.1:5277')
        self.wireless = Wireless(Mock(), cfg, Mock())

    def connect(self, device=A):
        local, remote = socket.socketpair()
        with local, remote:
            self.wireless.NewConnection(device, Mock(**{'take.side_effect': local.detach}), {},
                                        sender=self.wireless.bluez)

    def switch_event(self, event=None, age=0):
        ready = self.path.with_name('aa-ready')
        ready.write_text(f'{self.wireless.cfg.endpoint} first')
        switch = self.path.with_name('aa-switch')
        switch.write_text(ready.read_text() if event is None else event)
        self.enterContext(patch('bluez_aa.time.time', return_value=switch.stat().st_mtime + age))
        return switch

    @patch('bluez_aa.devices', return_value={A: OK})
    def test_auto_pairable_does_not_block_recall_but_explicit_pairing_does(self, devices):
        self.wireless.repair = Mock(**{'busy.return_value': False})
        self.interface.Get.return_value = True  # Pairable remains on while offline.
        self.clock.return_value = 10
        with bluetooth_control(self.path.parent):
            self.wireless.tick()
        devices.assert_not_called()
        self.wireless.repair.busy.return_value = True
        self.wireless.tick()
        devices.assert_not_called()
        self.wireless.repair.busy.return_value = False
        self.wireless.tick()
        self.interface.Connect.assert_called_once()

    @patch('bluez_aa.devices', return_value={A: OK})
    def test_switch_waits_from_goodbye_not_poll_then_restarts_recall(self, devices):
        self.interface.Get.return_value = False  # 不在新配对窗口
        switch = self.switch_event(age=3)
        self.clock.return_value = 103
        self.wireless.tick()
        self.assertFalse(switch.exists())
        self.assertEqual(self.wireless.phones.switch_until, 130)
        self.assertTrue(self.wireless.phones.busy(104, True))  # 旧连接正在收尾
        self.clock.return_value = 129.99
        self.wireless.tick()
        devices.assert_not_called()
        self.clock.return_value = 130
        self.wireless.tick()
        self.interface.Connect.assert_called_once()

    @patch('bluez_aa.devices', return_value={A: OK, B: dict(OK, Connected=True, UUIDs=[HFP_AG])})
    def test_bluetooth_return_targets_the_phone_that_exited_after_grace(self, devices):
        w = self.wireless
        self.interface.Get.return_value = False
        w.roles.remember(B, PHONE)
        w.roles.remember(A, PHONE)  # Ordinary recall would pick A.
        w.bound_phone = ('first', B)
        self.switch_event()
        w.tick()
        self.clock.return_value = 5
        w.bluetooth_changed(DEVICE, {'Connected': True}, [], A)
        self.assertIsNone(w.returned_phone)
        w.bluetooth_changed(DEVICE, {'Connected': True}, [], B)
        self.assertEqual(w.returned_phone[:2], (B, 'first'))
        self.clock.return_value = 29
        w.tick()
        devices.assert_not_called()
        self.clock.return_value = 30
        w.tick()
        self.assertEqual(w.phones.last_tried, B)
        self.assertIsNone(w.returned_phone)
        self.interface.ConnectProfile.assert_called_once()
        self.interface.Connect.assert_not_called()

    @patch('bluez_aa.devices', return_value={A: OK, B: OK})
    def test_incoming_wpp_clears_bluetooth_return_without_recalling_old_phone(self, devices):
        w = self.wireless
        self.interface.Get.return_value = False
        w.bound_phone = ('first', A)
        self.switch_event()
        w.tick()
        w.bluetooth_changed(DEVICE, {'Connected': True}, [], A)
        self.assertIsNotNone(w.returned_phone)
        self.connect(B)
        self.assertIsNone(w.returned_phone)
        self.assertIsNone(w.recent_exit)
        with self.assertRaises(Rejected):
            self.connect(A)
        devices.assert_not_called()

    def test_incoming_wpp_before_tick_can_switch_but_not_preempt(self):
        switch = self.switch_event()
        self.clock.return_value = 100
        self.connect(B)
        self.assertFalse(switch.exists())
        with self.assertRaises(Rejected):
            self.connect(A)
        self.popen.return_value.poll.return_value = 0
        self.popen.return_value.returncode = 0
        self.clock.return_value = 101
        self.wireless.tick()
        self.assertEqual(self.wireless.phones.switch_until, 130)
        self.tcp.return_value = (True, True)
        self.clock.return_value = 102
        self.wireless.tick()
        self.assertEqual(self.wireless.phones.switch_until, 130)  # TCP 不能代替握手
        self.path.with_name('aa-ready').write_text(f'{self.wireless.cfg.endpoint} second')
        self.clock.return_value = 103
        self.wireless.tick()
        self.assertEqual(self.wireless.phones.switch_until, 0)
        self.assertTrue(self.wireless.roles.preferred(B, PHONE))
        with self.assertRaises(Rejected):
            self.connect(A)
        self.assertEqual(self.wireless.phones.candidate({B: OK}, 115, False), B)

    def test_short_session_releases_wpp_wait_and_failed_takeover_keeps_grace(self):
        self.connect(A)
        self.popen.return_value.poll.return_value = 0
        self.popen.return_value.returncode = 0
        self.clock.return_value = 1
        self.wireless.tick()
        self.switch_event()
        self.clock.return_value = 2
        self.connect(B)  # A 在两次 tick 之间已投影又退出
        self.popen.return_value.poll.return_value = 1
        self.popen.return_value.returncode = 1
        self.clock.return_value = 3
        self.wireless.tick()
        self.assertIsNone(self.wireless.phones.candidate({A: OK}, 31, False))
        self.assertEqual(self.wireless.phones.candidate({A: OK}, 32, False), A)

    @patch('bluez_aa.devices', return_value={A: OK, B: dict(OK, UUIDs=[HFP_AG])})
    def test_display_reconfigure_retries_bound_phone_only_after_tcp_closes(self, devices):
        w = self.wireless
        self.interface.Get.return_value = False
        self.connect(B)
        self.popen.return_value.poll.return_value = 0
        self.popen.return_value.returncode = 0
        ready = self.path.with_name('aa-ready')
        ready.write_text(f'{w.cfg.endpoint} session-b')
        self.tcp.return_value = (True, True)
        self.clock.return_value = 1
        w.tick()
        self.assertEqual(w.bound_phone, ('session-b', B))
        w.phones.last_tried = B
        notice = self.path.with_name('aa-reconfigure')
        notice.write_text(ready.read_text())
        self.clock.return_value = 2
        w.tick()
        self.assertTrue(notice.exists())
        self.tcp.return_value = (True, False)
        self.clock.return_value = 3
        w.tick()
        self.assertFalse(notice.exists())
        self.clock.return_value = 4.99
        w.tick()
        devices.assert_not_called()
        self.clock.return_value = 5
        w.tick()
        self.assertEqual(w.phones.last_tried, B)
        self.assertEqual(self.interface.ConnectProfile.call_args.args, (HFP_AG,))
        self.interface.Connect.assert_not_called()
        self.clock.return_value = 20
        error = Mock(**{'get_dbus_name.return_value': 'org.freedesktop.DBus.Error.NoReply'})
        self.interface.ConnectProfile.call_args.kwargs['error_handler'](error)
        self.clock.return_value = 21
        w.tick()
        self.assertEqual(w.phones.last_tried, B)
        self.interface.Connect.assert_called_once()
        self.interface.ConnectProfile.assert_called_once()

    @patch('bluez_aa.devices', return_value={A: OK, B: dict(OK, UUIDs=[HFP_AG])})
    def test_wpp_without_tcp_retries_the_same_phone_once(self, devices):
        w = self.wireless
        self.interface.Get.return_value = False
        w.roles.remember(B, PHONE)
        w.roles.remember(A, PHONE)
        w.phones.last_tried = B
        self.connect(B)
        self.popen.return_value.poll.return_value = 0
        self.popen.return_value.returncode = 0
        self.clock.return_value = 1
        w.tick()
        self.clock.return_value = 21
        w.tick()
        self.assertFalse(self.path.exists())
        self.assertIsNone(w.phones.pending)
        devices.assert_not_called()
        self.clock.return_value = 23
        w.tick()
        self.assertEqual(w.phones.last_tried, B)
        self.interface.ConnectProfile.assert_called_once()
        self.interface.Connect.assert_not_called()
        self.interface.ConnectProfile.call_args.kwargs['reply_handler']()

        self.clock.return_value = 24
        self.connect(B)
        w.tick()
        self.clock.return_value = 44
        w.tick()
        self.assertIsNone(w.recall_once)
        self.assertEqual(w.phones.last_tried, A)
        self.interface.ConnectProfile.assert_called_once()
        self.interface.Connect.assert_called_once()

    @patch('bluez_aa.devices', return_value={A: OK, B: dict(OK, Trusted=False)})
    def test_fast_recall_does_not_wake_another_phone_if_original_loses_trust(self, devices):
        self.interface.Get.return_value = False
        w = self.wireless
        w.roles.remember(B, PHONE)
        w.bound_phone = ('first', B)
        for name in ('aa-ready', 'aa-reconfigure'):
            self.path.with_name(name).write_text(f'{w.cfg.endpoint} first')
        w.tick()
        self.clock.return_value = 2
        w.tick()
        self.interface.Connect.assert_not_called()
        self.interface.ConnectProfile.assert_not_called()
        self.clock.return_value = 7
        w.tick()
        self.interface.Connect.assert_called_once()

    def test_reconfigure_never_shortens_switch_or_replays_stale_token(self):
        w = self.wireless
        w.roles.remember(A, PHONE)
        w.bound_phone = ('first', A)
        w.phones.next_try = 12
        self.switch_event()
        notice = self.path.with_name('aa-reconfigure')
        notice.write_text(f'{w.cfg.endpoint} first')
        w.tick()
        self.assertEqual(w.phones.switch_until, 30)
        self.assertEqual(w.phones.next_try, 12)
        self.path.with_name('aa-ready').write_text(f'{w.cfg.endpoint} second')
        notice.write_text(f'{w.cfg.endpoint} first')
        w.tick()
        self.assertEqual(w.phones.next_try, 12)

    @patch('bluez_aa.devices', return_value={A: OK, B: dict(OK, Connected=True, UUIDs=[HFP_AG])})
    def test_reconfigure_reset_is_targeted_once_and_reconnects_after_disconnect(self, devices):
        w = self.wireless
        self.interface.Get.return_value = False
        w.roles.remember(B, PHONE)
        w.bound_phone = ('first', B)
        for name in ('aa-ready', 'aa-reconfigure'):
            self.path.with_name(name).write_text(f'{w.cfg.endpoint} first')
        w.tick()
        self.clock.return_value = 2
        w.tick()
        self.interface.ConnectProfile.call_args.kwargs['reply_handler']()
        self.clock.return_value = 22
        w.tick()
        self.interface.Disconnect.assert_called_once()
        self.assertEqual(w.bus.get_object.call_args.args[1], B)
        self.interface.Disconnect.call_args.kwargs['reply_handler']()
        self.clock.return_value = 23
        w.tick()
        self.interface.Connect.assert_called_once()
        self.interface.Connect.call_args.kwargs['reply_handler']()
        self.clock.return_value = 45
        w.tick()
        self.interface.Disconnect.assert_called_once()

    def test_reconfigure_reset_cancels_for_new_session_or_expiry(self):
        w = self.wireless
        w.roles.remember(A, PHONE)
        w.bound_phone = ('first', A)
        self.path.with_name('aa-ready').write_text(f'{w.cfg.endpoint} second')
        for now, token, expires in [(20, 'first', 60), (60, 'second', 60)]:
            w.reconfigure_reset = (A, token, 18, expires)
            self.assertFalse(w.reset_reconfigured_phone({A: dict(OK, Connected=True)}, now))
            self.assertIsNone(w.reconfigure_reset)
        self.interface.Disconnect.assert_not_called()

    def test_reconfigure_reset_does_not_disconnect_untrusted_or_other_phone(self):
        w = self.wireless
        w.roles.remember(A, PHONE)
        w.bound_phone = ('first', A)
        self.path.with_name('aa-ready').write_text(f'{w.cfg.endpoint} first')
        for known in ({A: dict(OK, Connected=True, Trusted=False)},
                      {B: dict(OK, Connected=True)}, {A: dict(OK, Connected=False)}):
            w.reconfigure_reset = (A, 'first', 18, 60)
            self.assertFalse(w.reset_reconfigured_phone(known, 20))
        self.interface.Disconnect.assert_not_called()

    @patch('bluez_aa.devices', return_value={A: dict(OK, Connected=True)})
    def test_active_aa_cancels_pending_reconfigure_reset(self, devices):
        w = self.wireless
        w.reconfigure_reset = (A, 'first', 18, 60)
        self.tcp.return_value = (True, True)
        self.clock.return_value = 20
        w.tick()
        self.assertIsNone(w.reconfigure_reset)
        self.interface.Disconnect.assert_not_called()

    @patch('bluez_aa.devices', return_value={A: dict(OK, Connected=True)})
    def test_reset_callback_does_not_recall_after_user_exit(self, devices):
        w = self.wireless
        self.interface.Get.return_value = False
        w.roles.remember(A, PHONE)
        w.bound_phone = ('first', A)
        self.path.with_name('aa-ready').write_text(f'{w.cfg.endpoint} first')
        w.reconfigure_reset = (A, 'first', 18, 60)
        self.clock.return_value = 20
        w.tick()
        self.interface.Disconnect.assert_called_once()
        self.switch_event()
        self.interface.Disconnect.call_args.kwargs['reply_handler']()
        self.assertIsNone(w.recall_once)
        self.assertEqual(w.phones.switch_until, 50)
        self.interface.Connect.assert_not_called()

    def test_stale_switch_never_delays_ordinary_reconnect(self):
        for event, age in [('10.0.0.2:5277 first', 0), ('10.0.0.1:5277 old', 0),
                           ('malformed', 0), (None, 30), (None, -1)]:
            with self.subTest(event=event, age=age):
                switch = self.switch_event(event, age)
                self.wireless.tick()
                self.assertFalse(switch.exists())
                self.assertEqual(self.wireless.phones.switch_until, 0)
        self.wireless.phones.busy(20, True)
        self.assertIsNone(self.wireless.phones.candidate({A: OK}, 31, False))
        self.assertEqual(self.wireless.phones.candidate({A: OK}, 32, False), A)

    def test_hint_is_private_atomic_uuid_before_wpp_and_survives_success_window(self):
        hint = str(uuid.uuid5(uuid.NAMESPACE_URL, 'aacourier:02:00:00:00:00:05dev_01_02_03_04_05_06'))
        old_inode = self.path.stat().st_ino
        with self.path.open():  # 保留旧文件 inode，允许核验没有原地覆盖，也未被分配器重用。
            def start_child(*args, **kwargs):
                self.assertEqual(self.path.read_bytes(), hint.encode('ascii'))
                self.assertNotEqual(self.path.stat().st_ino, old_inode)
                self.assertEqual(self.path.stat().st_mode & 0o777, 0o600)
                self.assertEqual(list(self.path.parent.iterdir()), [self.path])
                return self.popen.return_value

            self.popen.side_effect = start_child
            self.connect()
        self.popen.return_value.poll.return_value = 0
        self.popen.return_value.returncode = 0
        self.wireless.cfg.endpoint = None
        self.clock.return_value = 29
        self.wireless.tick()
        self.clock.return_value = 48
        self.wireless.tick()
        self.assertTrue(self.path.exists())
        self.path.unlink()  # Rust 可先消费；超时清理保持幂等。
        self.clock.return_value = 49
        self.wireless.tick()
        self.assertIsNone(self.wireless.phone_hint_until)

    def test_hint_removed_on_wpp_failure_or_expiry(self):
        self.popen.side_effect = OSError('wpp unavailable')
        with self.assertRaises(Rejected):
            self.connect()
        self.assertFalse(self.path.exists())
        self.popen.side_effect = None
        self.connect()
        self.popen.return_value.poll.return_value = 1
        self.popen.return_value.returncode = 1
        self.wireless.tick()
        self.assertFalse(self.path.exists())
        self.connect(B)
        self.popen.return_value.poll.return_value = None
        self.clock.return_value = 30
        self.wireless.tick()
        self.assertFalse(self.path.exists())
        self.popen.return_value.kill.assert_called_once()

    def test_rejected_device_does_not_change_hint(self):
        self.interface.GetAll.return_value = dict(OK, Trusted=False)
        with self.assertRaises(Rejected):
            self.connect()
        self.popen.assert_not_called()
        self.assertEqual(self.path.read_text(), 'old')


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

    @patch('bluez_car.dbus.Interface')
    @patch('bluez_car.devices')
    def test_registered_car_without_advertised_uuid_is_still_recalled(self, devices, interface):
        from bluez_car import Accessory
        roles = Roles('controller')
        roles.remember(A, CAR)
        wireless = Mock(roles=roles, phones=Phones(ADAPTER, roles), cfg=Mock(car_iface='wlan0'))
        manager = Mock()
        with patch.object(dbus.service.Object, '__init__', return_value=None), \
             patch.object(dbus.service.Object, 'add_to_connection'):
            accessory = Accessory(wireless, manager, shared=Mock())
        accessory.next_try = 0
        devices.return_value = {A: dict(OK, Icon='computer', UUIDs=[])}
        interface.return_value.Get.return_value = '/'
        accessory.step(10)
        self.assertEqual(accessory.owner, A)
        interface.return_value.ConnectProfile.assert_called_once()
        self.assertEqual(interface.return_value.ConnectProfile.call_args.args[0], IAP_SERVER)

    @patch('shared_wifi.subprocess.Popen')
    def test_shared_waits_for_runtime_endpoint_and_uses_dhcp_address(self, popen):
        from shared_wifi import SharedWifi
        from bluez_car import NM
        cfg = Mock(iface='testwifi', courier='/test/aacourier', aa_port=5277)
        shared = object.__new__(SharedWifi)
        shared.dmc = Mock()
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

    def test_repeated_car_credentials_preserve_pending_and_active_projection(self):
        from shared_wifi import SharedWifi
        shared = object.__new__(SharedWifi)
        shared.skip_pin_once = False
        shared.cached_ap = Mock(return_value=None)
        shared.dmc = Mock()
        shared.cfg = Mock(iface='wlan0', runtime_dir=self.enterContext(TemporaryDirectory()))
        shared.nic, shared.active = '/nic', None
        shared.nm = Mock()
        shared.nm.AddAndActivateConnection2.return_value = ('/profile', '/active', {})
        shared.props = Mock()
        shared.props.return_value.Get.return_value = '/'
        raw = bytes([2, 3, 8]) + b'car12345678'
        self.assertTrue(shared.join('profile', raw, True))
        shared.set_endpoint(bytes([192, 0, 2, 42, 0x1b, 0x58]))
        previous = (shared.key, shared.hint, shared.hint_deadline, shared.join_deadline)
        self.assertFalse(shared.join('profile', raw))
        shared.props.return_value.Get.return_value = '/active'
        shared.network_pending = False
        self.assertFalse(shared.join('profile', raw))
        for profile, credentials in [('other', raw), ('profile', raw[:-1] + b'9')]:
            with self.assertRaises(ValueError):
                shared.join(profile, credentials)
        self.assertEqual(previous, (shared.key, shared.hint, shared.hint_deadline, shared.join_deadline))
        shared.nm.AddAndActivateConnection2.assert_called_once()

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
