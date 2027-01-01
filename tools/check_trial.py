#!/usr/bin/env python3
"""現場で試す一式(tools/make_trial.py)の中身が欠けていないかを確かめる。欠け・違い・余計な物があれば 1 で終わる

    python tools/check_trial.py <一式のフォルダ>

1. 中身一覧.txt の全部のファイルがあり、中身が同じで、一覧に無いファイルが無い(zip から取り出したあとの欠けが分かる)
2. リポジトリにある「配るもの」が1つ残らず入っている(一覧を作る前に欠けていても分かる)
3. Python の部品(*.py など)が1つも入っていない
4. 入口の exe・起動の bat・手順.md・見本データが、空でなくある
"""
from __future__ import annotations

import hashlib
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
LIST = "中身一覧.txt"
TOOL = "機側ツール"
EXE = f"{TOOL}/コイル梱包ツール.exe"
#: 配るもの。exe の側の一覧(src-tauri/core/src/dist_folder.rs)とは別に、ここでも持つ(片方の書き忘れが分かる)
PARTS = ("README.md", "Start.vbs", "start.bat", "stop.bat", "launcher_check.bat", "launcher_stop.bat", "modules", "config", "templates", "static", "docs", "scripts")
#: その中にあっても配らないもの
NOT_SENT = ("tests", "tools")


def problems(top: Path) -> list:
    out = []
    there = {p.relative_to(top).as_posix(): p for p in top.rglob("*") if p.is_file()}
    if LIST not in there:
        return [f"{LIST} がありません"]
    listed = dict(reversed(line.split("  ", 1)) for line in there[LIST].read_text(encoding="utf-8").splitlines() if line)
    for name, digest in listed.items():
        if name not in there:
            out.append(f"欠けています: {name}")
        elif hashlib.sha256(there[name].read_bytes()).hexdigest() != digest:
            out.append(f"中身が違います: {name}")
    out += [f"一覧に無いファイルがあります: {name}" for name in sorted(set(there) - set(listed) - {LIST})]

    tracked = subprocess.run(["git", "-c", "core.quotepath=off", "ls-files", "-z"], cwd=ROOT, capture_output=True, check=True)
    for name in filter(None, tracked.stdout.decode("utf-8").split("\0")):
        parts = name.split("/")
        if parts[0] in PARTS and not set(parts) & set(NOT_SENT) and not name.endswith(".py") and f"{TOOL}/{name}" not in there:
            out.append(f"配るはずのファイルがありません: {name}")
    out += [f"Python の部品が入っています: {n}" for n in sorted(there) if n.endswith((".py", ".pyc", ".pyd", "python.exe")) or "__pycache__" in n]
    for name in (EXE, "試しに起動.bat", "手順.md"):
        if name not in there or not there[name].stat().st_size:
            out.append(f"ありません(または空): {name}")
    exe = there.get(EXE)
    if exe and sys.platform == "win32" and (exe.read_bytes()[:2] != b"MZ" or exe.stat().st_size < 1_000_000):
        out.append("入口の exe が Windows の実行ファイルではありません")
    for kind in ("lot", "konpo", "master"):
        if not any(n.startswith(f"中身/見本データ/{kind}/") and p.stat().st_size for n, p in there.items()):
            out.append(f"見本データがありません: {kind}")
    if not out:
        print(f"OK  {len(listed)} 個のファイルが全部あります: {top}")
    return out


if __name__ == "__main__":
    found = problems(Path(sys.argv[1]).resolve())
    for why in found:
        print("NG ", why)
    sys.exit(1 if found else 0)
