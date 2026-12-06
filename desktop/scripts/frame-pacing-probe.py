#!/usr/bin/env python3
"""GPUI/Wayland 帧节奏探针（零改码、零重建，直接量官方二进制）。

原理：libwayland 与 wayland-rs 都尊重 `WAYLAND_DEBUG=1`，会把每个协议消息
以带时间戳的行打到 stderr：

    [HH:MM:SS.micro] ...  -> wl_surface#31.commit()          (libwayland/sys)
    [  123.456][rs] -> wl_surface@31.commit()                (wayland-rs/rs)

一次 `wl_surface.commit` 就是一次真正提交给合成器的呈现；回包
`wl_callback.done` 是合成器发放的下一帧节拍。逐行解析即可得到：

  * presents/s          —— 真实出帧率（不是应用自报，“帧”= 提交给 KWin 的 buffer）
  * commit 间隔分布      —— 帧周期 p50/p95 与模态值，暴露 4.17/8.33/16.67ms 台阶
  * 合成器回调节奏       —— 区分“应用自己慢”与“合成器不给帧”
  * 主线程 CPU/帧        —— 直接换算每帧主线程成本（ms CPU/frame）

用法（在图形会话里执行；同会话需要 XDG_RUNTIME_DIR / WAYLAND_DISPLAY）：

  # 1. 基线：真实数据根、最大化窗口
  ./frame-pacing-probe.py --seconds 12 --label baseline -- qaqh-gpui

  # 2. 空数据根（启动/连接页，用来隔离“内容成本”）
  QAQH_DATA_DIR=/tmp/qaqh-empty ./frame-pacing-probe.py --label empty -- qaqh-gpui

  # 3. 加压对照：把应用和忙循环钉在同一颗核上，观察帧率如何塌陷
  taskset -c 6 sh -c 'while :; do :; done' & HOG=$!
  taskset -c 6 ./frame-pacing-probe.py --label contended -- taskset -c 6 qaqh-gpui
  kill $HOG

注意：`WAYLAND_DEBUG=1` 会给每个协议消息加一次取时+格式化，实测约 20 行/帧、
<1% 单核，可忽略；但如需绝对干净的数字，可用 `--seconds` 短跑并对比两次。
"""

import argparse
import collections
import os
import re
import signal
import subprocess
import sys
import threading
import time

TS_SYS = re.compile(r"^\[(\d+):(\d+):(\d+)\.(\d+)\]")
TS_RS = re.compile(r"^\[\s*(\d+)\.(\d{3})\]\[rs\]")
SEND = re.compile(r"-> (\w+)[#@](\d+)\.(\w+)\(")
# libwayland 的回包行没有 `<-` 前缀（`wl_callback#72.done(697961)`），
# wayland-rs 才带 `<-`；两边都按消息名匹配即可（done 是事件，客户端不会发送它）。
RECV = re.compile(r"(?:<- )?(\w+)[#@](\d+)\.(\w+)\(")
# `-> wl_surface#31.frame(new id wl_callback#83)`：记下该 surface 申请的回调对象，
# 之后只统计这些对象的 done，避免把 Mesa WSI 自己的回调算进来。
NEW_CALLBACK = re.compile(r"new id wl_callback[#@](\d+)")


def read_trace(path):
    """-> {surface_id: [t, ...]}, {surface_id: [callback_id, ...]}, [(callback_id, t)]"""
    commits = collections.defaultdict(list)
    frames = collections.defaultdict(list)
    dones = []
    for line in open(path, errors="replace"):
        m = TS_SYS.match(line)
        if m:
            t = (int(m.group(1)) * 3600 + int(m.group(2)) * 60
                 + int(m.group(3)) + int(m.group(4)) / 1e6)
        else:
            m = TS_RS.match(line)
            if not m:
                continue
            t = int(m.group(1)) + int(m.group(2)) / 1000.0
        m = SEND.search(line)
        if m:
            iface, oid, msg = m.group(1), m.group(2), m.group(3)
            if iface == "wl_surface" and msg == "commit":
                commits[oid].append(t)
            elif iface == "wl_surface" and msg == "frame":
                new_cb = NEW_CALLBACK.search(line)
                if new_cb:
                    frames[oid].append(new_cb.group(1))
            continue
        m = RECV.search(line)
        if m and m.group(1) == "wl_callback" and m.group(3) == "done":
            dones.append((m.group(2), t))
    return commits, frames, dones


