"""单网卡台架：凭车侧 iAP2 凭据入网，再启动双向转发。"""
import ipaddress
import os
from pathlib import Path
import subprocess
import tempfile
import time

import dbus

from bluez_car import NM, NM_PATH, PROPS, wifi_settings


class SharedWifi:
    def __init__(self, wireless):
        self.wireless = wireless
        self.cfg = wireless.cfg
        self.nm = dbus.Interface(wireless.bus.get_object(NM, NM_PATH), NM)
        self.nic = self.nm.GetDeviceByIpIface(self.cfg.iface)
        self.active = None
        self.child = None
        self.endpoint = None
        self.hint = None
        self.profile_id = None
        self.network_pending = False
        self.running_target = None
        self.retry_at = 0
        self.key = None
        self.ssid = ''

    def props(self, path):
        return dbus.Interface(self.wireless.bus.get_object(NM, path), PROPS)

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
            return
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
            key.unlink(missing_ok=True)
            raise
        self.profile_id = profile_id
        self.network_pending = True
        self.expect_endpoint = expect_endpoint
        self.ssid = bytes(settings['802-11-wireless']['ssid']).decode()
        self.key = key
        self.hint = None
        self.retry_at = time.monotonic() + 3
        self.join_deadline = time.monotonic() + 45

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

    def close(self):
        self.stop_courier()
        if self.key:
            self.key.unlink(missing_ok=True)
            self.key = None
        self.network_pending = False
        self.profile_id = None
        active, self.active = self.active, None
        if active:
            try:
                self.nm.DeactivateConnection(active)
            except dbus.DBusException:
                pass

    def tick(self):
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
        if self.expect_endpoint and not self.hint:
            if time.monotonic() >= self.join_deadline:
                raise ValueError('未收到车侧 StartSession')
            return
        if self.hint:
            ip, port = self.hint
            if ip not in host.network or ip in (host.ip, host.network.network_address, host.network.broadcast_address):
                raise ValueError('车侧端点不在该 Wi-Fi 网段')
            target = f'{ip}:{port}'
        if self.child is None or self.child.poll() is not None or (endpoint, target) != (self.endpoint, self.running_target):
            self.stop_courier()
            command = [self.cfg.courier, '--link', f'listen/{endpoint}', '--car', target,
                       '--car-forward', '--car-pairing', str(self.cfg.state_dir / 'pairing')]
            if target == 'auto':
                command.extend(['--car-iface', self.cfg.iface])
            self.child = subprocess.Popen(command, env={**os.environ,
                                                        'AAC_RUNTIME_DIR': str(self.cfg.runtime_dir)})
            self.endpoint, self.running_target = endpoint, target
            self.retry_at = time.monotonic() + 2
        self.cfg.endpoint = endpoint
        self.cfg.bssid = str(bssid)
        self.cfg.ssid = self.ssid
        self.cfg.key_file = str(self.key)
