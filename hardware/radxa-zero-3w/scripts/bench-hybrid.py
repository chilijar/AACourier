#!/usr/bin/python3
"""Zero 3W 台架专用：同一帧送到 MPP 和 x264，落盘两路及按帧拼接的 32 片 H.264。

默认 1920×1080 单 slice H.264；--native 接受实录的 3840×2160 HEVC，直接裁剪。
单独执行 join 子命令可在无 GStreamer 的开发机复核两路已编码样本。
"""
import argparse
from contextlib import ExitStack
from pathlib import Path
import re
import runpy
import statistics
import time
from threading import Lock


# 固定台架参数集。不同 MPP 版本、GOP、QP、色度偏移和参考帧配置不能直接混用。
TOP_SPS = bytes.fromhex('6742c02a8d8d501560cadc9080000003008000001e47840215')
TOP_PPS = bytes.fromhex('68ce31b2')
BOT_PPS = bytes.fromhex('68ce0f1b20')
START = b'\0\0\0\1'


def check(ok, message):
    if not ok:
        raise ValueError(message)


class Bits:
    def __init__(self, nal):
        raw = nal[1:].replace(b'\0\0\3', b'\0\0')
        self.bits = bin(int.from_bytes(raw, 'big'))[2:].zfill(len(raw) * 8)
        self.pos = 0

    def read(self, n):
        self.pos += n
        check(self.pos <= len(self.bits), '截断的 slice header')
        return int(self.bits[self.pos-n:self.pos], 2) if n else 0

    def ue(self):
        zeros = self.bits.index('1', self.pos) - self.pos
        self.pos += zeros
        return self.read(zeros + 1) - 1

    def se(self):
        value = self.ue()
        return (value + 1) // 2 if value & 1 else -value // 2


def ue(value):
    bits = bin(value + 1)[2:]
    return '0' * (len(bits) - 1) + bits


def frames(data, top, config):
    frame = []
    for nal in re.split(rb'\x00\x00\x00?\x01', data)[1:]:
        kind = nal[0] & 31
        if kind in (7, 8):
            check(config.setdefault(kind, nal) == nal, '参数集改变')
            continue
        if kind in (6, 9, 12):
            continue
        check(kind in (1, 5), '非预期 NAL')
        if nal[1] & 128:
            if frame:
                yield frame
            frame = []
            check(config.get(8) == (TOP_PPS if top else BOT_PPS), 'PPS 与实验配置不符')
            if top:
                check(config.get(7) == TOP_SPS, 'MPP SPS 不匹配')
            else:
                # 只接受两份实测的 x264 Baseline SPS 前缀，VUI 可随输入颜色信息改变。
                check(config.get(7, b'').startswith(bytes.fromhex('6742c020da00ab0a7b93')), 'x264 SPS 不匹配')
        frame.append(nal)
    if frame:
        yield frame


