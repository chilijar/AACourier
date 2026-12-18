#!/usr/bin/python3
"""BlueZ AA Wireless 服务。信任和配对由 BlueZ 保存，手机地址不写进配置。"""
import argparse
import ipaddress
import os
from pathlib import Path
import re
import signal
import subprocess
import time

import dbus
import dbus.service
from dbus.mainloop.glib import DBusGMainLoop
from gi.repository import GLib

from roles import PHONE, Roles
from bluez_car import Accessory, devices
from shared_wifi import SharedWifi

AA = '4de17a00-52cb-11e6-bdf4-0800200c9a66'
HFP_AG = '0000111f-0000-1000-8000-00805f9b34fb'
BLUEZ = 'org.bluez'
DEVICE = 'org.bluez.Device1'
ADAPTER = 'org.bluez.Adapter1'
PROFILE = 'org.bluez.Profile1'
PROPS = 'org.freedesktop.DBus.Properties'
PATH = '/org/aacourier/wireless'


class Rejected(dbus.DBusException):
    _dbus_error_name = 'org.bluez.Error.Rejected'


def tcp_state(endpoint):
    # 不用探测连接（会占用一次 AA 握手）。匹配指定监听口和已接入的手机。
    host, port = endpoint.split(':')
    local = f'{ipaddress.IPv4Address(host).packed[::-1].hex().upper()}:{int(port):04X}'
    states = {row[3] for line in Path('/proc/net/tcp').read_text().splitlines()[1:]
              if (row := line.split())[1] == local}
    return '0A' in states, '01' in states


class Phones:
    """一条引导占用到 WPP 结束，成功后另留 TCP 接入时间。"""
    def __init__(self, adapter, roles):
        self.adapter = adapter
        self.roles = roles
        self.pending = None
        self.owner = None
        self.until = 0
        # TCP 已接入只释放引导等待期；身份仍等本次 AA 握手通过。
        self.handshake_until = 0
        self.next_try = 0
        self.last_tried = None

    def local(self, path):
        parent, _, name = str(path).rpartition('/')
        return parent == self.adapter and name.startswith('dev_')

    def busy(self, now, tcp):
        if tcp:
            self.until = 0
            self.next_try = now + 12
        return tcp or self.owner is not None or now < self.until

    def begin(self, path, props, now, tcp):
        if not self.local(path) or not self.roles.eligible(path, props, PHONE) or self.busy(now, tcp):
            raise Rejected('AA unavailable or device not authorized')
        self.owner = path
        self.pending = None

    def finish(self, now, success):
        self.pending = self.owner if success else None
        self.owner = None
        self.until = now + 20 if success else 0
        self.handshake_until = self.until
        self.next_try = now + 20

    def handshake(self, now, fresh):
        # WPP 和 TCP 的先后次序在真机上都出现过，只在同一引导窗口内合并。
        if self.pending is None or now >= self.handshake_until:
            self.pending = None
            return
        if fresh:
            self.roles.remember(self.pending, PHONE)
            self.pending = None
            self.last_tried = None

    def candidate(self, devices, now, tcp):
        if self.busy(now, tcp) or now < self.next_try:
            return None
        phones = sorted((path for path, props in devices.items()
                         if self.local(path) and self.roles.eligible(path, props, PHONE)),
                        key=lambda p: (not self.roles.preferred(p, PHONE), p))
        if not phones:
            return None
        if self.last_tried in phones:
            i = phones.index(self.last_tried) + 1
            phones = phones[i:] + phones[:i]
        self.last_tried = phones[0]
        self.next_try = now + 20
        return self.last_tried


