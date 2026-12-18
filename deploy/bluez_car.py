"""车侧 iAP2 客户端。只对已绑定、可信的配件使用独立的车侧 Wi-Fi 接口。"""
import os
import subprocess
import time
import uuid

import dbus
import dbus.service

from roles import CAR, IAP_SERVER

BLUEZ = 'org.bluez'
DEVICE = 'org.bluez.Device1'
PROFILE = 'org.bluez.Profile1'
PROPS = 'org.freedesktop.DBus.Properties'
NM = 'org.freedesktop.NetworkManager'
NM_PATH = '/org/freedesktop/NetworkManager'
CAR_PATH = '/org/aacourier/car'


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
        return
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


class Accessory(dbus.service.Object):
    """同一控制器上独立的 RFCOMM 客户端。车侧等待不占用手机 WPP 槽。"""
    def __init__(self, wireless, manager):
        super().__init__(wireless.bus, CAR_PATH)
        self.wireless = wireless
        self.bus = wireless.bus
        self.child = None
        self.owner = None
        self.next_try = 0
        self.previous = None
        manager.RegisterProfile(CAR_PATH, IAP_SERVER, {
            'Name': 'Wireless iAP', 'Role': 'client', 'AutoConnect': False,
            'RequireAuthentication': True, 'RequireAuthorization': True,
        })

    @dbus.service.method(PROFILE, in_signature='oha{sv}', sender_keyword='sender')
    def NewConnection(self, device, received_fd, properties, sender=None):
        self.wireless.check_sender(sender)
        props = dbus.Interface(self.bus.get_object(BLUEZ, device), PROPS).GetAll(DEVICE)
        if (self.child or device != self.owner or not self.wireless.phones.local(device)
                or not self.wireless.roles.eligible(device, props, CAR)):
            raise dbus.DBusException('Unexpected accessory', name='org.bluez.Error.Rejected')
        fd = received_fd.take()
        try:
            os.set_blocking(fd, True)
            self.child = subprocess.Popen([self.wireless.cfg.iap2], stdin=fd, stdout=subprocess.PIPE)
            self.deadline = time.monotonic() + 25
        finally:
            os.close(fd)

    @dbus.service.method(PROFILE, in_signature='o', sender_keyword='sender')
    def RequestDisconnection(self, device, sender=None):
        self.wireless.check_sender(sender)
        if device == self.owner and self.child is not None:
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
            self.next_try = time.monotonic() + 30
        return True

    def step(self, now):
        roles = self.wireless.roles
        if self.child:
            if self.child.poll() is None:
                if now >= self.deadline:
                    self.child.kill()
                return
            child, self.child = self.child, None
            self.next_try = now + 30
            raw = child.communicate()[0]
            if child.returncode or not roles.eligible(self.owner, devices(self.bus).get(self.owner, {}), CAR):
                return
            # iAP2 无线识别只证明配件角色，具体车辆仍由 AirPlay 侧独立验签。
            roles.remember(self.owner, CAR)
            profile_id = str(uuid.uuid5(uuid.NAMESPACE_URL, 'aacourier:' + roles.controller + roles.key(self.owner)))
            join_car(self.bus, self.wireless.cfg.car_iface, profile_id, raw)
            print('已向 NetworkManager 提交车机网络连接')
            return
        if now < self.next_try:
            return
        self.next_try = now + 15
        candidates = [p for p, props in devices(self.bus).items()
                      if self.wireless.phones.local(p) and roles.eligible(p, props, CAR)]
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
