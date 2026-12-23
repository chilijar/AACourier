"""按控制器身份和 BlueZ 绑定区分角色；协议确认前只把 UUID 和 CoD 当线索。"""
import json
import os
from pathlib import Path
import tempfile

CAR_EIR = 'ec884348-cd41-40a2-9727-575d50bf1fd3'
IAP_SERVER = '00000000-deca-fade-deca-deafdecacaff'
PHONE = 'aa_phone'
CAR = 'carplay_headunit'


def authorized(props):
    return props.get('Paired') and props.get('Trusted') and not props.get('Blocked')


def has_car_service(props):
    return any(str(uuid).lower() in (CAR_EIR, IAP_SERVER) for uuid in props.get('UUIDs', ()))


def phone_class(props):
    return props.get('Icon') == 'phone' or props.get('Class', 0) & 0x1f00 == 0x0200


def save_json(path, obj):
    path = Path(path)
    with tempfile.NamedTemporaryFile('w', dir=path.parent, delete=False) as out:
        try:
            json.dump(obj, out, sort_keys=True)
            out.flush()
            os.fsync(out.fileno())
            os.replace(out.name, path)
        finally:
            Path(out.name).unlink(missing_ok=True)
    directory = os.open(path.parent, os.O_DIRECTORY)
    try:
        os.fsync(directory)
    finally:
        os.close(directory)


class Roles:
    """单写者。历史只用于选择和隔离角色，不能替代 BlueZ 当前的绑定及信任。"""
    def __init__(self, controller, path=None):
        self.controller = str(controller).upper()
        self.path = path
        self.data = {}
        if path is not None:
            try:
                self.data = json.loads(path.read_text())
            except FileNotFoundError:
                pass
        self.records = self.data.setdefault(self.controller, {'devices': {}})

    def key(self, device):
        # 路径中 hci 序号可能在重启后变化；以实际本机地址为命名空间。
        return str(device).rsplit('/', 1)[-1]

    def role(self, device):
        return self.records['devices'].get(self.key(device))

    def eligible(self, device, props, role):
        if not authorized(props):
            return False
        confirmed = self.role(device)
        if confirmed and confirmed != role:
            return False
        if role == CAR:
            return confirmed == CAR or has_car_service(props)
        return not has_car_service(props) and (confirmed == PHONE or phone_class(props))

    def remember(self, device, role):
        key = self.key(device)
        if self.role(device) not in (None, role):
            raise ValueError('角色冲突，不能自动覆盖已确认的设备')
        if self.preferred(device, role):
            return
        updated = dict(self.records, devices={**self.records['devices'], key: role})
        updated['last_' + role] = key
        data = {**self.data, self.controller: updated}
        if self.path is not None:
            save_json(self.path, data)
        self.data, self.records = data, updated

    def preferred(self, device, role):
        return self.role(device) == role and self.records.get('last_' + role) == self.key(device)