class Wireless(dbus.service.Object):
    def __init__(self, bus, cfg, loop):
        super().__init__(bus, PATH)
        self.bus = bus
        self.cfg = cfg
        self.loop = loop
        self.bluez = bus.get_name_owner(BLUEZ)
        adapter = '/org/bluez/' + cfg.adapter
        address = dbus.Interface(bus.get_object(BLUEZ, adapter), PROPS).Get(ADAPTER, 'Address')
        self.roles = Roles(address, cfg.state_dir / 'devices.json')
        self.phones = Phones(adapter, self.roles)
        self.car = None
        self.before = None
        self.child = None
        self.connecting = False
        self.try_generic = set()
        self.phones.next_try = time.monotonic() + 4

    def session_event(self):
        try:
            endpoint, token = (self.cfg.runtime_dir / 'aa-ready').read_text().split()
            return token if endpoint == self.cfg.endpoint else None
        except (OSError, ValueError):
            return None

    def check_sender(self, sender):
        if sender != self.bluez:
            raise Rejected('BlueZ only')

    @dbus.service.method(PROFILE, in_signature='oha{sv}', sender_keyword='sender')
    def NewConnection(self, device, received_fd, properties, sender=None):
        self.check_sender(sender)
        if not self.cfg.endpoint:
            raise Rejected('AA network not ready')
        ready, tcp = tcp_state(self.cfg.endpoint)
        if not ready:
            raise Rejected('AA listener not ready')
        props = dbus.Interface(self.bus.get_object(BLUEZ, device), PROPS).GetAll(DEVICE)
        if self.car is not None and self.car.child is not None and self.car.owner == str(device):
            raise Rejected('Device is establishing CarPlay')
        self.phones.begin(str(device), props, time.monotonic(), tcp)
        self.before = self.session_event()
        fd = received_fd.take()
        try:
            os.set_blocking(fd, True)
            bssid = self.cfg.bssid or Path('/sys/class/net', self.cfg.iface, 'address').read_text().strip()
            self.child = subprocess.Popen([self.cfg.wpp, self.cfg.endpoint, self.cfg.ssid,
                                           bssid, self.cfg.key_file], stdin=fd, stdout=fd)
            self.deadline = time.monotonic() + 30
            print('AA RFCOMM 已接入，正在引导 Wi-Fi')
        except OSError as exc:
            self.phones.finish(time.monotonic(), False)
            raise Rejected('WPP startup failed') from exc
        finally:
            os.close(fd)

    @dbus.service.method(PROFILE, in_signature='o', sender_keyword='sender')
    def RequestDisconnection(self, device, sender=None):
        self.check_sender(sender)
        if device == self.phones.owner and self.child is not None:
            self.child.terminate()

    @dbus.service.method(PROFILE, sender_keyword='sender')
    def Release(self, sender=None):
        self.check_sender(sender)
        self.loop.quit()

    def connected(self, error=None):
        self.connecting = False
        if error:
            print('蓝牙重连未成：', error.get_dbus_name())

    def reconnect(self, device, props):
        # Connected 也可能只是 LE。已投影过的手机优先唤醒经典蓝牙；不拆现有 ACL。
        peer = dbus.Interface(self.bus.get_object(BLUEZ, device), DEVICE)
        known = self.roles.role(device) == PHONE
        hfp = known and HFP_AG in props.get('UUIDs', ())
        if hfp and device not in self.try_generic:
            def failed(error):
                # 本机可能没有 HFP 服务，下一轮允许退回普通 Connect。
                if error.get_dbus_name() not in ('org.bluez.Error.AlreadyConnected', 'org.bluez.Error.InProgress'):
                    self.try_generic.add(device)
                self.connected(error)

            self.connecting = True
            print('尝试通过免提服务唤醒已知手机')
            peer.ConnectProfile(HFP_AG, reply_handler=self.connected, error_handler=failed, timeout=15)
        else:
            self.try_generic.discard(device)
            if known or not props.get('Connected'):
                self.connecting = True
                peer.Connect(reply_handler=self.connected, error_handler=self.connected, timeout=15)

    def tick(self):
        now = time.monotonic()
        if self.child is not None:
            if self.child.poll() is None:
                if now >= self.deadline:
                    self.child.kill()
                return True
            self.phones.finish(now, self.child.returncode == 0)
            self.child = None
        if not self.cfg.endpoint:
            return True
        ready, active = tcp_state(self.cfg.endpoint)
        if self.phones.pending is not None:
            event = self.session_event()
            try:
                self.phones.handshake(now, active and event is not None and event != self.before)
            except OSError as exc:
                print('手机角色记录失败：', exc)
                self.phones.pending = None
        if not ready or self.phones.busy(now, active) or self.connecting or now < self.phones.next_try:
            return True
        try:
            # 新手机配对期间不主动召回旧手机。已建立的投影不会被抢走。
            adapter = dbus.Interface(self.bus.get_object(BLUEZ, self.phones.adapter), PROPS)
            if adapter.Get(ADAPTER, 'Pairable'):
                return True
            known = devices(self.bus)
            device = self.phones.candidate(known, now, active)
            if device is None:
                self.phones.next_try = now + 5
            else:
                self.reconnect(device, known[device])
        except dbus.DBusException as exc:
            self.connected(exc)
            self.phones.next_try = now + 10
        return True


