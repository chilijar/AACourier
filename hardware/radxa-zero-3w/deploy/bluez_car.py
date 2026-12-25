"""车侧双向 iAP2 蓝牙引导。只对已绑定、可信的配件使用独立的车侧 Wi-Fi 接口。"""
import os
import subprocess
import time
import uuid

import dbus
import dbus.service

from roles import CAR, IAP_SERVER, PHONE, authorized, has_car_service

BLUEZ = 'org.bluez'
DEVICE = 'org.bluez.Device1'
PROFILE = 'org.bluez.Profile1'
PROPS = 'org.freedesktop.DBus.Properties'
NM = 'org.freedesktop.NetworkManager'
NM_PATH = '/org/freedesktop/NetworkManager'
CAR_PATH = '/org/aacourier/car'
CAR_INCOMING_PATH = '/org/aacourier/car_incoming'
IAP_PHONE = '00000000-deca-fade-deca-deafdecacafe'


def devices(bus):
    objects = dbus.Interface(bus.get_object(BLUEZ, '/'), 'org.freedesktop.DBus.ObjectManager')
    return {str(p): v[DEVICE] for p, v in objects.GetManagedObjects().items() if DEVICE in v}


def wifi_settings(raw, iface, profile_id):
    """aac-iap2 的私有二进制管道。不给日志或进程命令行传口令。"""
    if len(raw) < 3:
        raise ValueError('车机没有交付 Wi-Fi 参数')
    security, size, key_size = raw[:3]
    if (security != 2 or not 1 <= size <= 32 or not 8 <= key_size <= 63
            or len(raw) != 3 + size + key_size or b'\0' in raw[3:]):
        raise ValueError('车机 Wi-Fi 配置不可用')
    return dbus.Dictionary({
        'connection': {'type': '802-11-wireless', 'id': 'AACourier-Car-' + profile_id[:8],
                       'uuid': profile_id, 'interface-name': iface, 'autoconnect': True},
        '802-11-wireless': {'mode': 'infrastructure', 'ssid': dbus.ByteArray(raw[3:3 + size]),
                            'security': '802-11-wireless-security'},
        '802-11-wireless-security': {'key-mgmt': 'wpa-psk', 'psk': raw[3 + size:].decode()},
        'ipv4': {'method': 'auto', 'never-default': True},
        'ipv6': {'method': 'auto', 'never-default': True},
    }, signature='sa{sv}')


def join_car(bus, iface, profile_id, raw):
    settings = wifi_settings(raw, iface, profile_id)
    manager = dbus.Interface(bus.get_object(NM, NM_PATH), NM)
    nic = manager.GetDeviceByIpIface(iface)
    dev = dbus.Interface(bus.get_object(NM, nic), PROPS)
    if int(dev.Get(NM + '.Device', 'DeviceType')) != 2:
        raise ValueError('指定的车侧接口不是 Wi-Fi')
    active = dev.Get(NM + '.Device', 'ActiveConnection')
    if str(active) != '/':
        current = dbus.Interface(bus.get_object(NM, active), PROPS)
        if current.Get(NM + '.Connection.Active', 'Uuid') != profile_id:
            raise ValueError('车侧接口已被其他连接占用')
        return False
    profiles = dbus.Interface(bus.get_object(NM, NM_PATH + '/Settings'), NM + '.Settings')
    try:
        path = profiles.GetConnectionByUuid(profile_id)
    except dbus.DBusException as exc:
        if not exc.get_dbus_name().endswith(('.InvalidConnection', '.UnknownConnection')):
            raise
        manager.AddAndActivateConnection(settings, nic, dbus.ObjectPath('/'))
    else:
        connection = dbus.Interface(bus.get_object(NM, path), NM + '.Settings.Connection')
        connection.Update(settings)
        manager.ActivateConnection(path, nic, dbus.ObjectPath('/'))
    return True


