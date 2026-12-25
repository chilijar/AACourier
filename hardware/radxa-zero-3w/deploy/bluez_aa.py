#!/usr/bin/python3
"""BlueZ AA Wireless 服务。信任和配对由 BlueZ 保存，手机地址不写进配置。"""
import argparse
from contextlib import contextmanager
import fcntl
import ipaddress
import os
from pathlib import Path
import re
import signal
import subprocess
import tempfile
import time
import uuid

import dbus
import dbus.service
from dbus.mainloop.glib import DBusGMainLoop
from gi.repository import GLib

from roles import CAR, PHONE, Roles, authorized, has_car_service, phone_class
from bluez_car import Accessory, devices
from shared_wifi import SharedWifi, management_command

AA = '4de17a00-52cb-11e6-bdf4-0800200c9a66'
HFP_AG = '0000111f-0000-1000-8000-00805f9b34fb'
BLUEZ = 'org.bluez'
DEVICE = 'org.bluez.Device1'
ADAPTER = 'org.bluez.Adapter1'
PROFILE = 'org.bluez.Profile1'
PROPS = 'org.freedesktop.DBus.Properties'
PATH = '/org/aacourier/wireless'
STATE_DIR = Path('/var/lib/aacourier')
DISCOVERABLE_LEASE = 15
PAIRING_WINDOW = 120
AGENT = 'org.bluez.Agent1'
REPAIR_AGENT_PATH = '/org/aacourier/repair'
WPP_TIMEOUT = 30
AA_HANDSHAKE_TIMEOUT = 20
SWITCH_GRACE = 30
BLUETOOTH_RETURN_WINDOW = 90


@contextmanager
def bluetooth_control(state_dir):
    # 配对工具和共享守护进程共用持久状态目录的锁，进程被杀时内核自动释放。
    fd = os.open(state_dir, os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC)
    try:
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            yield False
        else:
            yield True
    finally:
        os.close(fd)


def set_discoverable(adapter, seconds):
    # BlueZ 的 Adapter1 在 A733 控制器上可正常设置 Discoverable，
    # 而 btmgmt discov 可能阻塞在控制器固件的 MGMT 命令上。优先走 D-Bus，
    # 保证配对服务不会卡在可发现性维护前，导致 Agent 未注册。
    bus = dbus.SystemBus()
    props = dbus.Interface(bus.get_object(BLUEZ, f'/org/bluez/{adapter}'), PROPS)
    if seconds:
        props.Set(ADAPTER, 'DiscoverableTimeout', dbus.UInt32(seconds), timeout=2)
    props.Set(ADAPTER, 'Discoverable', dbus.Boolean(bool(seconds)), timeout=2)


def discoverable_name(props, adapter):
    # BlueZ 在缺少名称时可能用地址作为 Alias；不要把它当作盒子的名称广播。
    alias = str(adapter['Alias']).strip()
    address = str(adapter['Address']).replace(':', '').replace('-', '').lower()
    mac = re.search(r'(?:[0-9a-f]{2}[:-]){5}[0-9a-f]{2}', alias, re.IGNORECASE)
    contains_address = address and address in alias.replace('-', '').replace(':', '').lower()
    if not alias or mac or contains_address:
        alias = 'AACourier'
        props.Set(ADAPTER, 'Alias', dbus.String(alias), timeout=2)
    return alias


def finite_discoverable_timeout(props, adapter):
    # BlueZ 只会把 Discoverable=true 写到磁盘并在启动时恢复，如果此值为 0。
    # 蓝牙可见期实际由 MGMT 的租约控制，不改动 BlueZ 原有的有限超时。
    if not adapter['DiscoverableTimeout']:
        props.Set(ADAPTER, 'DiscoverableTimeout', dbus.UInt32(180), timeout=2)


