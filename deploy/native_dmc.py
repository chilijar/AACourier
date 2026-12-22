"""Zero 3W 共享模式：只在原生转码且两端在线期间抬高 DMC 下限。"""
from pathlib import Path
import os


class NativeDmc:
    def __init__(self, runtime, device=Path('/sys/devices/platform/dmc/devfreq/dmc')):
        self.runtime = runtime
        self.record = runtime / 'native-dmc.prev'
        self.device = device
        self.minimum = device / 'min_freq'
        self.blocked = False

    def online(self, child):
        if child is None or child.poll() is not None:
            return False
        try:
            # native-avc 由车机转发会话持有；ChairPlay 出图不要求 iAP2 认证完成。
            for name in ('native-avc', 'aa-online'):
                if (self.runtime / name).read_text().strip() != str(child.pid):
                    return False
        except (OSError, UnicodeError):
            return False
        return child.poll() is None

    def restore(self):
        if not self.record.exists():
            return
        original, target = map(int, self.record.read_text().split())
        current = int(self.minimum.read_text())
        if current == target:
            self.minimum.write_text(f'{original}\n')
            if int(self.minimum.read_text()) != original:
                raise OSError('DMC 下限回读不符')
            print(f'[dmc] 已恢复 {original} Hz')
        elif current != original:
            print('[dmc] 下限已由外部修改，保留当前值')
        self.record.unlink()

    def update(self, child):
        try:
            if not self.online(child):
                self.restore()
                self.blocked = False
                return
            if self.blocked or self.record.exists():
                return
            self.blocked = True
            target = int(os.getenv('AAC_DMC_MIN_HZ', '780000000'))
            if not target or not self.minimum.exists():
                return
            if target not in (528000000, 780000000):
                raise ValueError('AAC_DMC_MIN_HZ 仅支持 0、528000000、780000000')
            if (self.device / 'governor').read_text().strip() != 'dmc_ondemand':
                return
            original = int(self.minimum.read_text())
            if original >= target or int((self.device / 'max_freq').read_text()) < target:
                return
            if str(target) not in (self.device / 'available_frequencies').read_text().split():
                return
            # /run 下先原子保存；子进程退出由 tick 收回，主管异常终止由 ExecStopPost 收回。
            tmp = self.record.with_suffix('.tmp')
            tmp.write_text(f'{original} {target}\n')
            tmp.replace(self.record)
            self.minimum.write_text(f'{target}\n')
            if int(self.minimum.read_text()) != target:
                raise OSError('DMC 下限回读不符')
            print(f'[dmc] 原生转码 {original} → {target} Hz')
        except (OSError, ValueError) as exc:
            print('[dmc] 调整失败：', exc)


if __name__ == '__main__':
    NativeDmc(Path('/run/aacourier-shared')).restore()
