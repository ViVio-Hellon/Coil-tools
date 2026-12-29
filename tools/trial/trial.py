"""「試しに起動.bat」の中身。**設定とデータの写しだけ**を使って、コイル梱包ツールを起動する

- この PC の設定・手元のデータ(%LOCALAPPDATA% の4フォルダ)と、共有の台帳・マスタを
  「試し用データ」フォルダへ**写す**。元のファイルは読むだけで、何も書かない
- 起動したツールの置き場所を、全部「試し用データ」へ向ける。設定に入っていた道(共有フォルダ・
  記録の保存先・ログの出力先など)は写しの設定から外すので、**試しの操作は共有へ届かない**
- 共有に届かず、手元のデータも無い PC では、同梱の見本データを使う
- 2回目からは前の写しをそのまま使う。写し直すときは「試し用データ」フォルダを消してから起動する

標準ライブラリだけで動く。
"""
from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
TOP = HERE.parent
TOOL = TOP / "機側ツール"
TRIAL = TOP / "試し用データ"
SAMPLE = HERE / "見本データ"
DONE = TRIAL / "写しました.txt"
LOCAL_NAMES = ("CoilPackingTools", "PackingDetails", "PackingPenaLabel", "CoilMaterialTool")
#: 写さないもの(その端末の記録・動いている印・翻訳済みの .py)
SKIP = ("logs", "runtime", "pycache", "__pycache__", "*.lock", "*.log", "EBWebView")
WINDOWS = os.name == "nt"

# 写した設定で動く小さな Python。いま使っている置き場所を、ツール自身の決まりで答えさせる(読むだけ)
ASK = r"""
import json, sys
sys.path.insert(0, sys.argv[1]); sys.dont_write_bytecode = True
out = {"lot": [], "konpo": [], "lot2": [], "master": []}
def add(kind, base, paths):
    for p in paths:
        if p: out[kind].append([str(base), str(p)])
def attempt(fn):
    try: fn()
    except Exception as exc: print("置き場所を確かめられません:", exc, file=sys.stderr)
def details():
    from modules.packing_details.meisai import config as c, data_sync as d, shared_settings as s
    found = d.find_sources()
    add("lot", c.lot_db_dir(), [p for t, p in found.items() if t in c.LOT_DB_FILES])
    add("konpo", c.konpo_db_dir(), [p for t, p in found.items() if t not in c.LOT_DB_FILES])
    if c.lot_db_dir2(): add("lot2", c.lot_db_dir2(), [c.lot_db_dir2()])
    add("master", s.shared_dir(), [s.shared_dir()])
def material():
    from modules.packing_material_calculation.coil_tool import config as c
    add("master", c.master_db_dir(), [c.master_db_dir()])
attempt(details); attempt(material)
print("@@" + json.dumps(out))
"""


def say(text: str) -> None:
    print(text, flush=True)


def looks_like_path(value) -> bool:
    return (isinstance(value, str) and "://" not in value
            and bool(re.match(r'^\s*"?([A-Za-z]:[\\/]|\\\\|/|~|\.{1,2}[\\/])', value)
                     or re.search(r"[\\/]", value)))


def drop_paths(data):
    """設定から道を外す(入れ子も)。外した欄は、環境変数で渡す「試し用データ」の中になる。"""
    if isinstance(data, dict):
        return {k: drop_paths(v) for k, v in data.items() if not looks_like_path(v)}
    if isinstance(data, list):
        return [drop_paths(v) for v in data if not looks_like_path(v)]
    return data


def clean_settings(root: Path) -> None:
    for path in root.rglob("*.json"):
        try:
            data = json.loads(path.read_text(encoding="utf-8-sig"))
        except (OSError, ValueError):
            continue
        cleaned = drop_paths(data)
        if cleaned != data:
            path.write_text(json.dumps(cleaned, ensure_ascii=False, indent=2), encoding="utf-8")


def places() -> dict:
    return {k: TRIAL / "共有の写し" / v for k, v in
            (("lot", "台帳"), ("konpo", "梱包課共有"), ("lot2", "台帳2"), ("master", "梱包資材マスタ"))}


def trial_env() -> dict:
    local, at = TRIAL / "手元の写し", places()
    dist = TRIAL / "配布設定"
    env = {k: v for k, v in os.environ.items()
           if not k.startswith(("COIL_", "PACKING_", "PPL_", "PACKAGING_TOOL_"))}
    env.update(
        LOCALAPPDATA=str(local), COIL_PACKING_TOOLS_ROOT=str(TOOL),
        COIL_PACKING_TOOLS_LOCAL_DIR=str(local / "CoilPackingTools"),
        COIL_PACKING_TOOLS_DISTRIBUTION_DIR=str(dist / "common"),
        PACKING_DETAILS_DISTRIBUTION_DIR=str(dist / "packing_details"),
        COIL_TOOL_DISTRIBUTION_DIR=str(dist / "material"),
        PACKING_PENA_DISTRIBUTION_DIR=str(dist / "pena"),
        PACKING_DETAILS_LOT_DB_DIR=str(at["lot"]), PACKING_DETAILS_LOT_DB_DIR_2=str(at["lot2"]),
        PACKING_DETAILS_KONPO_DB_DIR=str(at["konpo"]), PACKING_DETAILS_SHARED_DIR=str(at["master"]),
        COIL_TOOL_LOT_DB_DIR=str(at["lot"]), COIL_TOOL_LOT_DB_DIR_2=str(at["lot2"]),
        COIL_TOOL_KONPO_DB_DIR=str(at["konpo"]), COIL_TOOL_MASTER_DB_DIR=str(at["master"]),
        PPL_AIM_PATH=str(at["master"]), WEBVIEW2_USER_DATA_FOLDER=str(TRIAL / "窓"))
    if not WINDOWS:
        env.update(XDG_DATA_HOME=str(local), XDG_STATE_HOME=str(local))
    for name in ("COIL_PACKING_TOOLS_PYTHON", "COIL_PACKING_TOOLS_QUIET"):
        if os.environ.get(name):
            env[name] = os.environ[name]
    env.setdefault("COIL_PACKING_TOOLS_PYTHON", sys.executable)
    return env