class SharedVisibility:
    def __init__(self, wireless, shared):
        self.cfg = wireless.cfg
        self.wireless = wireless
        self.shared = shared
        self.props = dbus.Interface(wireless.bus.get_object(wireless.bluez, wireless.phones.adapter), PROPS)
        self.refresh_at = 0
        self.error = None

    def online(self, side):
        child = self.shared.child
        if child is None or child.poll() is not None:
            return False
        try:
            return (self.cfg.runtime_dir / f'{side}-online').read_text(encoding='ascii').strip() == str(child.pid)
        except (OSError, UnicodeError):
            return False

    def both_online(self):
        return self.online('aa') and self.online('car')

    def update(self, discoverable):
        with bluetooth_control(self.cfg.state_dir) as control:
            if not control:
                # 窗口拥有扫描和 Pairable，窗口结束后立即重新按最新会话状态处理。
                self.refresh_at = 0
                return
            adapter = self.props.GetAll(ADAPTER, timeout=2)
            # BlueZ closes Pairable on timeout even if this process stops unexpectedly.
            pairable = bool(adapter['Powered']) and discoverable and self.wireless.repair is not None
            if pairable and adapter['PairableTimeout'] != PAIRING_WINDOW:
                self.props.Set(ADAPTER, 'PairableTimeout', dbus.UInt32(PAIRING_WINDOW), timeout=2)
            if bool(adapter['Pairable']) != pairable:
                self.props.Set(ADAPTER, 'Pairable', dbus.Boolean(pairable), timeout=2)
            if not adapter['Powered']:
                self.refresh_at = 0
                return
            finite_discoverable_timeout(self.props, adapter)
            if discoverable:
                now = time.monotonic()
                if not adapter['Discoverable'] or now >= self.refresh_at:
                    discoverable_name(self.props, adapter)
                    set_discoverable(self.cfg.adapter, DISCOVERABLE_LEASE)
                    self.refresh_at = now + DISCOVERABLE_LEASE // 2
            elif adapter['Discoverable'] or self.refresh_at:
                set_discoverable(self.cfg.adapter, 0)
                self.refresh_at = 0

    def tick(self):
        try:
            self.update(not self.both_online())
        except (dbus.DBusException, OSError, subprocess.SubprocessError) as exc:
            error = str(exc)
            if error != self.error:
                print('蓝牙可发现性设置失败：', error)
            self.error = error
        else:
            self.error = None
        return True

    def close(self):
        try:
            self.update(False)
        except (dbus.DBusException, OSError, subprocess.SubprocessError) as exc:
            print('关闭蓝牙可发现性失败：', exc)


class Rejected(dbus.DBusException):
    _dbus_error_name = 'org.bluez.Error.Rejected'


def new_peer_role(props):
    """Classify an unregistered peer during the first confirmation window."""
    if has_car_service(props) or props.get('Icon') == 'computer':
        return CAR
    if phone_class(props):
        return PHONE
    return None


