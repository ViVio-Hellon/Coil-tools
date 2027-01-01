#!/usr/bin/env python3
"""「試しに起動.bat」入りの一式を作る(GitHub Actions の成果物 CoilPackingTools-trial)

    python tools/make_trial.py --exe src-tauri/target/release/CoilPackingTools.exe --out trial

できるもの: <out>\\試しに起動.bat・<out>\\手順.md・<out>\\機側ツール\\(配布用の一式)・<out>\\中身\\(写しを作る道具と見本データ)・
<out>\\中身一覧.txt(全部のファイルの SHA-256。tools/check_trial.py がこれと突き合わせる)
"""
from __future__ import annotations

import argparse
import hashlib
import shutil
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path[:0] = [str(ROOT), str(ROOT / "tools")]


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--exe", required=True)
    ap.add_argument("--out", required=True)
    args = ap.parse_args(argv)
    import e2e_scenarios
    from modules.packing_pena_label.app.services import dist_folder

    out = Path(args.out).resolve()
    if out.exists() and any(out.iterdir()):
        print(f"{out} はもうあって、中身があります。別の場所を指定してください")
        return 1
    out.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as tmp:
        made = dist_folder.build(Path(tmp).resolve() / "dist", with_settings=False, exe=Path(args.exe).resolve())
        shutil.move(made.tool_dir, out / "機側ツール")
    trial = ROOT / "tools" / "trial"
    shutil.copy2(trial / "試しに起動.bat", out)
    (out / "中身").mkdir()
    shutil.copy2(trial / "trial.py", out / "中身")
    e2e_scenarios.make_sources(out / "中身" / "見本データ")
    # メモ帳でも読めるよう、印(BOM)と CRLF を付ける
    guide = (trial / "手順.md").read_text(encoding="utf-8").replace("{版}", dist_folder.APP_VERSION)
    (out / "手順.md").write_text(guide, encoding="utf-8-sig", newline="\r\n")
    lines = [f"{hashlib.sha256(p.read_bytes()).hexdigest()}  {p.relative_to(out).as_posix()}" for p in sorted(out.rglob("*")) if p.is_file()]
    (out / "中身一覧.txt").write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")
    print("作りました:", out)
    return 0


if __name__ == "__main__":
    sys.exit(main())
