#!/usr/bin/env python3
"""生成同一动态格图的 H.264 分片对照组，供 Zero 3W 台架与车侧回放。"""
import argparse
from pathlib import Path
import re
import subprocess


def generate(ffmpeg, folder, numbered=False):
    def encode(name, source, slices):
        path = folder / name
        subprocess.run([
            ffmpeg, '-v', 'error', '-n', *source, '-frames:v', '120',
            '-c:v', 'libx264', '-profile:v', 'baseline', '-level:v', '4.0' if numbered and slices == 1 else '4.2',
            '-pix_fmt', 'yuv420p', '-preset', 'veryfast', '-qp', '20',
            '-x264-params', f'threads=1:slices={slices}:keyint=20:scenecut=0',
            '-bsf:v', 'filter_units=remove_types=6', '-f', 'h264', str(path),
        ], check=True)
        # first_mb_in_slice == ue(0) 的首位为 1，标出每帧的第一片。
        counts = []
        for nal in re.split(rb'\x00\x00\x00?\x01', path.read_bytes())[1:]:
            if nal[0] & 31 in (1, 5):
                if nal[1] & 128:
                    counts.append(0)
                counts[-1] += 1
        if counts != [slices] * 120:
            raise ValueError(f'{path}: {len(counts)} frames, slices {set(counts)}')
        subprocess.run([ffmpeg, '-v', 'error', '-xerror', '-i', str(path),
                        '-f', 'null', '-'], check=True)
        print(f'{path}: 120 frames, {slices} slices/frame')
        return path

    grid = ('testsrc2=s=1920x558:r=30,drawgrid=w=96:h=16:t=1:c=white@0.55,'
            'drawbox=x=5:y=0:w=12:h=558:c=red:t=fill,'
            'drawbox=x=1900:y=0:w=12:h=558:c=green:t=fill')
    pad = ',pad=1920:1080:0:260:black'
    scale = 'crop=1920:558:0:260,scale=2732:794:flags=bilinear,setsar=1'
    if numbered:
        for i in range(1, 8):
            label = (',drawtext=fontfile=/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf:'
                     f"fontsize=96:fontcolor=white:box=1:boxcolor=black:x=(w-text_w)/2:y=42:text='{i} / 7'")
            source = encode(f'input-{i}.h264', ['-f', 'lavfi', '-i', grid + label + pad], 1)
            if i <= 4:
                encode(f'{i}.h264', ['-i', str(source), '-vf', scale], (3, 32, 33, 50)[i-1])
        return
    source = encode('grid.h264', ['-f', 'lavfi', '-i', grid + pad], 1)
    for slices in (3, 32, 33, 50):
        encode(f'x264-{slices}.h264', ['-i', str(source), '-vf', scale], slices)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('folder', type=Path)
    parser.add_argument('--ffmpeg', default='ffmpeg')
    parser.add_argument('--numbered', action='store_true', help='生成编号输入及前四组软件编码，5–7 交给板上 MPP')
    args = parser.parse_args()
    args.folder.mkdir(parents=True, exist_ok=True)
    generate(args.ffmpeg, args.folder, args.numbered)
