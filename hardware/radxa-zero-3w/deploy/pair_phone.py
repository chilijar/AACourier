#!/usr/bin/python3
"""在本地终端开一次 120 秒配对窗口，或主动寻找车机。只信任完成数字确认的设备。"""
import argparse
from pathlib import Path
import re
import signal
import subprocess
import sys
import time

import dbus
import dbus.service
from dbus.mainloop.glib import DBusGMainLoop
from gi.repository import GLib

from bluez_aa import (ADAPTER, AGENT, BLUEZ, DEVICE, PAIRING_WINDOW, PROPS, STATE_DIR, Rejected, bluetooth_control,
                      discoverable_name, finite_discoverable_timeout, set_discoverable)
from bluez_car import devices
from roles import has_car_service

AGENT_PATH = '/org/aacourier/pair'
WINDOW = PAIRING_WINDOW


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
        self.deadline = time.monotonic() + WINDOW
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
        peer = dbus.Interface(self.bus.get_object(self.bluez, self.target), DEVICE)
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
        if (self.complete or iface != DEVICE or not self.verified(path)
                or time.monotonic() >= self.deadline):
            return
        # Re-pairing can retain Paired=true while BlueZ publishes a fresh Bonded event.
        if not (changed.get('Paired') or changed.get('Bonded')):
            return
        props = dbus.Interface(self.bus.get_object(self.bluez, path), PROPS)
        if not changed.get('Paired') and not props.Get(DEVICE, 'Paired', timeout=2):
            return
        props.Set(DEVICE, 'Trusted', dbus.Boolean(True), timeout=2)
        self.complete = True
        # BlueZ 可能在 Paired 信号之后才投递已经排队的 HFP 服务授权。
        # 立即关闭新配对，短暂保留 Agent，只答复刚才确认的同一台设备。
        GLib.timeout_add(2000, self.loop.quit)
        adapter = dbus.Interface(self.bus.get_object(self.bluez, self.adapter), PROPS)
        adapter.Set(ADAPTER, 'Pairable', dbus.Boolean(False), timeout=2)


def run_window(bus, args, adapter):
    loop = GLib.MainLoop()
    agent = Pairing(bus, adapter, loop, confirm_on_phone=args.confirm_on_phone)
    obj = bus.get_object(agent.bluez, adapter)
    props = dbus.Interface(obj, PROPS)
    old = props.GetAll(ADAPTER, timeout=2)
    if not old['Powered']:
        sys.exit('请先开启蓝牙')
    manager = dbus.Interface(bus.get_object(agent.bluez, '/org/bluez'),
                             'org.bluez.AgentManager1')
    discovery = dbus.Interface(obj, ADAPTER)
    bus.add_signal_receiver(agent.paired, signal_name='PropertiesChanged', dbus_interface=PROPS,
                            bus_name=agent.bluez, path_keyword='path')
    bus.watch_name_owner(BLUEZ, lambda owner: None if owner == agent.bluez else loop.quit())
    if not args.confirm_on_phone:
        GLib.io_add_watch(sys.stdin, GLib.IO_IN | GLib.IO_HUP, agent.answer)
    stopped = False

    def stop():
        nonlocal stopped
        stopped = True
        loop.quit()

    for sig in (signal.SIGINT, signal.SIGTERM):
        GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, sig, stop)

    registered = visible = False
    try:
        # 先关闭可能默认开启的 Pairable，并设置有限超时。蓝牙控制器已确认
        # Pairable 后再设默认 Agent，避免 BlueZ 自动开启 Pairable 与显式设置冲突。
        props.Set(ADAPTER, 'Pairable', dbus.Boolean(False), timeout=2)
        props.Set(ADAPTER, 'PairableTimeout', dbus.UInt32(WINDOW), timeout=2)
        finite_discoverable_timeout(props, old)
        alias = discoverable_name(props, old)
        visible = True
        set_discoverable(args.adapter, WINDOW)
        agent.deadline = time.monotonic() + WINDOW
        GLib.timeout_add(WINDOW * 1000, loop.quit)
        manager.RegisterAgent(AGENT_PATH, 'DisplayYesNo', timeout=2)
        registered = True
        props.Set(ADAPTER, 'Pairable', dbus.Boolean(True), timeout=2)
        manager.RequestDefaultAgent(AGENT_PATH, timeout=2)
        if args.scan_car:
            discovery.SetDiscoveryFilter(dbus.Dictionary({'Transport': 'bredr'}, signature='sv'), timeout=2)
            discovery.StartDiscovery(timeout=2)
            agent.scanning = True
            GLib.timeout_add_seconds(3, agent.find_car)
            print('请在车机上开启无线 CarPlay 配对（120 秒内）', flush=True)
        else:
            print(f'在手机上选择蓝牙设备：{alias}（120 秒内）', flush=True)
        loop.run()
    finally:
        # 每项都尝试清理；绝不恢复快照中可能默认开启的 Pairable。
        def cleanup(action, *args, **kwargs):
            try:
                action(*args, **kwargs)
                return True
            except (dbus.DBusException, OSError, subprocess.SubprocessError) as exc:
                print('配对窗口清理失败：', exc, file=sys.stderr)
                return False

        closed = cleanup(props.Set, ADAPTER, 'Pairable', dbus.Boolean(False), timeout=2)
        if agent.scanning:
            cleanup(discovery.StopDiscovery, timeout=2)
        if registered:
            cleanup(manager.UnregisterAgent, AGENT_PATH, timeout=2)
        if closed:
            cleanup(props.Set, ADAPTER, 'PairableTimeout', old['PairableTimeout'], timeout=2)
        if visible and bus.name_has_owner(agent.bluez):
            hidden = cleanup(set_discoverable, args.adapter, 0)
            if hidden and not old['DiscoverableTimeout']:
                cleanup(props.Set, ADAPTER, 'DiscoverableTimeout', old['DiscoverableTimeout'], timeout=2)
    return None if stopped and not agent.complete else agent.complete


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--adapter', default='hci0')
    parser.add_argument('--state-dir', type=Path, default=STATE_DIR)
    parser.add_argument('--scan-car', action='store_true', help='主动搜索声明无线 CarPlay 服务的车机')
    parser.add_argument('--confirm-on-phone', action='store_true',
                        help='模拟配对按钮：板端接受窗口内第一个数字比较请求，由手机确认')
    args = parser.parse_args()
    if args.scan_car and args.confirm_on_phone:
        parser.error('--confirm-on-phone 仅用于手机配对窗口')
    if not re.fullmatch(r'hci[0-9]+', args.adapter):
        parser.error('控制器名无效')
    adapter = '/org/bluez/' + args.adapter
    DBusGMainLoop(set_as_default=True)
    bus = dbus.SystemBus()
    # 独占整个窗口（包括 Agent 收尾）而不是靠 Pairable/Discoverable 状态判断。
    with bluetooth_control(args.state_dir) as control:
        if not control:
            sys.exit('蓝牙状态正由另一进程更新，或已有配对窗口')
        complete = run_window(bus, args, adapter)
    if complete is None:
        print('配对窗口已取消。')
        return
    if not complete:
        sys.exit('未完成新设备配对')
    print('新设备已配对并信任，配对窗口已关闭。')


if __name__ == '__main__':
    main()
