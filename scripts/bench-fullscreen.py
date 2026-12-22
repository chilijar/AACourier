#!/usr/bin/python3
"""Zero 3W 台架：定速回放AA H.264 或 4K HEVC 实录，输出 Annex-B 和源帧索引。"""
import argparse
from collections import Counter
from pathlib import Path
import re
import statistics
import time

import gi

gi.require_version('Gst', '1.0')
from gi.repository import Gst


def access_units(path):
    # 仅用于已知单 slice、无 B 帧的台架文件；多 slice 不能按 VCL 数计帧。
    units = []
    pending = bytearray()
    for nal in re.split(rb'\x00\x00\x00?\x01', path.read_bytes())[1:]:
        if not nal or nal[0] & 31 not in (1, 5, 7, 8):
            raise ValueError('需要仅含 SPS/PPS 和单 slice 图像的 AA 样本')
        pending.extend(b'\0\0\0\1' + nal)
        if nal[0] & 31 in (1, 5):
            if len(nal) < 2 or not (nal[1] & 128):  # first_mb_in_slice == ue(0)
                raise ValueError('不支持多 slice 输入')
            units.append(bytes(pending))
            pending.clear()
    if not units or pending:
        raise ValueError('输入缺帧或配置不完整')
    return units


def hevc_units(path):
    # S22 实录：无 B 帧，参数集仅在 IDR 前出现，按 first_slice_segment_in_pic_flag 分帧。
    units, pending = [], bytearray()
    picture = False
    for nal in re.split(rb'\x00\x00\x00?\x01', path.read_bytes())[1:]:
        if len(nal) < 3:
            raise ValueError('截断的 HEVC NAL')
        kind = (nal[0] >> 1) & 63
        if kind not in (1, 19, 20, 32, 33, 34):
            raise ValueError(f'未验证的 HEVC NAL 类型 {kind}')
        first = kind < 32 and bool(nal[2] & 128)
        if picture and (first or kind >= 32):
            units.append(bytes(pending))
            pending.clear()
            picture = False
        if kind < 32:
            if not first and not picture:
                raise ValueError('缺少 HEVC 首片')
            picture = True
        pending.extend(b'\0\0\0\1' + nal)
    if not picture:
        raise ValueError('缺少 HEVC 图像')
    units.append(bytes(pending))
    return units


def native_input(decode_only=False):
    # mppvideodec 的 crop-rectangle 在本板未正确提取中心区域，先显式裁剪。
    return ('appsrc name=src is-live=true format=time block=true max-bytes=800000 '
            'caps="video/x-h265,stream-format=byte-stream,alignment=au,framerate=30/1" ! '
            'h265parse ! mppvideodec ! video/x-raw,format=NV12,width=3840,height=2160 ! ' +
            ('' if decode_only else 'videocrop top=682 bottom=684 left=554 right=554 ! '
             'video/x-raw,format=NV12,width=2732,height=794 ! '))


def pipeline(profile, top, bottom, width, height, mpp_profile, native):
    scale = 'nearest-neighbour' if profile == 'fast' else 'bilinear'
    rate = 'pass=quant quantizer=23 threads=4' if profile == 'fast' else 'bitrate=10000 threads=3'
    encoder = (
        f'x264enc speed-preset=ultrafast tune=zerolatency {rate} sliced-threads=true '
        'key-int-max=20 byte-stream=true aud=true ! '
        'video/x-h264,profile=constrained-baseline,stream-format=byte-stream,alignment=au'
    )
    if not native:
        encoder = (f'videoscale method={scale} n-threads=2 ! video/x-raw,format=NV12,'
                   f'width={width},height={height},pixel-aspect-ratio=1/1 ! ' + encoder)
    if profile == 'mpp':
        encoder = (f'mpph264enc width={width} height={height} profile={mpp_profile} '
                   'level=42 bps=12000000 gop=20')
    depth = 1 if profile == 'fast' else 2
    sink = 'appsink name=dst sync=false async=false emit-signals=true'
    if native:
        source = native_input(profile == 'decode')
        if profile in ('decode', 'crop'):
            return Gst.parse_launch(source + sink)
        return Gst.parse_launch(source + f'queue max-size-buffers={depth} ! {encoder} ! ' + sink)
    return Gst.parse_launch(
        'appsrc name=src is-live=true format=time block=true max-bytes=800000 '
        'caps="video/x-h264,stream-format=byte-stream,alignment=au,framerate=30/1" ! '
        'h264parse ! mppvideodec ! video/x-raw,format=NV12 ! '
        f'videocrop top={top} bottom={bottom} ! queue max-size-buffers={depth} '
        f'leaky=downstream ! {encoder} ! appsink name=dst sync=false async=false emit-signals=true'
    )


