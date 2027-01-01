#!/usr/bin/env python3
"""「試しに起動.bat」入りの一式を作る(GitHub Actions の成果物 CoilPackingTools-rust-only)

    python tools/make_trial.py --exe src-tauri/target/release/CoilPackingTools.exe --out trial

できるもの: <out>\\試しに起動.bat・<out>\\手順.md・<out>\\機側ツール\\(配布用の一式)・<out>\\中身\\(見本データ)・
<out>\\中身一覧.txt(全部のファイルの SHA-256。tools/check_trial.py がこれと突き合わせる)
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "tools"))


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--exe", required=True)
    ap.add_argument("--out", required=True)
    args = ap.parse_args(argv)
    import e2e_scenarios
    import exe_shell

    out = Path(args.out).resolve()
    if out.exists() and any(out.iterdir()):
        print(f"{out} はもうあって、中身があります。別の場所を指定してください")
        return 1
    out.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as tmp:
        # 配る形は exe 自身が作る(ペナラベルの設定画面の「配布用フォルダを作る」と同じ処理)
        made = Path(tmp).resolve() / "dist"
        subprocess.run([args.exe if os.name == "nt" else exe_shell.find(), "--make-dist", "--no-settings", "--out", str(made), "--exe", str(Path(args.exe).resolve())],
                       env=dict(os.environ, COIL_PACKING_TOOLS_ROOT=str(ROOT)), check=True)
        shutil.move(made / "機側ツール", out / "機側ツール")
    trial = ROOT / "tools" / "trial"
    shutil.copy2(trial / "試しに起動.bat", out)
    (out / "中身").mkdir()
    e2e_scenarios.make_sources(out / "中身" / "見本データ")
    # メモ帳でも読めるよう、印(BOM)と CRLF を付ける
    guide = (trial / "手順.md").read_text(encoding="utf-8").replace("{版}", json.loads((ROOT / "config" / "app.json").read_text(encoding="utf-8"))["version"])
    (out / "手順.md").write_text(guide, encoding="utf-8-sig", newline="\r\n")
    lines = [f"{hashlib.sha256(p.read_bytes()).hexdigest()}  {p.relative_to(out).as_posix()}" for p in sorted(out.rglob("*")) if p.is_file()]
    (out / "中身一覧.txt").write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")
    print("作りました:", out)
    return 0


if __name__ == "__main__":
    sys.exit(main())