def wait_for_adapter(bus, adapter):
    """控制器挂接后，BlueZ 的服务名和 Adapter1 可能尚未发布。"""
    props = dbus.Interface(bus.get_object(BLUEZ, '/org/bluez/' + adapter, introspect=False,
                                         follow_name_owner_changes=True), PROPS)
    for attempt in range(9):
        try:
            props.Get(ADAPTER, 'Address', timeout=1)
            return
        except dbus.DBusException as exc:
            if attempt == 8 or exc.get_dbus_name() not in (
                'org.freedesktop.DBus.Error.NameHasNoOwner',
                'org.freedesktop.DBus.Error.ServiceUnknown',
                'org.freedesktop.DBus.Error.UnknownObject',
                'org.freedesktop.DBus.Error.UnknownMethod',
                'org.freedesktop.DBus.Error.NoReply',
            ):
                raise
            time.sleep(1)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--state-dir', type=Path, default=Path('/var/lib/aacourier'))
    parser.add_argument('--runtime-dir', type=Path, default=Path('/run/aacourier'))
    parser.add_argument('--adapter', default='hci0')
    parser.add_argument('--car-iface', default='')
    parser.add_argument('--shared', action='store_true', help='车机交付网络后，共用该 Wi-Fi 承载 AA 和 CarPlay')
    parser.add_argument('--aa-port', type=int, default=5277)
    parser.add_argument('--courier', default='/usr/local/bin/aacourier')
    parser.add_argument('--iap2', default='/usr/local/bin/aac-iap2')
    parser.add_argument('--iface', required=True)
    parser.add_argument('--ssid', default='')
    parser.add_argument('--key-file', default='')
    parser.add_argument('--link', default='')
    parser.add_argument('--wpp', default='/usr/local/bin/aac-wpp')
    cfg = parser.parse_args()
    if not re.fullmatch(r'hci[0-9]+', cfg.adapter) or not re.fullmatch(r'[\w.-]+', cfg.iface):
        parser.error('控制器或 Wi-Fi 接口名无效')
    cfg.bssid = None
    if cfg.shared:
        if cfg.car_iface or cfg.link or not 0 < cfg.aa_port <= 65535:
            parser.error('共享模式只配置 --iface 和可选 --aa-port')
        cfg.car_iface = cfg.iface
        cfg.endpoint = None
    else:
        if cfg.car_iface and (cfg.car_iface == cfg.iface or not re.fullmatch(r'[\w.-]+', cfg.car_iface)):
            parser.error('双网卡模式需要独立车侧接口')
        cfg.endpoint = cfg.link.removeprefix('listen/')
        try:
            ip, port = cfg.endpoint.split(':')
            if (not cfg.link.startswith('listen/') or ipaddress.IPv4Address(ip).is_unspecified
                    or not 0 < int(port) <= 65535 or not cfg.ssid or not cfg.key_file):
                raise ValueError
        except ValueError:
            parser.error('热点模式需要明确的监听地址、SSID 和口令文件')
    DBusGMainLoop(set_as_default=True)
    bus = dbus.SystemBus()
    wait_for_adapter(bus, cfg.adapter)
    loop = GLib.MainLoop()
    profile = Wireless(bus, cfg, loop)
    manager = dbus.Interface(bus.get_object(BLUEZ, '/org/bluez'), 'org.bluez.ProfileManager1')
    manager.RegisterProfile(PATH, AA, {'Name': 'AA Wireless', 'Role': 'server',
                                     'Channel': dbus.UInt16(0), 'RequireAuthentication': True,
                                     'RequireAuthorization': True})
    shared = SharedWifi(profile) if cfg.shared else None
    car = Accessory(profile, manager, shared) if cfg.car_iface else None
    profile.car = car
    if car:
        GLib.timeout_add_seconds(1, car.tick)
    bus.watch_name_owner(BLUEZ, lambda owner: None if owner == profile.bluez else loop.quit())
    GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signal.SIGTERM, loop.quit)
    GLib.timeout_add_seconds(1, profile.tick)
    if shared:
        GLib.timeout_add_seconds(1, shared.tick)
    print('AA Wireless 已注册')
    try:
        loop.run()
    finally:
        if shared:
            shared.close()
        for service in (profile, car):
            if service is not None and service.child is not None:
                service.child.terminate()
                service.child.wait()


if __name__ == '__main__':
    main()
