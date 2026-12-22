#!/usr/bin/env python3
"""板端短时观测标准 48 kHz 双声道 PCM 的 UDP 发送间隔（需 root）。

在已投影并播放音乐时运行：python3 audio-gaps.py wlan0 --seconds 90
仅看 aacourier 已连接 UDP 源端口的 1444 字节载荷长度，不读取音频内容。
时间为板端内核 CLOCK_REALTIME；与接收机对照须另校时。这里是主机出站
观测点，并不表示无线发送完成。IPv4，无 VLAN、IP 选项或分片。
"""
import argparse
import ctypes
from collections import Counter
import socket
import struct
import subprocess
import time


def courier_ports():
    rows = subprocess.check_output(['ss', '-Hunap'], text=True).splitlines()
    return {int(row.split()[3].rsplit(':', 1)[1]) for row in rows
            if row.startswith('ESTAB') and '"aacourier"' in row}


def media_port(header, ports):
    if (len(header) < 42 or header[12:15] != b'\x08\x00\x45' or header[23] != 17
            or int.from_bytes(header[20:22], 'big') & 0x3fff):
        return None
    port, _, size = struct.unpack_from('!HHH', header, 34)
    if port in ports and size == 8 + 1444:
        return port
    return None


def filter_media(sock):
    # 在入队前排除视频突发，避免观测套接字被无关流量占满。只交付 42 字节头。
    class Program(ctypes.Structure):
        _fields_ = [('length', ctypes.c_ushort), ('code', ctypes.c_void_p)]

    # Linux classic socket filter：逐项比较以太网、IPv4、UDP 长度。
    checks = [(0x28, 12, 0x0800), (0x30, 14, 0x45), (0x30, 23, 17), (0x28, 38, 1452)]
    instructions = []
    for i, (load, offset, value) in enumerate(checks):
        instructions.append((load, 0, 0, offset))
        instructions.append((0x15, 0, 2 * (len(checks) - i) - 1, value))
    instructions.extend([(0x06, 0, 0, 42), (0x06, 0, 0, 0)])
    code = ctypes.create_string_buffer(b''.join(struct.pack('HBBI', *ins) for ins in instructions))
    sock.setsockopt(socket.SOL_SOCKET, 26, bytes(Program(len(instructions), ctypes.addressof(code))))


def observe(interface, seconds, threshold):
    ports = courier_ports()
    if not ports:
        raise SystemExit('未找到 aacourier 的 UDP 会话')
    last, counts, peak = {}, Counter(), Counter()
    # Linux arm64：SO_TIMESTAMPNS_OLD，两个 native long。
    timestamp = getattr(socket, 'SO_TIMESTAMPNS', 35)
    with socket.socket(socket.AF_PACKET, socket.SOCK_RAW) as sock:
        filter_media(sock)
        sock.bind((interface, 3))  # ETH_P_ALL，收取出站副本
        sock.setsockopt(socket.SOL_SOCKET, timestamp, 1)
        sock.settimeout(0.5)
        until = time.monotonic() + seconds
        print(f'start {time.time():.6f}', flush=True)
        while time.monotonic() < until:
            try:
                header, control, _, address = sock.recvmsg(42, 64)
            except socket.timeout:
                continue
            if address[2] != socket.PACKET_OUTGOING:
                continue
            port = media_port(header, ports)
            if port is None:
                continue
            sec, ns = next(struct.unpack('ll', data) for level, kind, data in control
                           if level == socket.SOL_SOCKET and kind == timestamp)
            now = sec * 1_000_000_000 + ns
            gap = (now - last.get(port, now)) / 1_000_000
            last[port] = now
            counts[port] += 1
            peak[port] = max(peak[port], gap)
            if gap >= threshold:
                print(f'gap {now / 1e9:.6f} {gap:.3f}', flush=True)
        # SOL_PACKET / PACKET_STATISTICS：观测套接字自身丢包会产生假尖峰。
        _, drops = struct.unpack('II', sock.getsockopt(263, 6, 8))
    print(f'end {time.time():.6f} packets={list(counts.values())} '
          f'peak_ms={list(peak.values())} observer_drops={drops}')
    if len(counts) != 1 or drops:
        raise SystemExit('需单一连续媒体流且观测无丢包，请重新采样')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('interface')
    parser.add_argument('--seconds', type=int, choices=range(1, 601), metavar='1..600', default=90)
    parser.add_argument('--threshold-ms', type=float, default=25)
    args = parser.parse_args()
    observe(args.interface, args.seconds, args.threshold_ms)
