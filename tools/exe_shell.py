"""通し試験から外枠(coil-headless)を起こす・止める

`coil-headless` は `コイル梱包ツール.exe` と同じ中身で、窓だけを持たないもの(Linux の通し試験用。
配らない)。ランチャー管理下(`--launcher-protocol 1`)で起こし、標準出力の通知を読む。

    cd src-tauri && cargo build -p coil-core        # 先に作っておく
"""
from __future__ import annotations

import json
import os
import re
import subprocess
import threading
import time
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def find(env=None) -> str:
    given = (env or {}).get("COIL_PACKING_TOOLS_TEST_EXE") or os.environ.get("COIL_PACKING_TOOLS_TEST_EXE")
    names = [Path(given)] if given else [
        ROOT / "src-tauri" / "target" / kind / f"coil-headless{ext}"
        for kind in ("debug", "release") for ext in ("", ".exe")]
    found = [p for p in names if p.is_file()]
    if not found:
        raise SystemExit("coil-headless がありません。先に cd src-tauri && cargo build -p coil-core を流してください")
    return str(max(found, key=lambda p: p.stat().st_mtime))


class Running:
    """起こした外枠1つ。`events` は標準出力の通知。"""

    def __init__(self, env: dict, cwd, args=("--browser", "--launcher-protocol", "1")) -> None:
        self.env = env
        self.cwd = str(cwd)
        self.events: list = []
        self.proc = subprocess.Popen([find(env), *args], cwd=self.cwd, env=env, stdin=subprocess.DEVNULL,
                                     stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        self._reader = threading.Thread(target=self._read, daemon=True)
        self._reader.start()

    def _read(self) -> None:
        for raw in self.proc.stdout:
            line = raw.decode("utf-8", "replace").strip()
            if line:
                try:
                    self.events.append(json.loads(line))
                except ValueError:
                    self.events.append({"event": "契約外の行", "line": line})

    def first(self, *names) -> dict:
        return next((e for e in list(self.events) if e.get("event") in names), {})

    def wait_for(self, *names, timeout: float = 180) -> dict:
        """その通知が来るまで。来る前に終わった・時間切れなら空。"""
        end = time.monotonic() + timeout
        while time.monotonic() < end:
            got = self.first(*names)
            if got:
                return got
            if self.proc.poll() is not None:
                self._reader.join(3)
                return self.first(*names)
            time.sleep(0.1)
        return {}

    @property
    def url(self) -> str:
        return str(self.first("ready").get("url", ""))


def call(env: dict, cwd, *args, timeout: float = 60) -> tuple:
    """`--status` `--stop` など。(終了コード, 出力)"""
    p = subprocess.run([find(env), *args], cwd=str(cwd), env=env, stdin=subprocess.DEVNULL,
                       capture_output=True, timeout=timeout)
    return p.returncode, p.stdout.decode("utf-8", "replace").strip()


def page_token(base: str) -> str:
    """統合画面に埋めてある起動トークン(画面の JS と同じ所から読む)。"""
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    with opener.open(base.rstrip("/") + "/", timeout=10) as r:
        found = re.search(r'token:\s*"([^"]+)"', r.read().decode("utf-8"))
    return found.group(1) if found else ""
