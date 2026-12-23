"""单网卡台架：凭车侧 iAP2 凭据入网，再启动双向转发。"""
import ipaddress
import os
from pathlib import Path
import subprocess
import tempfile
import time
import uuid

import dbus

from native_dmc import NativeDmc
from bluez_car import NM, NM_PATH, PROPS, wifi_settings


# BMW 首配从经典蓝牙 EIR 识别手机侧 CarPlay；这不是 RFCOMM 端点。
CARPLAY_PHONE = uuid.UUID('2d8d2466-e14d-451c-88bc-7301abea291a')


def phone_advertised(reply):
    # hcitool 偶尔先读到其他异步事件，必须核对 HCI Command Complete 和操作码。
    _, sep, payload = reply.lower().partition('0x0e plen 245')
    if not sep:
        return None
    data = bytes.fromhex(payload)
    if len(data) != 245 or data[1:4] != b'\x51\x0c\x00':
        return None
    fields = data[5:]
    while fields and fields[0]:
        size = fields[0]
        if size >= len(fields):
            return None
        if fields[1] in (6, 7):
            if (size - 1) % 16:
                return None
            for offset in range(2, size + 1, 16):
                if fields[offset:offset + 16] == CARPLAY_PHONE.bytes[::-1]:
                    return True
        fields = fields[size + 1:]
    return False


def management_command(args):
    # Bookworm 的 btmgmt 在 systemd 的 /dev/null 上可能收到 EOF，发出命令后
    # 以 0 退出却没等到 MGMT 确认。保持一个空的管道直到命令结束，不读取终端。
    reader, writer = os.pipe()
    try:
        return subprocess.run(args, stdin=reader, capture_output=True, text=True, check=True, timeout=2)
    finally:
        os.close(reader)
        os.close(writer)


def ensure_phone_advertised(adapter):
    reply = subprocess.run(['hcitool', '-i', adapter, 'cmd', '0x03', '0x0051'], capture_output=True,
                           text=True, timeout=2, check=True)
    present = phone_advertised(reply.stdout)
    if present is False:
        management_command(['btmgmt', '-i', adapter.removeprefix('hci'), 'add-uuid', str(CARPLAY_PHONE), '0'])
        # 下一次 tick 回读；只有明确缺少时才添加，绝不清空已有 UUID。
    return present is True


def unique_car_ap(ssid, access_points, now):
    """仅用 NM 已有的扫描缓存；同名多热点或旧记录保留普通选网。"""
    matches = [ap for ap in access_points if bytes(ap['Ssid']) == ssid]
    if len(matches) != 1:
        return None
    ap = matches[0]
    seen = int(ap['LastSeen'])  # NetworkManager 用 CLOCK_BOOTTIME 秒，-1 表示未知。
    if seen < 0 or not 0 <= now - seen <= 120:
        return None
    address = bytes.fromhex(str(ap['HwAddress']).replace(':', ''))
    if len(address) == 6 and any(address) and not address[0] & 1:
        return dbus.ByteArray(address)
    return None