class Accessory(dbus.service.Object):
    """同一控制器上的两个 RFCOMM 方向，共用一条车侧引导。"""
    SUPPORTS_MULTIPLE_OBJECT_PATHS = True

    def __init__(self, wireless, manager, shared=None):
        super().__init__(wireless.bus, CAR_PATH)
        self.add_to_connection(wireless.bus, CAR_INCOMING_PATH)
        self.wireless = wireless
        self.shared = shared
        # iAP2 DeviceUUIDUpdate 在连续的蓝牙重连间保持一致；独立于 HomeKit 配对身份。
        self.device_uuid = str(uuid.uuid4()).upper()
        self.data = bytearray()
        self.credentials_received = False
        self.bus = wireless.bus
        self.child = None
        self.owner = None
        self.next_try = 0
        self.previous = None
        manager.RegisterProfile(CAR_PATH, IAP_SERVER, {
            'Name': 'Wireless iAP', 'Role': 'client', 'AutoConnect': False,
            'RequireAuthentication': True, 'RequireAuthorization': True,
        })

        manager.RegisterProfile(CAR_INCOMING_PATH, IAP_PHONE, {
            'Name': 'Wireless iAP', 'Role': 'server', 'Channel': dbus.UInt16(0),
            'RequireAuthentication': True, 'RequireAuthorization': True,
        })

    @dbus.service.method(PROFILE, in_signature='oha{sv}', sender_keyword='sender', path_keyword='path')
    def NewConnection(self, device, received_fd, properties, sender=None, path=None):
        self.wireless.check_sender(sender)
        props = dbus.Interface(self.bus.get_object(BLUEZ, device), PROPS).GetAll(DEVICE)
        incoming = path == CAR_INCOMING_PATH
        candidate = authorized(props) and self.wireless.roles.role(device) != PHONE if incoming else (
            device == self.owner and self.wireless.roles.eligible(device, props, CAR))
        if (self.child or not self.wireless.phones.local(device) or not candidate
                or self.wireless.phones.owner == device or self.wireless.phones.pending == device):
            raise dbus.DBusException('Unexpected accessory', name='org.bluez.Error.Rejected')
        fd = received_fd.take()
        try:
            os.set_blocking(fd, True)
            command = [self.wireless.cfg.iap2]
            if path == CAR_INCOMING_PATH:
                command.append('--start-session' if self.shared else '--identify-first')
            self.child = subprocess.Popen(command, stdin=fd, stdout=subprocess.PIPE,
                                          env={**os.environ, 'AAC_IAP2_DEVICE_UUID': self.device_uuid})
            self.data.clear()
            self.credentials_received = False
            if self.shared and incoming:
                os.set_blocking(self.child.stdout.fileno(), False)
            self.owner = str(device)
            self.connection_profile = path
            self.started = time.monotonic()
            self.deadline = self.started + (90 if self.shared else 25)
            self.stop_request = None
            direction = "车机发起" if path == CAR_INCOMING_PATH else "盒子发起"
            print(f"车侧 iAP2 RFCOMM 已接入（{direction}）")
        finally:
            os.close(fd)

    @dbus.service.method(PROFILE, in_signature='o', sender_keyword='sender', path_keyword='path')
    def RequestDisconnection(self, device, sender=None, path=None):
        self.wireless.check_sender(sender)
        if self.child is not None and device == self.owner and path == self.connection_profile:
            self.stop_request = 'BlueZ 请求断开'
            self.child.terminate()

    @dbus.service.method(PROFILE, sender_keyword='sender')
    def Release(self, sender=None):
        self.wireless.check_sender(sender)
        self.wireless.loop.quit()

    def tick(self):
        try:
            self.step(time.monotonic())
        except (OSError, ValueError, dbus.DBusException) as exc:
            # D-Bus 参数及异常可能含 Wi-Fi 凭据，只打印失败类别。
            print('车侧引导失败：', exc.get_dbus_name() if isinstance(exc, dbus.DBusException) else type(exc).__name__)
            if self.child is not None and self.child.poll() is None:
                self.stop_request = '引导异常'
                self.child.kill()
            self.data.clear()
            self.next_try = time.monotonic() + 30
        return True

    def step(self, now):
        roles = self.wireless.roles
        if self.child:
            if self.shared and self.connection_profile == CAR_INCOMING_PATH:
                self.data.extend(self.child.stdout.read1(512) or b'')
                if not self.credentials_received and len(self.data) >= 3:
                    size = 3 + self.data[1] + self.data[2]
                    if len(self.data) >= size:
                        self.accept_credentials(bytes(self.data[:size]), roles)
                        del self.data[:size]
                        self.credentials_received = True
                if self.credentials_received and len(self.data) > 6:
                    raise ValueError('车侧端点格式无效')
                if self.credentials_received and len(self.data) == 6:
                    self.shared.set_endpoint(bytes(self.data))
                    self.data.clear()
                status = self.child.poll()
                if status is not None:
                    # 退出码 0 也可能是 iAP2 Cancel，不能仅凭它认定对端主动断开。
                    print(f"车侧 iAP2 RFCOMM 引导结束，历时 {now - self.started:.2f}s，"
                          f"凭据已接收={self.credentials_received}，退出码={status}，"
                          f"本地停止请求={self.stop_request or '无'}")
                    self.child = None
                    self.next_try = now + 15
                elif now >= self.deadline:
                    self.stop_request = '引导超时'
                    self.child.kill()
                return
            if self.child.poll() is None:
                if now >= self.deadline:
                    self.child.kill()
                return
            child, self.child = self.child, None
            self.next_try = now + 30
            raw = child.communicate()[0]
            if child.returncode == 0:
                self.accept_credentials(raw, roles)
            return
        if now < self.next_try:
            return
        self.next_try = now + 15
        candidates = [p for p, props in devices(self.bus).items()
                      if self.wireless.phones.local(p) and roles.eligible(p, props, CAR)
                       and (roles.role(p) == CAR or has_car_service(props))]
        if not candidates:
            return
        candidates.sort(key=lambda p: (not roles.preferred(p, CAR), p))
        if self.previous in candidates:
            i = candidates.index(self.previous) + 1
            candidates = candidates[i:] + candidates[:i]
        # 若已加入车机网络，不反复打断它的蓝牙或无线会话。
        nm = dbus.Interface(self.bus.get_object(NM, NM_PATH), NM)
        nic = nm.GetDeviceByIpIface(self.wireless.cfg.car_iface)
        if str(dbus.Interface(self.bus.get_object(NM, nic), PROPS).Get(NM + '.Device', 'ActiveConnection')) != '/':
            return
        self.owner = self.previous = candidates[0]
        dbus.Interface(self.bus.get_object(BLUEZ, self.owner), DEVICE).ConnectProfile(
            IAP_SERVER, reply_handler=lambda: None,
            error_handler=lambda e: print('车机 iAP2 暂不可用：', e.get_dbus_name()), timeout=12)

    def accept_credentials(self, raw, roles):
        props = devices(self.bus).get(self.owner, {})
        if not authorized(props) or roles.role(self.owner) == PHONE:
            raise ValueError('车机蓝牙授权已失效')
        profile_id = str(uuid.uuid5(uuid.NAMESPACE_URL, 'aacourier:' + roles.controller + roles.key(self.owner)))
        if self.shared:
            submitted = self.shared.join(profile_id, raw, self.connection_profile == CAR_INCOMING_PATH)
        else:
            submitted = join_car(self.bus, self.wireless.cfg.car_iface, profile_id, raw)
        roles.remember(self.owner, CAR)
        if self.wireless.repair is not None:
            self.wireless.repair.link_ready(self.owner)
        print('已向 NetworkManager 提交车机网络连接' if submitted else '复用已有车机网络请求，未重新激活 Wi-Fi')