def copy_file(src: Path, dest: Path) -> None:
    dest.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(src, dest)
    say(f"  写しました: {src}")


def ask_places() -> dict:
    """写した設定(道が入ったまま)で、いまの置き場所をツールに答えさせる。"""
    local = TRIAL / "手元の写し"
    env = dict(os.environ, LOCALAPPDATA=str(local), PYTHONIOENCODING="utf-8")
    if not WINDOWS:
        env.update(XDG_DATA_HOME=str(local), XDG_STATE_HOME=str(local))
    env["COIL_PACKING_TOOLS_LOCAL_DIR"] = str(local / "CoilPackingTools")
    try:
        done = subprocess.run([sys.executable, "-c", ASK, str(TOOL)], env=env, capture_output=True,
                              timeout=300, cwd=str(TRIAL))
    except (OSError, subprocess.TimeoutExpired) as exc:
        say(f"  共有の置き場所を確かめられませんでした: {exc}")
        return {}
    for line in done.stdout.decode("utf-8", "replace").splitlines():
        if line.startswith("@@"):
            return json.loads(line[2:])
    return {}


def copy_shared(found: dict) -> None:
    at = places()
    for folder in at.values():
        folder.mkdir(parents=True, exist_ok=True)
    for kind, pairs in found.items():
        for base, path in pairs:
            src, base = Path(path), Path(base)
            try:
                if src.is_file():
                    # 月ごとのフォルダなどは、同じ形で置く
                    rel = src.relative_to(base) if base in src.parents else Path(src.name)
                    copy_file(src, at[kind] / rel)
                elif src.is_dir():
                    names = (("梱包資材マスタ", "梱包明細") if kind == "master" else ("SIKA", "LS4"))
                    for item in sorted(src.iterdir()):
                        if (item.is_file() and item.name.startswith(names)
                                and item.suffix.lower() in (".sqlite3", ".db", ".accdb", ".json")
                                and not (at[kind] / item.name).exists()):
                            copy_file(item, at[kind] / item.name)
            except OSError as exc:
                say(f"  写せませんでした({src}): {exc}")


def prepare() -> None:
    if DONE.is_file():
        say(f"前に写したものを使います: {TRIAL}")
        return
    if TRIAL.exists():
        shutil.rmtree(TRIAL)                       # 途中でやめた写し(この道具が作るフォルダだけ)
    local = TRIAL / "手元の写し"
    local.mkdir(parents=True)
    base = os.environ.get("LOCALAPPDATA" if WINDOWS else "XDG_DATA_HOME") or ""
    say("この PC の設定と手元のデータを写しています…")
    had_local = False
    for name in LOCAL_NAMES:
        src = Path(base) / name if base else None
        if src is not None and src.is_dir():
            shutil.copytree(src, local / name, ignore=shutil.ignore_patterns(*SKIP), dirs_exist_ok=True)
            had_local = True
            say(f"  写しました: {src}")
    say("共有の台帳とマスタを写しています(届かないときは少し時間がかかります)…")
    copy_shared(ask_places())
    clean_settings(local)
    at = places()
    if not had_local and SAMPLE.is_dir():
        for kind, name in (("lot", "lot"), ("konpo", "konpo"), ("master", "master")):
            if not any(at[kind].iterdir()):
                shutil.copytree(SAMPLE / name, at[kind], dirs_exist_ok=True)
                say(f"  見本データを使います: {at[kind].name}")
    DONE.write_text("このフォルダは「試しに起動.bat」が作った写しです。消すと、次の起動で写し直します。\n",
                    encoding="utf-8-sig")


def main() -> int:
    for out in (sys.stdout, sys.stderr):           # この PC の文字コードで出せない字があっても止まらない
        if hasattr(out, "reconfigure"):
            out.reconfigure(errors="replace")
    exe = TOOL / "コイル梱包ツール.exe"
    if os.environ.get("COIL_PACKING_TOOLS_TEST_EXE"):
        exe = Path(os.environ["COIL_PACKING_TOOLS_TEST_EXE"])
    if not exe.is_file():
        say(f"[エラー] {exe} が見つかりません。zip を全部展開してから起動してください。")
        return 1
    args = sys.argv[1:]
    if "--status" in args or "--stop" in args:     # 自動の確認用(写しは作らない)
        # 窓用の exe は、書き先を渡さないと答えの行がどこにも出ない(Windows は黒い窓用にしか引き継がない)
        sys.stdout.flush()
        return subprocess.run([str(exe), *args], env=trial_env(), cwd=str(TOP), stdin=subprocess.DEVNULL,
                              stdout=sys.stdout, stderr=sys.stderr).returncode
    prepare()
    env = trial_env()
    subprocess.Popen([str(exe), *args], env=env, cwd=str(TRIAL), close_fds=True,
                     stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    say("起動しました。この窓は閉じます。")
    return 0


if __name__ == "__main__":
    sys.exit(main())