class SharedWifi:
    def __init__(self, wireless):
        self.wireless = wireless
        self.cfg = wireless.cfg
        self.dmc = NativeDmc(self.cfg.runtime_dir)
        self.nm = dbus.Interface(wireless.bus.get_object(NM, NM_PATH), NM)
        self.nic = self.nm.GetDeviceByIpIface(self.cfg.iface)
        self.active = None
        self.child = None
        self.endpoint = None
        self.hint = None
        self.profile_id = None
        self.skip_pin_once = False
        self.pinned = False
        self.network_pending = False
        self.running_target = None
        self.retry_at = 0
        self.key = None
        self.ssid = ''
        self.eir_try = 0
        self.eir_ready = False

    def props(self, path):
        return dbus.Interface(self.wireless.bus.get_object(NM, path), PROPS)

    def cached_ap(self, ssid):
        try:
            paths = self.props(self.nic).Get(NM + '.Device.Wireless', 'AccessPoints')
            aps = (self.props(path).GetAll(NM + '.AccessPoint') for path in paths)
            return unique_car_ap(ssid, aps, time.clock_gettime(time.CLOCK_BOOTTIME))
        except (dbus.DBusException, KeyError, ValueError, TypeError, OSError):
            # 扫描缓存可能正被替换。优化失败不能妨碍首次入网。
            return None

    def join(self, profile_id, credentials, expect_endpoint=False):
        settings = wifi_settings(credentials, self.cfg.iface, profile_id)
        active = self.props(self.nic).Get(NM + '.Device', 'ActiveConnection')
        if str(active) != '/' and active != self.active:
            raise ValueError('共享网卡已被其他连接占用')
        if self.active is not None and (active == self.active or self.network_pending):
            # 同一车辆重新发起 CarPlay 时保留当前 AA 链路，不能换到另一网络。
            if (profile_id != self.profile_id or bytes(settings['802-11-wireless']['ssid']).decode() != self.ssid
                    or self.key is None
                    or settings['802-11-wireless-security']['psk'] != self.key.read_text()):
                raise ValueError('车机交付的网络与当前网络不一致')
            return False
        # NM 1.42 在指定 BSSID 时不启用 bgscan。只约束本次临时连接；不保存地址。
        wifi = settings['802-11-wireless']
        bssid = None if self.skip_pin_once else self.cached_ap(bytes(wifi['ssid']))
        self.skip_pin_once = False
        if bssid is not None:
            wifi['bssid'] = bssid
        settings['connection']['autoconnect'] = False
        for family in ('ipv4', 'ipv6'):
            settings[family]['ignore-auto-dns'] = True
        secret = tempfile.NamedTemporaryFile(mode='w', dir=self.cfg.runtime_dir, delete=False)
        with secret:
            secret.write(settings['802-11-wireless-security']['psk'])
        key = Path(secret.name)
        try:
            _, self.active, _ = self.nm.AddAndActivateConnection2(settings, self.nic, dbus.ObjectPath('/'),
                                                                {'persist': 'volatile'})
        except dbus.DBusException:
            self.skip_pin_once = bssid is not None
            key.unlink(missing_ok=True)
            raise
        self.pinned = bssid is not None
        if self.pinned:
            print('本次车机 Wi-Fi 已指定唯一热点，省略漫游扫描')
        self.profile_id = profile_id
        self.network_pending = True
        self.ssid = bytes(settings['802-11-wireless']['ssid']).decode()
        self.key = key
        self.hint = None
        now = time.monotonic()
        self.retry_at = now + 3
        self.join_deadline = now + 45
        # DiPlay 的 0x4301 通常与凭据同时到达；BMW 只在车侧 Wi-Fi 上发布 Bonjour。
        self.hint_deadline = now + 5 if expect_endpoint else now
        return True

    def set_endpoint(self, payload):
        self.hint = (ipaddress.IPv4Address(payload[:4]), int.from_bytes(payload[4:], 'big'))

    def stop_courier(self):
        self.cfg.endpoint = None
        self.endpoint = None
        self.running_target = None
        if self.child is not None:
            if self.child.poll() is None:
                self.child.terminate()
                try:
                    self.child.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    self.child.kill()
                    self.child.wait()
            self.child = None
        self.dmc.update(None)

    def close(self):
        self.stop_courier()
        if self.key:
            self.key.unlink(missing_ok=True)
            self.key = None
        if self.pinned and self.network_pending:
            self.skip_pin_once = True
        self.pinned = False
        self.network_pending = False
        self.profile_id = None
        active, self.active = self.active, None
        if active:
            try:
                self.nm.DeactivateConnection(active)
            except dbus.DBusException:
                pass

    def tick(self):
        self.dmc.update(self.child)
        now = time.monotonic()
        if now >= self.eir_try:
            try:
                ready = ensure_phone_advertised(self.cfg.adapter)
                if ready and not self.eir_ready:
                    print('已确认 CarPlay 手机侧蓝牙广播')
                self.eir_ready = ready
            except (OSError, ValueError, subprocess.SubprocessError):
                self.eir_ready = False
            self.eir_try = now + (120 if self.eir_ready else 10)
        if self.active is None:
            return True
        try:
            self.update()
        except (dbus.DBusException, ValueError, OSError) as exc:
            print('共享网络未就绪：', type(exc).__name__)
            self.close()
        return True

    def update(self):
        dev = self.props(self.nic)
        active = self.props(self.active)
        state = active.Get(NM + '.Connection.Active', 'State')
        if self.network_pending and state == 1 and time.monotonic() < self.join_deadline:
            return
        if state != 2 or dev.Get(NM + '.Device', 'ActiveConnection') != self.active:
            self.close()
            return
        self.network_pending = False
        if time.monotonic() < self.retry_at:
            return
        address = active.Get(NM + '.Connection.Active', 'Ip4Config')
        entries = self.props(address).Get(NM + '.IP4Config', 'AddressData')
        host = next((ipaddress.ip_interface(f"{a['address']}/{a['prefix']}") for a in entries), None)
        ap = dev.Get(NM + '.Device.Wireless', 'ActiveAccessPoint')
        if host is None or str(ap) == '/':
            return
        bssid = self.props(ap).Get(NM + '.AccessPoint', 'HwAddress')
        endpoint = f'{host.ip}:{self.cfg.aa_port}'
        target = 'auto'
        if not self.hint and time.monotonic() < self.hint_deadline:
            return
        if self.hint:
            ip, port = self.hint
            if ip not in host.network or ip in (host.ip, host.network.network_address, host.network.broadcast_address):
                raise ValueError('车侧端点不在该 Wi-Fi 网段')
            target = f'{ip}:{port}'
        if self.child is None or self.child.poll() is not None or (endpoint, target) != (self.endpoint, self.running_target):
            self.stop_courier()
            # mDNS 是多候选发现，按已绑定的蓝牙车机隔离 HomeKit 存储，
            # 不让显式端点台架的历史配对阻止另一台车首次发现。
            pairing = 'pairing' if self.hint else f'pairing-mdns-{self.profile_id}'
            command = [self.cfg.courier, '--link', f'listen/{endpoint}', '--car', target,
                       '--car-forward', '--car-pairing', str(self.cfg.state_dir / pairing)]
            if target == 'auto':
                command.extend(['--car-iface', self.cfg.iface])
            # 同一台设备在蓝牙和 AirPlay 两条 iAP2 链路上必须使用同一个 UUID。
            env = {**os.environ, 'AAC_RUNTIME_DIR': str(self.cfg.runtime_dir),
                   'AAC_IAP2_DEVICE_UUID': self.wireless.car.device_uuid, 'AAC_CAR_PROFILE': self.profile_id}
            if target == 'auto':
                env['AAC_CAR_LOCAL_IP'] = str(host.ip)
                env['AAC_CAR_BT_ID'] = self.wireless.roles.controller
                env['AAC_CAR_WIFI_ID'] = str(dev.Get(NM + '.Device.Wireless', 'HwAddress'))
            # 清理上次非正常退出留下的就绪标记，避免系统重用 PID 时误判。
            for name in ('aa-online', 'car-online', 'native-avc', 'aa-ready', 'aa-switch', 'aa-reconfigure'):
                (self.cfg.runtime_dir / name).unlink(missing_ok=True)
            self.child = subprocess.Popen(command, env=env)
            self.endpoint, self.running_target = endpoint, target
            self.retry_at = time.monotonic() + 2
        self.cfg.endpoint = endpoint
        self.cfg.bssid = str(bssid)
        self.cfg.ssid = self.ssid
        self.cfg.key_file = str(self.key)