def main_thread_ticks(pid):
    try:
        with open(f"/proc/{pid}/task/{pid}/stat") as f:
            fields = f.read().rsplit(")", 1)[1].split()
        return int(fields[11]) + int(fields[12])  # utime + stime
    except (OSError, IndexError):
        return None


def interval_stats(ts):
    iv = sorted((b - a) * 1000.0 for a, b in zip(ts, ts[1:]))
    if len(iv) < 2:
        return None
    n = len(iv)
    pick = lambda q: iv[min(n - 1, int(q * n))]
    return {
        "n": n,
        "mean": sum(iv) / n,
        "p50": pick(0.5),
        "p95": pick(0.95),
        "max": iv[-1],
        "modal": collections.Counter(round(x) for x in iv).most_common(4),
    }


def main():
    ap = argparse.ArgumentParser(
        description="Measure a Wayland client's real present rate and per-frame CPU.",
        formatter_class=argparse.RawDescriptionHelpFormatter,
        epilog=__doc__,
    )
    ap.add_argument("--seconds", type=float, default=10.0, help="measurement window")
    ap.add_argument("--out", default=None, help="trace file (default: mktemp)")
    ap.add_argument("--label", default="run", help="label printed in the summary")
    ap.add_argument("cmd", nargs=argparse.REMAINDER, help="command to launch (after --)")
    args = ap.parse_args()
    cmd = args.cmd[1:] if args.cmd[:1] == ["--"] else args.cmd
    if not cmd:
        ap.error("need a command to launch, e.g. -- qaqh-gpui")

    out = args.out or f"/tmp/wl-frame-{os.getpid()}.log"
    env = dict(os.environ, WAYLAND_DEBUG="1")
    log = open(out, "w", buffering=1)
    started = time.monotonic()
    proc = subprocess.Popen(cmd, env=env, stdout=log, stderr=subprocess.STDOUT,
                            start_new_session=True)

    samples, stop = [], threading.Event()

    def sample():
        while not stop.is_set():
            ticks = main_thread_ticks(proc.pid)
            if ticks is not None:
                samples.append(ticks)
            stop.wait(0.25)

    sampler = threading.Thread(target=sample, daemon=True)
    sampler.start()
    try:
        proc.wait(timeout=args.seconds)
    except subprocess.TimeoutExpired:
        os.killpg(proc.pid, signal.SIGTERM)
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            os.killpg(proc.pid, signal.SIGKILL)
            proc.wait()
    stop.set()
    sampler.join(timeout=1)
    elapsed = time.monotonic() - started
    log.close()

    commits, frames, dones = read_trace(out)
    if not commits:
        print(f"[{args.label}] no wl_surface.commit found in {out}", file=sys.stderr)
        print("  (client did not talk Wayland, or exited before the first frame)",
              file=sys.stderr)
        return 1

    oid, ts = max(commits.items(), key=lambda kv: len(kv[1]))
    window_cbs = set(frames.get(oid, []))
    window_dones = [t for cb, t in dones if cb in window_cbs]
    span = ts[-1] - ts[0]
    print(f"[{args.label}] window surface wl_surface#{oid}: "
          f"{len(ts)} commits / {span:.2f}s => {len(ts) / span:.1f} presents/s "
          f"({len(frames.get(oid, []))} frame callbacks armed)")

    st = interval_stats(ts)
    if st:
        modal = ", ".join(f"{k}ms×{v}" for k, v in st["modal"])
        print(f"  frame period: p50={st['p50']:.2f}ms p95={st['p95']:.2f}ms "
              f"mean={st['mean']:.2f}ms max={st['max']:.1f}ms | modal {modal}")
        print(f"  implied rates: p50≈{1000 / st['p50']:.0f}fps on 240Hz "
              f"(budget 4.17ms) / 60Hz (budget 16.67ms)")

    if len(window_dones) > 1:
        dst = interval_stats(window_dones)
        dspan = window_dones[-1] - window_dones[0]
        if dst:
            print(f"  compositor callbacks for this surface: {len(window_dones)} / "
                  f"{dspan:.2f}s => {len(window_dones) / dspan:.1f}/s, "
                  f"p50 gap={dst['p50']:.2f}ms")

    if len(samples) >= 2:
        cpu_s = (samples[-1] - samples[0]) / os.sysconf("SC_CLK_TCK")
        print(f"  main thread: {cpu_s:.2f}s CPU / {elapsed:.2f}s wall "
              f"({100 * cpu_s / elapsed:.0f}% of one core) "
              f"=> {1000 * cpu_s / len(ts):.2f} ms CPU/frame")
    return 0


if __name__ == "__main__":
    sys.exit(main())
