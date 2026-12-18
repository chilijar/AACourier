#!/usr/bin/python3
"""在本地终端开一次 120 秒配对窗口，或主动寻找车机。只信任完成数字确认的设备。"""
import argparse
import signal
import sys
import time

import dbus
import dbus.service
from dbus.mainloop.glib import DBusGMainLoop
from gi.repository import GLib

from bluez_aa import ADAPTER, BLUEZ, DEVICE, PROPS, Rejected
from bluez_car import devices
from roles import has_car_service

AGENT = 'org.bluez.Agent1'
AGENT_PATH = '/org/aacourier/pair'


class Pairing(dbus.service.Object):
    def __init__(self, bus, adapter, loop, confirm_on_phone=False):
        super().__init__(bus, AGENT_PATH)
        self.bus = bus
        self.bluez = bus.get_name_owner(BLUEZ)
        self.adapter = adapter
        self.owner = None
        self.scanning = False
        self.target = None
        self.loop = loop
        self.confirm_on_phone = confirm_on_phone
        self.deadline = time.monotonic() + 120
        self.pending = None
        self.confirmed = False
        self.complete = False

    def find_car(self):
        if time.monotonic() >= self.deadline:
            return False
        candidates = [path for path, props in devices(self.bus).items()
                      if path.startswith(self.adapter + '/dev_') and has_car_service(props)
                      and not props.get('Paired') and not props.get('Blocked') and 'RSSI' in props]
        if len(candidates) > 1:
            print('发现多台待配对车机，请只保留目标车机处于配对模式', flush=True)
            self.loop.quit()
            return False
        if not candidates:
            return True
        self.target = candidates[0]
        peer = dbus.Interface(self.bus.get_object(BLUEZ, self.target), DEVICE)
        peer.Pair(reply_handler=lambda: None, error_handler=lambda e: self.loop.quit(), timeout=110)
        return False

    def check(self, sender):
        if self.bluez != sender or time.monotonic() >= self.deadline:
            raise Rejected('Pairing window closed')

    @dbus.service.method(AGENT, in_signature='ou', async_callbacks=('accept', 'reject'),
                         sender_keyword='sender')
    def RequestConfirmation(self, device, passkey, accept, reject, sender=None):
        self.check(sender)
        if self.scanning and device != self.target:
            raise Rejected('Not the selected accessory')
        if self.owner or not str(device).startswith(self.adapter + '/dev_'):
            raise Rejected('Another pairing is in progress')
        self.owner = str(device)
        if self.confirm_on_phone:
            self.confirmed = True
            print('请在手机上确认配对请求：', flush=True)
            accept()
            return
        self.pending = (f'{passkey:06d}', accept, reject)
        print('请在此终端输入对端显示的六位配对数字并回车：', flush=True)

    def answer(self, source, condition):
        line = source.readline()
        if not line:
            self.loop.quit()
            return False
        if self.pending:
            code, accept, reject = self.pending
            self.pending = None
            if time.monotonic() < self.deadline and line.strip() == code:
                self.confirmed = True
                accept()
            else:
                reject(Rejected('Confirmation failed'))
                self.loop.quit()
        return True

    def verified(self, device):
        return self.confirmed and self.owner == device

    @dbus.service.method(AGENT, in_signature='os', sender_keyword='sender')
    def AuthorizeService(self, device, uuid, sender=None):
        self.check(sender)
        if not self.verified(device):
            raise Rejected('Device not confirmed')

    @dbus.service.method(AGENT, sender_keyword='sender')
    def Cancel(self, sender=None):
        self.check(sender)
        self.confirmed = False
        self.pending = None
        self.loop.quit()

    @dbus.service.method(AGENT, sender_keyword='sender')
    def Release(self, sender=None):
        self.check(sender)
        self.loop.quit()

    def paired(self, iface, changed, invalidated, path=None):
        if iface != DEVICE or not changed.get('Paired') or not self.verified(path):
            return
        if time.monotonic() >= self.deadline:
            return
        props = dbus.Interface(self.bus.get_object(BLUEZ, path), PROPS)
        props.Set(DEVICE, 'Trusted', dbus.Boolean(True))
        self.complete = True
        self.loop.quit()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--adapter', default='hci0')
    parser.add_argument('--scan-car', action='store_true', help='主动搜索声明无线 CarPlay 服务的车机')
    parser.add_argument('--confirm-on-phone', action='store_true',
                        help='模拟配对按钮：板端接受窗口内第一个数字比较请求，由手机确认')
    args = parser.parse_args()
    if args.scan_car and args.confirm_on_phone:
        parser.error('--confirm-on-phone 仅用于手机配对窗口')
    adapter = '/org/bluez/' + args.adapter
    DBusGMainLoop(set_as_default=True)
    bus = dbus.SystemBus()
    loop = GLib.MainLoop()
    agent = Pairing(bus, adapter, loop, confirm_on_phone=args.confirm_on_phone)
    props = dbus.Interface(bus.get_object(BLUEZ, adapter), PROPS)
    old = props.GetAll(ADAPTER)
    if not old['Powered'] or old['Discoverable']:
        sys.exit('请先开启蓝牙并关闭其他配对窗口')
    manager = dbus.Interface(bus.get_object(BLUEZ, '/org/bluez'), 'org.bluez.AgentManager1')
    manager.RegisterAgent(AGENT_PATH, 'DisplayYesNo')
    manager.RequestDefaultAgent(AGENT_PATH)
    bus.add_signal_receiver(agent.paired, signal_name='PropertiesChanged', dbus_interface=PROPS,
                            bus_name=BLUEZ, path_keyword='path')
    if not args.confirm_on_phone:
        GLib.io_add_watch(sys.stdin, GLib.IO_IN | GLib.IO_HUP, agent.answer)
    GLib.timeout_add_seconds(120, loop.quit)
    for sig in (signal.SIGINT, signal.SIGTERM):
        GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, sig, loop.quit)
    discovery = dbus.Interface(bus.get_object(BLUEZ, adapter), ADAPTER)
    try:
        for key in ('PairableTimeout', 'DiscoverableTimeout'):
            props.Set(ADAPTER, key, dbus.UInt32(120))
        for key in ('Pairable', 'Discoverable'):
            props.Set(ADAPTER, key, dbus.Boolean(True))
        if args.scan_car:
            discovery.SetDiscoveryFilter(dbus.Dictionary({'Transport': 'bredr'}, signature='sv'))
            discovery.StartDiscovery()
            agent.scanning = True
            GLib.timeout_add_seconds(3, agent.find_car)
            print('请在车机上开启无线 CarPlay 配对（120 秒内）', flush=True)
        else:
            print(f"在手机上选择蓝牙设备：{old['Alias']}（120 秒内）", flush=True)
        loop.run()
    finally:
        if agent.scanning:
            try:
                discovery.StopDiscovery()
            except dbus.DBusException:
                pass
        for key in ('Discoverable', 'Pairable', 'DiscoverableTimeout', 'PairableTimeout'):
            props.Set(ADAPTER, key, old[key])
    if not agent.complete:
        sys.exit('未完成新设备配对')
    print('新设备已配对并信任，配对窗口已关闭。')


if __name__ == '__main__':
    main()
