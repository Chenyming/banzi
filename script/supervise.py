#!/usr/bin/env python3
"""launchd 用的重启上限及 systemd 故障通知入口;Python 3.11+。"""
import argparse
import collections
import os
from pathlib import Path
import signal
import subprocess
import time
import tomllib
import urllib.request


def notify(config_dir):
    """URL 只读配置,不写日志;没有配置时只打印本机诊断。"""
    print("banzi 连续退出,已停止自动重启,请检查 daemon 日志。", flush=True)
    path = Path(config_dir).expanduser() / "config.toml"
    try:
        with path.open("rb") as file:
            url = tomllib.load(file).get("notify", {}).get("ntfy_url")
        if url:
            req = urllib.request.Request(url, data="banzi 连续退出,已停止自动重启。".encode(), headers={"Title": "banzi"}, method="POST")
            with urllib.request.urlopen(req, timeout=10) as response:
                response.read(1024)
    except Exception as error:
        print(f"故障通知未送达:{type(error).__name__}", flush=True)


def supervise(command, config_dir):
    crashes = collections.deque()
    child = None
    stopping = False

    def stop(signum, _frame):
        nonlocal stopping
        stopping = True
        if child and child.poll() is None:
            child.send_signal(signum)

    signal.signal(signal.SIGTERM, stop)
    signal.signal(signal.SIGINT, stop)
    while not stopping:
        started = time.monotonic()
        try:
            child = subprocess.Popen(command)
            code = child.wait()
        except OSError:
            code = 127
        if stopping:
            return 0
        now = time.monotonic()
        # 正常 restart 退出也重启;过快循环同样受上限保护。
        if code != 0 or now - started < 2:
            crashes.append(now)
        while crashes and now - crashes[0] > 300:
            crashes.popleft()
        if len(crashes) >= 3:
            notify(config_dir)
            return 1  # launchd 的 SuccessfulExit=true 不再拉起它。
        time.sleep(2)
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--config-dir", default=os.environ.get("BANZI_CONFIG_DIR", "~/.config/banzi"))
    parser.add_argument("--notify-only", action="store_true")
    parser.add_argument("command", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    if args.notify_only:
        notify(args.config_dir)
        return 0
    command = args.command[1:] if args.command[:1] == ["--"] else args.command
    if not command:
        parser.error("需要 -- 后的 daemon 命令")
    return supervise(command, args.config_dir)


if __name__ == "__main__":
    raise SystemExit(main())
