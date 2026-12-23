#!/usr/bin/env python3
"""从 video-survey.jsonl 或本次启动的 journalctl 日志提取能力协商结果。"""
import json
import sys


def report(lines):
    results = {}
    for line in lines:
        _, marker, payload = line.partition('[video-survey] ')
        if marker and payload.startswith('hevc-only ['):
            # 同一启动内可能手动重跑；不能把旧轮次的结果补进新一轮。
            results.clear()
        text = (payload if marker else line).strip()
        if not text.startswith('{'):
            continue
        try:
            row = json.loads(text)
        except json.JSONDecodeError:
            if marker or text.startswith('{"case"'):
                raise SystemExit('能力记录不完整，请检查原始日志')
            continue
        if 'case' in row and 'offered' in row:
            results[row['case']] = row
    if not results:
        raise SystemExit('未找到能力对照记录')
    print('组合\tHEVC\tAltScreen\tAVC5.1\t视区\tiAP2\t启用列表')
    for name, row in results.items():
        if 'error' in row:
            print(f"{name}\t未完成：{row['error']}")
            continue
        flags = ['是' if f in row['enabled'] else '否' if f in row['offered'] else '-'
                 for f in ('hevc', 'altScreen', 'h.264Level5.1', 'viewAreas')]
        auth = '已认证' if row.get('iapAuthenticated') else '未确认'
        if 'cards' in row:
            auth = f"格图 {row['cards']}"
        if row.get('earlyClose'):
            auth += '/提前结束'
        print(name, *flags, auth, ','.join(row['enabled']) or '无', sep='\t')
    displays = {}
    for row in results.values():
        if 'displays' in row:
            key = json.dumps(row['displays'], ensure_ascii=False, sort_keys=True)
            displays.setdefault(key, []).append(row['case'])
    for geometry, cases in displays.items():
        print(f"显示配置 ({', '.join(cases)}): {geometry}")
    complete = sum('enabled' in row for row in results.values())
    print(f'完成 {complete}/11 组；- 表示未申请。能力应答不等于视频解码通过。')
    if complete != 11:
        raise SystemExit(1)


if __name__ == '__main__':
    report(sys.stdin)