def run(args, output):
    units = hevc_units(args.source) if args.native else access_units(args.source)
    pipe = pipeline(args.profile, *args.crop, *args.size, args.mpp_profile, args.native)
    src = pipe.get_by_name('src')
    sent, received, temperatures = [], [], []
    failure = []

    def sample(sink):
        buf = sink.emit('pull-sample').get_buffer()
        now = time.monotonic()
        try:
            if args.profile in ('decode', 'crop'):
                received.append((buf.pts, now, 0))
                return Gst.FlowReturn.OK
            data = buf.extract_dup(0, buf.get_size())
            # 每个 appsink buffer 应为完整 AU；4 字节前缀也只匹配一次。
            slices = len(re.findall(rb'\x00\x00\x01[\x01\x05\x21\x25\x41\x45\x61\x65]', data))
            if not slices:
                raise ValueError('输出 AU 缺少 VCL')
            output.write(data)
            received.append((buf.pts, now, slices))
        except Exception as exc:
            failure.append(exc)
            return Gst.FlowReturn.ERROR
        return Gst.FlowReturn.OK

    pipe.get_by_name('dst').connect('new-sample', sample)
    try:
        pipe.set_state(Gst.State.PLAYING)
        start, cpu = time.monotonic(), time.process_time()
        for i in range(len(units) * args.repeat):
            time.sleep(max(0, start + i / 30 - time.monotonic()))
            if i % 30 == 0:
                temperatures.append(int(Path('/sys/class/thermal/thermal_zone0/temp').read_text()))
                if temperatures[-1] >= 83000:
                    print('达到 83°C，停止送帧')
                    break
            buf = Gst.Buffer.new_wrapped(units[i % len(units)])
            buf.pts = buf.dts = i * Gst.SECOND // 30
            buf.duration = Gst.SECOND // 30
            sent.append(time.monotonic())
            if failure:
                raise failure[0]
            if src.emit('push-buffer', buf) != Gst.FlowReturn.OK:
                raise RuntimeError('appsrc 拒收帧')
        src.emit('end-of-stream')
        msg = pipe.get_bus().timed_pop_filtered(
            6 * Gst.SECOND, Gst.MessageType.ERROR | Gst.MessageType.EOS)
        if failure:
            raise failure[0]
        if not msg or msg.type != Gst.MessageType.EOS:
            raise RuntimeError(msg.parse_error() if msg else 'EOS 超时')
        seconds, cpu = time.monotonic() - start, time.process_time() - cpu
    finally:
        pipe.set_state(Gst.State.NULL)

    # x264enc 将首个时间戳平移到 1000 小时；MPP 保持输入时间戳。
    offset = 0 if args.profile in ('decode', 'crop', 'mpp') else 3600000 * Gst.SECOND
    ids = [round((pts - offset) * 30 / Gst.SECOND) for pts, _, _ in received]
    if len(ids) < 2 or ids != sorted(set(ids)) or ids[0] < 0 or ids[-1] >= len(sent):
        raise RuntimeError('输出帧数或时间戳异常')
    args.output.with_suffix('.ids').write_text(' '.join(map(str, ids)))
    ms = [(t - sent[i]) * 1000 for i, (_, t, _) in zip(ids, received)]
    counts = Counter(n for _, _, n in received)
    if args.profile not in ('decode', 'crop'):
        print(f'slices/frame → frames: {dict(counts)}')
    print(f'{len(ids)}/{len(sent)} frames, {seconds:.2f}s, CPU {cpu / seconds:.1%}, '
          f'peak {max(temperatures) / 1000:.1f}°C, median {statistics.median(ms):.1f}ms, '
          f'p95 {statistics.quantiles(ms, n=20)[18]:.1f}ms')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('source', type=Path)
    parser.add_argument('output', type=Path)
    parser.add_argument('--profile', choices=['baseline', 'fast', 'mpp', 'decode', 'crop'], required=True)
    parser.add_argument('--mpp-profile', choices=['baseline', 'main', 'high'], default='baseline')
    parser.add_argument('--native', action='store_true', help='S22 3840×2160 HEVC → 2732×794，无缩放')
    parser.add_argument('--crop', type=int, nargs=2, metavar=('TOP', 'BOTTOM'))
    parser.add_argument('--size', type=int, nargs=2, metavar=('WIDTH', 'HEIGHT'))
    parser.add_argument('--repeat', type=int, default=1)
    args = parser.parse_args()
    if args.native:
        if args.crop or args.size or args.profile == 'baseline':
            parser.error('--native 使用固定裁剪，不支持 baseline 缩放')
        args.crop, args.size = [682, 684], [2732, 794]
    elif not args.crop or not args.size or args.profile in ('decode', 'crop'):
        parser.error('H.264 输入需要 --crop 和 --size 及编码模式')
    if args.repeat < 1 or min(args.crop) < 0 or min(args.size) < 2 or any(v % 2 for v in args.crop + args.size):
        parser.error('需要正重复次数和偶数 NV12 尺寸及裁边')
    measurement = args.profile in ('decode', 'crop')
    if args.output.with_suffix('.ids').exists() or (not measurement and args.output.suffix != '.h264'):
        parser.error('请指定新的 .ids 路径或 .h264 编码输出及对应 .ids 路径')
    Gst.init(None)
    if measurement:
        run(args, None)
    else:
        with args.output.open('xb') as output:
            run(args, output)
