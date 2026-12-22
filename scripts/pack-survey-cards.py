#!/usr/bin/env python3
"""将 1.h264 … 7.h264 的单层无 B 帧对照视频打包为 AA ch2 回放。"""
import re
import struct
import sys
from pathlib import Path


def pack(folder):
    with (folder / 'cards.bin').open('xb') as out:
        def emit(mid, body):
            out.write(struct.pack('>HI', mid, len(body)))
            out.write(body)

        for index, slices in enumerate((3, 32, 33, 50, 50, 50, 50), 1):
            data = (folder / f'{index}.h264').read_bytes()
            params, frames = {}, []
            for nal in re.split(rb'\x00\x00\x00?\x01', data)[1:]:
                kind = nal[0] & 31
                if kind in (7, 8):
                    if params.setdefault(kind, nal) != nal:
                        raise ValueError('片内参数变化')
                if kind in (1, 5):
                    if nal[1] & 128:  # first_mb_in_slice = 0
                        frames.append([])
                    frames[-1].append(b'\0\0\0\1' + nal)
            if len(frames) != 120 or any(len(f) != slices for f in frames) or frames[0][0][4] & 31 != 5:
                raise ValueError(f'{index}: 帧数、分片或 IDR 异常')
            emit(1, b''.join(b'\0\0\0\1' + params[k] for k in (7, 8)))
            for i, frame in enumerate(frames):
                pts = ((index - 1) * 120 + i) * 1000000 // 30
                emit(0, struct.pack('>Q', pts) + b''.join(frame))


if __name__ == '__main__':
    pack(Path(sys.argv[1]))