class RepairAgent(dbus.service.Object):
    """Re-pair a known offline peer using remote numeric confirmation."""
    def __init__(self, wireless, visibility):
        super().__init__(wireless.bus, REPAIR_AGENT_PATH)
        self.wireless = wireless
        self.visibility = visibility
        self.owner = None
        self.new_device = None
        self.deadline = 0

    def busy(self):
        return self.owner is not None and time.monotonic() < self.deadline

    def link_ready(self, device):
        # Paired/Bonded may stay true when BlueZ replaces an existing bond. An authorized
        # profile reaching its normal protocol handoff is sufficient to resume recall.
        if self.owner == device:
            self.owner = None
        if self.new_device is not None and self.new_device[0] == device:
            self.new_device = None

    @dbus.service.method(AGENT, in_signature='ou', sender_keyword='sender')
    def RequestConfirmation(self, device, passkey, sender=None):
        wireless = self.wireless
        wireless.check_sender(sender)
        device = str(device)
        role = wireless.roles.role(device)
        props = dbus.Interface(wireless.bus.get_object(wireless.bluez, device), PROPS)
        current = props.GetAll(DEVICE, timeout=2)
        if role is None:
            role = new_peer_role(current)
            if (not wireless.phones.local(device) or role is None
                    or self.visibility.online('aa' if role == PHONE else 'car') or self.busy()):
                raise Rejected('Only an offline phone or car may be enrolled automatically')
            with bluetooth_control(wireless.cfg.state_dir) as control:
                if not control:
                    raise Rejected('An explicit pairing window is already open')
                self.new_device = (device, role)
                self.deadline = time.monotonic() + PAIRING_WINDOW
            print(('发现新手机' if role == PHONE else '发现新车机') + '，等待对端确认配对')
            return
        if (not wireless.phones.local(device) or role not in (PHONE, CAR)
                or self.visibility.online('aa' if role == PHONE else 'car') or self.busy()):
            raise Rejected('Only one known offline peer may re-pair')
        with bluetooth_control(wireless.cfg.state_dir) as control:
            if not control:
                raise Rejected('An explicit pairing window is already open')
            if not authorized(current):
                raise Rejected('No trusted binding for this peer')
            self.owner = device
            self.deadline = time.monotonic() + PAIRING_WINDOW
        print('已登记设备请求重新配对，请在对端确认')

    @dbus.service.method(AGENT, in_signature='o', sender_keyword='sender')
    def RequestAuthorization(self, device, sender=None):
        self.wireless.check_sender(sender)
        raise Rejected('Remote numeric confirmation required')

    @dbus.service.method(AGENT, in_signature='os', sender_keyword='sender')
    def AuthorizeService(self, device, uuid, sender=None):
        self.wireless.check_sender(sender)
        device = str(device)
        props = dbus.Interface(self.wireless.bus.get_object(self.wireless.bluez, device), PROPS)
        current = props.GetAll(DEVICE, timeout=2)
        role = self.wireless.roles.role(device)
        if role in (PHONE, CAR) and authorized(current):
            return
        raise Rejected('Service authorization requires a trusted registered peer')

    @dbus.service.method(AGENT, sender_keyword='sender')
    def Cancel(self, sender=None):
        self.wireless.check_sender(sender)
        self.owner = None
        self.new_device = None

    @dbus.service.method(AGENT, sender_keyword='sender')
    def Release(self, sender=None):
        self.wireless.check_sender(sender)
        self.wireless.loop.quit()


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
        self.switch_until = 0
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
        self.until = now + AA_HANDSHAKE_TIMEOUT if success else 0
        self.handshake_until = self.until
        self.next_try = now + 20

    def handshake(self, now, fresh):
        # WPP 和 TCP 的先后次序在真机上都出现过，只在同一引导窗口内合并。
        if self.pending is None or now >= self.handshake_until:
            self.pending = None
            return
        if fresh:
            device = self.pending
            self.roles.remember(device, PHONE)
            self.pending = None
            self.last_tried = None
            return device

    def can_recall(self, now, tcp):
        # 只约束主动唤醒。begin 仍接受已授权手机，busy 的 12 秒退避不能缩短换机窗口。
        return not self.busy(now, tcp) and now >= max(self.next_try, self.switch_until)

    def candidate(self, devices, now, tcp):
        if not self.can_recall(now, tcp):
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
        self.repair = None
        self.before = None
        self.switch_token = None
        self.recent_exit = None
        self.returned_phone = None
        self.bound_phone = None
        self.recall_once = None
        self.reconfigure_reset = None
        self.retried_wpp = set()
        self.child = None
        self.phone_hint_until = None
        self.connecting = False
        self.try_generic = set()
        self.phones.next_try = time.monotonic() + 4

    def session_event(self):
        try:
            endpoint, token = (self.cfg.runtime_dir / 'aa-ready').read_text().split()
            return token if endpoint == self.cfg.endpoint else None
        except (OSError, ValueError):
            return None

    def check_switch(self, now):
        # 同目录改名领取一次，避免读完再 unlink 误删下一场的退出通知。
        path = self.cfg.runtime_dir / 'aa-switch'
        claimed = path.with_suffix('.claimed')
        try:
            path.replace(claimed)
        except FileNotFoundError:
            pass
        except OSError as exc:
            print('领取换机通知失败：', exc)
        else:
            try:
                endpoint, token = claimed.read_text(encoding='ascii').split()
                # WPP 子进程可能拖延 tick；只计算剩余时间，之后全用单调时钟。
                age = time.time() - claimed.stat().st_mtime
                if (endpoint == self.cfg.endpoint and token == self.session_event()
                        and 0 <= age < SWITCH_GRACE):
                    self.switch_token = token
                    self.phones.switch_until = now + SWITCH_GRACE - age
                    # 极短的投影可能在两次 tick 之间建立又退出，释放旧 WPP 的 TCP 等待。
                    if self.before != token:
                        self.phones.until = 0
                        self.phones.pending = None
                    if self.bound_phone is not None and self.bound_phone[0] == token:
                        self.recent_exit = (self.bound_phone[1], token, now + BLUETOOTH_RETURN_WINDOW - age)
                        self.returned_phone = None
                    print('手机请求退出或换机，暂停主动召回 30 秒，等待已配对手机接入')
            except (OSError, ValueError) as exc:
                print('换机通知无效：', type(exc).__name__)
            try:
                claimed.unlink(missing_ok=True)
            except OSError as exc:
                print('清理换机通知失败：', exc)
        if self.switch_token is not None:
            # 新 AA 握手完成后，旧手机的退出不再影响新会话的掉线恢复。
            if now >= self.phones.switch_until or self.session_event() != self.switch_token:
                self.switch_token = None
                self.phones.switch_until = 0

    def bluetooth_changed(self, iface, changed, invalidated, path=None):
        if iface != DEVICE:
            return
        if changed.get('Paired') and self.repair is not None and self.repair.new_device is not None and self.repair.new_device[0] == path:
            props = dbus.Interface(self.bus.get_object(self.bluez, path), PROPS)
            current = props.GetAll(DEVICE, timeout=2)
            try:
                role = self.repair.new_device[1]
                if current.get('Paired'):
                    props.Set(DEVICE, 'Trusted', dbus.Boolean(True), timeout=2)
                    self.roles.remember(path, role)
                    self.repair.new_device = None
                    print(('新手机' if role == PHONE else '新车机') + '已自动配对并信任')
            except (dbus.DBusException, ValueError, OSError) as exc:
                print(('新手机' if self.repair.new_device[1] == PHONE else '新车机') + '登记失败：', type(exc).__name__)
        # A Bluetooth connection alone is not an AA session. A new connection from the
        # phone that just exited can, however, select the next targeted wake-up.
        if not changed.get('Connected') or not self.cfg.endpoint:
            return
        now = time.monotonic()
        self.check_switch(now)
        if self.recent_exit is None:
            return
        device, token, expires = self.recent_exit
        if path == device and now < expires and self.session_event() == token:
            self.returned_phone = self.recent_exit
            self.recent_exit = None
            print('退出 AA 的手机已重新连接蓝牙，等待 AA 引导')

    def check_reconfigure(self, now):
        # 只有确认过 WPP → AA 握手的那一场才加速。旧 TCP 仍在时不要领走通知。
        path = self.cfg.runtime_dir / 'aa-reconfigure'
        claimed = path.with_suffix('.claimed')
        try:
            path.replace(claimed)
        except FileNotFoundError:
            return
        except OSError as exc:
            print('领取重配通知失败：', exc)
            return
        try:
            endpoint, token = claimed.read_text(encoding='ascii').split()
            if (self.bound_phone is None or self.bound_phone[0] != token
                    or endpoint != self.cfg.endpoint or self.session_event() != token
                    or self.switch_token is not None or self.phones.pending is not None
                    or not 0 <= time.time() - claimed.stat().st_mtime < 12):
                return
            device = self.bound_phone[1]
            if not self.roles.preferred(device, PHONE):
                return
            self.recall_once = (device, token, now + 10)
            self.reconfigure_reset = (device, token, now + 18, now + 60)
            self.phones.next_try = now + 2
            self.try_generic.discard(device)
            print('显示重配：留 2 秒等待手机自行连入，再优先召回原手机')
        except (OSError, ValueError) as exc:
            print('重配通知无效：', type(exc).__name__)
        finally:
            try:
                claimed.unlink(missing_ok=True)
            except OSError as exc:
                print('清理重配通知失败：', exc)

    def clear_phone_hint(self):
        self.phone_hint_until = None
        try:
            (self.cfg.runtime_dir / 'phone-hint').unlink(missing_ok=True)
        except OSError as exc:
            print('清理手机提示失败：', exc)

    def write_phone_hint(self, device):
        path = self.cfg.runtime_dir / 'phone-hint'
        identifier = uuid.uuid5(uuid.NAMESPACE_URL, 'aacourier:' + self.roles.controller + self.roles.key(device))
        # NamedTemporaryFile 以 0600 创建；关闭后再替换，Rust 不会读到半个 UUID。
        tmp = None
        try:
            with tempfile.NamedTemporaryFile('w', encoding='ascii', dir=path.parent, delete=False) as out:
                tmp = Path(out.name)
                os.fchmod(out.fileno(), 0o600)
                out.write(str(identifier))
            tmp.replace(path)
        finally:
            if tmp is not None:
                tmp.unlink(missing_ok=True)

    def check_sender(self, sender):
        if sender != self.bluez:
            raise Rejected('BlueZ only')

    @dbus.service.method(PROFILE, in_signature='oha{sv}', sender_keyword='sender')
    def NewConnection(self, device, received_fd, properties, sender=None):
        self.check_sender(sender)
        if not self.cfg.endpoint:
            raise Rejected('AA network not ready')
        props = dbus.Interface(self.bus.get_object(BLUEZ, device), PROPS).GetAll(DEVICE)
        ready, tcp = tcp_state(self.cfg.endpoint)
        if not ready:
            raise Rejected('AA listener not ready')
        if self.car is not None and self.car.child is not None and self.car.owner == str(device):
            raise Rejected('Device is establishing CarPlay')
        self.check_switch(time.monotonic())
        self.phones.begin(str(device), props, time.monotonic(), tcp)
        self.recent_exit = self.returned_phone = None
        self.recall_once = None
        self.reconfigure_reset = None
        self.before = self.session_event()
        self.clear_phone_hint()
        fd = None
        try:
            fd = received_fd.take()
            os.set_blocking(fd, True)
            bssid = self.cfg.bssid or Path('/sys/class/net', self.cfg.iface, 'address').read_text().strip()
            try:
                self.write_phone_hint(device)
                self.phone_hint_until = time.monotonic() + WPP_TIMEOUT + AA_HANDSHAKE_TIMEOUT
            except OSError as exc:
                print('写入手机提示失败：', exc)
            self.child = subprocess.Popen([self.cfg.wpp, self.cfg.endpoint, self.cfg.ssid,
                                           bssid, self.cfg.key_file], stdin=fd, stdout=fd)
            self.deadline = time.monotonic() + WPP_TIMEOUT
            print('AA RFCOMM 已接入，正在引导 Wi-Fi')
            if self.repair is not None:
                self.repair.link_ready(str(device))
        except OSError as exc:
            self.clear_phone_hint()
            self.phones.finish(time.monotonic(), False)
            raise Rejected('WPP startup failed') from exc
        finally:
            if fd is not None:
                os.close(fd)

    @dbus.service.method(PROFILE, in_signature='o', sender_keyword='sender')
    def RequestDisconnection(self, device, sender=None):
        self.check_sender(sender)
        if device == self.phones.owner and self.child is not None:
            if self.child.poll() is None:
                self.clear_phone_hint()
                self.child.terminate()

    @dbus.service.method(PROFILE, sender_keyword='sender')
    def Release(self, sender=None):
        self.check_sender(sender)
        self.loop.quit()

    def connected(self, error=None):
        self.connecting = False
        if error:
            print('蓝牙重连未成：', error.get_dbus_name())

    def reconnect(self, device, props, retry_token=None):
        # Connected 也可能只是 LE。已投影过的手机优先唤醒经典蓝牙；不拆现有 ACL。
        peer = dbus.Interface(self.bus.get_object(BLUEZ, device), DEVICE)
        known = self.roles.role(device) == PHONE
        hfp = known and HFP_AG in props.get('UUIDs', ())
        if hfp and device not in self.try_generic:
            def failed(error):
                # 本机可能没有 HFP 服务，下一轮允许退回普通 Connect。
                if error.get_dbus_name() not in ('org.bluez.Error.AlreadyConnected', 'org.bluez.Error.InProgress'):
                    self.try_generic.add(device)
                    # 重配后的 HFP 超时：再给同一手机一次普通 Connect，仍走 tick 的所有门禁。
                    if (retry_token is not None and self.phones.owner is None
                            and self.phones.pending is None and self.switch_token is None
                            and self.session_event() == retry_token):
                        now = time.monotonic()
                        self.recall_once = (device, retry_token, now + 8)
                        self.phones.next_try = now + 1
                self.connected(error)

            self.connecting = True
            print('尝试通过免提服务唤醒已知手机')
            peer.ConnectProfile(HFP_AG, reply_handler=self.connected, error_handler=failed, timeout=15)
        else:
            self.try_generic.discard(device)
            if known or not props.get('Connected'):
                self.connecting = True
                peer.Connect(reply_handler=self.connected, error_handler=self.connected, timeout=15)

    def reset_reconfigured_phone(self, known, now):
        """重配后唤醒未恢复 AA 时，只重连原手机一次，不重置车侧蓝牙。"""
        if self.reconfigure_reset is None:
            return False
        device, token, due, expires = self.reconfigure_reset
        if (now >= expires or self.session_event() != token
                or self.bound_phone != (token, device)):
            self.reconfigure_reset = None
            return False
        if now < due:
            return False
        self.reconfigure_reset = None  # 包括失败在内，每次重配只尝试一次。
        props = known.get(device, {})
        if not self.phones.local(device) or not self.roles.eligible(device, props, PHONE):
            return False
        if not props.get('Connected'):
            return False
        endpoint = self.cfg.endpoint
        peer = dbus.Interface(self.bus.get_object(BLUEZ, device), DEVICE)

        def disconnected():
            self.connecting = False
            current = time.monotonic()
            # Disconnect 的异步完成不能覆盖期间到达的新手机、AA 会话或主动退出。
            self.check_switch(current)
            ready, active = tcp_state(endpoint)
            if (self.cfg.endpoint == endpoint and ready and not active
                    and self.session_event() == token and self.switch_token is None
                    and self.bound_phone == (token, device) and self.child is None
                    and self.phones.owner is None and self.phones.pending is None):
                self.recall_once = (device, token, current + 10)
                self.try_generic.add(device)
                self.phones.next_try = current + 1

        self.connecting = True
        print('显示重配后 AA 未恢复：仅断开并重连原手机蓝牙一次')
        peer.Disconnect(reply_handler=disconnected, error_handler=self.connected, timeout=10)
        return True

    def tick(self):
        now = time.monotonic()
        if self.phone_hint_until is not None and now >= self.phone_hint_until:
            self.clear_phone_hint()
        if self.child is not None:
            if self.child.poll() is None:
                if now >= self.deadline:
                    self.clear_phone_hint()
                    self.child.kill()
                return True
            success = self.child.returncode == 0
            self.phones.finish(now, success)
            if not success:
                self.clear_phone_hint()
            elif self.phone_hint_until is not None:
                self.phone_hint_until = min(self.phone_hint_until, self.phones.handshake_until)
            self.child = None
        if not self.cfg.endpoint:
            return True
        ready, active = tcp_state(self.cfg.endpoint)
        self.check_switch(now)
        if self.phones.pending is not None:
            event = self.session_event()
            try:
                pending = self.phones.pending
                device = self.phones.handshake(now, active and event is not None and event != self.before)
                if device is not None:
                    self.bound_phone = (event, device)
                    self.retried_wpp.clear()
                elif self.phones.pending is None:
                    self.clear_phone_hint()
                    print('手机已完成无线引导，但 AA 握手超时')
                    if (ready and not active and self.switch_token is None and event == self.before
                            and self.recall_once is None and pending not in self.retried_wpp):
                        self.retried_wpp.add(pending)
                        self.recall_once = (pending, event, now + 10)
                        self.phones.next_try = now + 2
                        print('优先重试刚完成无线引导的手机')
            except OSError as exc:
                print('手机角色记录失败：', exc)
                self.phones.pending = None
        if active or not ready or self.switch_token is not None:
            self.reconfigure_reset = None
            self.recall_once = None
            if active:
                self.recent_exit = self.returned_phone = None
        else:
            self.check_reconfigure(now)
        if self.returned_phone is not None:
            _, token, expires = self.returned_phone
            if now >= expires or self.session_event() != token:
                self.returned_phone = None
        if not ready or not self.phones.can_recall(now, active) or self.connecting:
            return True
        try:
            # 普通重配可用状态不影响召回；仅显式首配或正在确认的重配暂停召回。
            if self.repair is not None:
                with bluetooth_control(self.cfg.state_dir) as control:
                    if not control or self.repair.busy():
                        return True
            else:
                adapter = dbus.Interface(self.bus.get_object(BLUEZ, self.phones.adapter), PROPS)
                if adapter.Get(ADAPTER, 'Pairable'):
                    return True
            known = devices(self.bus)
            if self.reset_reconfigured_phone(known, now):
                return True
            retry_token = None
            preferred = self.returned_phone or self.recall_once
            self.returned_phone = self.recall_once = None
            if preferred is not None:
                device, token, expires = preferred
                if now >= expires or token != self.session_event():
                    self.phones.next_try = now + 5
                    return True
                # 快速重试仅限原手机。撤销绑定、设备消失时让普通轮询接手。
                known = {device: known[device]} if device in known else {}
                retry_token = token
            device = self.phones.candidate(known, now, active)
            if device is None:
                self.phones.next_try = now + 5
            else:
                self.reconnect(device, known[device], retry_token)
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
    parser.add_argument('--state-dir', type=Path, default=STATE_DIR)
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
    profile.clear_phone_hint()
    shared = SharedWifi(profile) if cfg.shared else None
    visibility = SharedVisibility(profile, shared) if shared else None
    if visibility:
        agent_manager = dbus.Interface(bus.get_object(BLUEZ, '/org/bluez'), 'org.bluez.AgentManager1')
        profile.repair = RepairAgent(profile, visibility)
        agent_manager.RegisterAgent(REPAIR_AGENT_PATH, 'DisplayYesNo', timeout=2)
        agent_manager.RequestDefaultAgent(REPAIR_AGENT_PATH, timeout=2)
    car = Accessory(profile, manager, shared) if cfg.car_iface else None
    profile.car = car
    if car:
        GLib.timeout_add_seconds(1, car.tick)
    bluez_lost = False
    stopping = False

    def stop():
        nonlocal stopping
        stopping = True
        loop.quit()

    def owner_changed(owner):
        nonlocal bluez_lost
        if owner != profile.bluez:
            bluez_lost = True
            loop.quit()

    bus.add_signal_receiver(profile.bluetooth_changed, signal_name='PropertiesChanged', dbus_interface=PROPS,
                            bus_name=profile.bluez, arg0=DEVICE, path_keyword='path')
    bus.watch_name_owner(BLUEZ, owner_changed)
    for sig in (signal.SIGTERM, signal.SIGINT):
        GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, sig, stop)
    GLib.timeout_add_seconds(1, profile.tick)
    if shared:
        GLib.timeout_add_seconds(1, shared.tick)
    if visibility:
        GLib.timeout_add_seconds(1, visibility.tick)
    print('AA Wireless 已注册')
    try:
        loop.run()
    finally:
        if visibility and not bluez_lost:
            visibility.close()
        profile.clear_phone_hint()
        if shared:
            shared.close()
        for service in (profile, car):
            if service is not None and service.child is not None:
                service.child.terminate()
                service.child.wait()
    if not stopping:
        raise SystemExit('BlueZ 蓝牙服务注册已失效，等待重新注册')


if __name__ == '__main__':
    main()