def bottom_slice(nal, index, first):
    # 两路同为单参考、无 B 帧、CAVLC。让下半部使用 MPP 的帧号、POC、IDR ID 和参考标志。
    b = Bits(nal)
    mb = b.ue()
    kind = b.ue()
    check(mb == index * 1710 and kind in (5, 7) and b.ue() == 0, 'x264 分片布局不符')
    frame_num = b.read(4)
    idr = kind == 7
    if idr:
        b.ue()
    check(b.read(2 if idr else 3) == 0, 'x264 参考帧标志不符')
    delta = b.se() - 3  # PPS 初始 QP 23 → 26，保持实际量化参数
    check(b.ue() == 1, 'x264 应禁用去块滤波')
    r = Bits(first)
    check(nal[0] == first[0] and r.ue() == 0 and r.ue() == kind - 5 and r.ue() == 0, 'GOP 不同步')
    check(r.read(16) % 16 == frame_num, '帧号不匹配')
    if idr:
        r.ue()
    r.read(16)
    check(r.read(2 if idr else 3) == 0, 'MPP 参考帧标志不符')
    qp = ue(-2 * delta if delta <= 0 else 2 * delta - 1)
    bits = ue(171 * 30 + mb) + r.bits[1:r.pos] + qp + ue(1) + b.bits[b.pos:].rstrip('0')
    bits += '0' * (-len(bits) % 8)
    raw = int(bits, 2).to_bytes(len(bits) // 8, 'big')
    return first[:1] + re.sub(rb'\0\0(?=[\x00-\x03])', lambda _: b'\0\0\3', raw)


def splice(x, y, count, out):
    check(len(x) == 50 and len(y) == 2, '不是 50+2 片的输入')
    check(all(Bits(n[:12]).ue() == i * 171 for i, n in enumerate(x)), 'MPP 非逐行分片')
    check((x[0][0] & 31 == 5) == (count % 20 == 0), '关键帧未对齐')
    if count % 20 == 0:
        out.write(START + TOP_SPS + START + TOP_PPS)
    for nal in x[:30] + [bottom_slice(n, i, x[0]) for i, n in enumerate(y)]:
        out.write(START + nal)


def join(top, bottom, output):
    count = 0
    with output.open('xb') as out:
        for x, y in zip(frames(top.read_bytes(), True, {}), frames(bottom.read_bytes(), False, {}), strict=True):
            splice(x, y, count, out)
            count += 1
    check(count > 0, '无视频帧')
    print(f'{count} frames, 32 slices/frame, 2732x794')


def bench(source, folder, native, inline):
    module = runpy.run_path(str(Path(__file__).with_name('bench-fullscreen.py')))
    Gst = module['Gst']
    Gst.init(None)
    units = module['hevc_units' if native else 'access_units'](source)
    decode = module['native_input']() if native else (
        'appsrc name=src is-live=true format=time block=true max-bytes=800000 '
        'caps="video/x-h264,stream-format=byte-stream,alignment=au,framerate=30/1" ! '
        'h264parse ! mppvideodec ! video/x-raw,format=NV12 ! videocrop top=260 bottom=262 ! ')
    lower = 'videocrop top=480 ! ' if native else (
        'videocrop top=338 ! videoscale method=nearest-neighbour ! '
        'video/x-raw,format=NV12,width=2732,height=314,pixel-aspect-ratio=1/1 ! ')
    pipe = Gst.parse_launch(
        decode + 'tee name=t '
        't. ! queue max-size-buffers=2 ! mpph264enc width=2732 height=794 profile=baseline '
        'level=42 bps=12000000 gop=20 ! appsink name=top sync=false async=false emit-signals=true '
        't. ! queue max-size-buffers=2 ! ' + lower +
        'x264enc speed-preset=ultrafast tune=zerolatency pass=quant quantizer=23 threads=2 '
        'sliced-threads=true option-string="chroma-qp-offset=-6:scenecut=0:ref=1" key-int-max=20 '
        'byte-stream=true aud=true ! video/x-h264,profile=constrained-baseline,stream-format=byte-stream,'
        'alignment=au ! appsink name=bottom sync=false async=false emit-signals=true')
    sent, temps = [], []
    received = {'top': [], 'bottom': []}
    folder.mkdir()
    with ExitStack() as stack:
        files = {k: stack.enter_context((folder / f'{k}.h264').open('xb'))
                 for k in (['mix'] if inline else received)}
        configs = {k: {} for k in received}
        pending, finished, failure = {}, [], []
        lock = Lock()

        def sample(sink, key):
            try:
                buf = sink.emit('pull-sample').get_buffer()
                received[key].append((buf.pts, time.monotonic()))
                data = buf.extract_dup(0, buf.get_size())
                if not inline:
                    files[key].write(data)
                    return Gst.FlowReturn.OK
                offset = 0 if key == 'top' else 3600000 * Gst.SECOND
                index = round((buf.pts - offset) * 30 / Gst.SECOND)
                check(index == len(received[key]) - 1, '分支 PTS 不连续')
                # 每个 appsink 回调必须对应一个完整 AU；不让较快的分支无限缓存。
                frame, = frames(data, key == 'top', configs[key])
                with lock:
                    pair = pending.setdefault(index, {})
                    pair[key] = frame
                    check(len(pending) <= 8, '两路相差超过 8 帧')
                    if len(pair) == 2:
                        check(index == len(finished), '拼接次序错误')
                        splice(pair['top'], pair['bottom'], index, files['mix'])
                        finished.append(time.monotonic())
                        del pending[index]
                return Gst.FlowReturn.OK
            except Exception as exc:
                failure.append(exc)
                return Gst.FlowReturn.ERROR

        for key in received:
            pipe.get_by_name(key).connect('new-sample', sample, key)
        src = pipe.get_by_name('src')
        stack.callback(pipe.set_state, Gst.State.NULL)
        pipe.set_state(Gst.State.PLAYING)
        start, cpu = time.monotonic(), time.process_time()
        for i, unit in enumerate(units):
            time.sleep(max(0, start + i / 30 - time.monotonic()))
            if i % 30 == 0:
                temps.append(int(Path('/sys/class/thermal/thermal_zone0/temp').read_text()))
                check(temps[-1] < 82000, '达到 82°C，停止实验')
            buf = Gst.Buffer.new_wrapped(unit)
            buf.pts = buf.dts = i * Gst.SECOND // 30
            buf.duration = Gst.SECOND // 30
            sent.append(time.monotonic())
            if failure:
                raise failure[0]
            check(src.emit('push-buffer', buf) == Gst.FlowReturn.OK, 'appsrc 拒收')
        src.emit('end-of-stream')
        msg = pipe.get_bus().timed_pop_filtered(6 * Gst.SECOND, Gst.MessageType.ERROR | Gst.MessageType.EOS)
        if failure:
            raise failure[0]
        check(msg is not None, 'EOS 超时')
        if msg.type != Gst.MessageType.EOS:
            raise RuntimeError(msg.parse_error())
        load = (time.process_time() - cpu) / (time.monotonic() - start)
    for k, values in received.items():
        offset = 0 if k == 'top' else 3600000 * Gst.SECOND
        ids = [round((pts - offset) * 30 / Gst.SECOND) for pts, _ in values]
        check(ids == list(range(len(sent))), f'{k} 丢帧或时间戳错位')
    ms = [(max(a[1], b[1]) - t) * 1000 for a, b, t in zip(*received.values(), sent)]
    if inline:
        check(len(finished) == len(sent) and not pending, '拼接未收齐')
        ms = [(end - begin) * 1000 for end, begin in zip(finished, sent)]
        print(f'含拼接，实际 {len(ms)/(finished[-1]-start):.2f} fps，最大延迟 {max(ms):.1f}ms')
    print(f'编码 {len(ms)} 帧 CPU {load:.1%} peak {max(temps)/1000:.1f}°C '
          f'median/P95 {statistics.median(ms):.1f}/{statistics.quantiles(ms,n=20)[18]:.1f}ms')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest='cmd', required=True)
    encode = commands.add_parser('encode')
    encode.add_argument('source', type=Path)
    encode.add_argument('folder', type=Path)
    encode.add_argument('--native', action='store_true', help='S22 4K HEVC 原生画幅')
    encode.add_argument('--inline', action='store_true', help='按 PTS 实时拼接，仅输出 mix.h264')
    combine = commands.add_parser('join')
    for arg in ('top', 'bottom', 'output'):
        combine.add_argument(arg, type=Path)
    args = parser.parse_args()
    if args.cmd == 'encode':
        bench(args.source, args.folder, args.native, args.inline)
    else:
        join(args.top, args.bottom, args.output)
