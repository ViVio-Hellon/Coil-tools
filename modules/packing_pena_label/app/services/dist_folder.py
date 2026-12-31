# -*- coding: utf-8 -*-
r"""配布用フォルダを作る（``ViVio-Hellon/python-web-tools`` の ``scripts/make_dist.py`` の移植）

【統合版】配るのは**統合アプリのフォルダ一式**（3機能ぶん）。``ROOT`` は統合アプリの
根で、``INCLUDE`` は統合アプリの起動ファイル・共通基盤・3機能（``modules``）。
機能ごとの ``tests`` / ``tools`` や、手元DBの写し（``*.db`` ``*.sqlite3``）は
どの階層にあっても写さない（``EXCLUDE_NAMES``）。

【なぜ要るのか】
配るときに手でフォルダをコピーすると、**配ってはいけないもの**が紛れる。

    tests\ / tools\ / .git\ / __pycache__ … 開発にしか使わない
    *.sqlite3                             … 資材マスタの写しなど。班員名簿・
                                            取引先名が入っていることがあり、
                                            古い写しを配ると古いマスタで計算する
    runtime\instance.lock / instance.json … 起動中の印（配ると起動を誤判定する）
    *.log / logs\                         … その端末の記録

ここは **配るものだけ** を新しいフォルダへ写す。設定も一緒に配りたいときは、
先に各機能の設定画面の「配布設定」で書き出しておく（アプリの直下の
``配布設定\<機能>\``。配った先が起動時に読み込む）。

【統合版: 配布設定は3機能ぶんまとめて】
梱包明細・ペナラベル・資材計算の配布設定を、書き出してあるものは全部入れる。
共通（ログの出力先・残す日数。上の帯の「ログ」から書き出す ``配布設定\common\``）も
書き出してあれば入れる（統合 1.0.14）。
入れないと決めたとき（``with_settings=False``）は**どれも入れない**。
値は機能ごとに分けたまま（``配布設定\packing_details\`` など。
``common/dist_settings.py``）。機能のフォルダの中に古い置き場所の
``配布設定\`` が残っていても、それは写さない（入れる・入れないの選択が
効かなくなるため）。

python-web-tools との違い
    * 端末ごとの設定・作業状態は ``%LOCALAPPDATA%\PackingPenaLabel`` にあり、
      アプリのフォルダには無い。そのため ``data\``（同梱のマスタ・台紙定義）は
      **配ってよい**。入れ替えるときに古いフォルダから写すものも無い。
    * ``runtime\`` は同梱の Python（あれば一緒に配る）。
    * 作り直し（force）で消すのは、**前にこの仕組みで作ったフォルダだけ**
      （``配布メモ.txt`` があるもの）。打ち間違えた場所を消さないため。
"""

from __future__ import annotations

import datetime as dt
import fnmatch
import importlib
import json
import logging
import os
import shutil
from dataclasses import dataclass, field
from pathlib import Path
from typing import List, Optional, Tuple

from ..config import APP_BUILD, ROOT_DIR, code_stamp
from common import app_config as _integrated
from common import dist_settings as _dist_settings
from common import versions as _versions

log = logging.getLogger(__name__)

#: 統合アプリの根（``modules/packing_pena_label`` の2つ上）
ROOT = Path(ROOT_DIR).parent.parent

#: 配るものの名前（統合アプリのもの）
APP_ID = _integrated.load()["app_id"]
APP_NAME = _integrated.display_name()
APP_VERSION = _integrated.version()

#: 直下で **配るもの**（統合アプリの起動ファイル・共通基盤・3機能）
INCLUDE: Tuple[str, ...] = (
    "README.md", "requirements.txt",
    "Start.vbs", "start.bat", "stop.bat",
    # ランチャーの起動確認・終了の入口(連携契約 v1 §8。統合 1.3.0)
    "launcher_check.bat", "launcher_stop.bat",
    "start_app.py", "run.py", "app.py", "server.py", "boot_server.py",
    "launch_guard.py", "process_manager.py",
    # exe が子として起動する Python の入口(窓もブラウザ版も。統合 1.1.0)
    "bridge.py",
    "common", "modules", "config", "templates", "static", "docs", "scripts",
)

#: 入口の exe(窓もブラウザ版も。**必ず入れる**。統合 1.3.0)。GitHub Actions(Windows)が作る ``CoilPackingTools.exe`` を、
#: 配るときはこの名前でフォルダの直下に置く(押す物が分かる名前にする)。
#: 外枠のソース(``src-tauri``)と作る仕組み(``.github``)は配らない
EXE_NAME = "コイル梱包ツール.exe"
#: exe を探す場所(先に見つかったもの)。``exe=`` で指定もできる
EXE_CANDIDATES: Tuple[str, ...] = (
    "CoilPackingTools.exe",
    "src-tauri/target/release/CoilPackingTools.exe",
    EXE_NAME,           # 配った先のフォルダから作り直すとき
)

#: あれば配るもの（無くても作れる）
OPTIONAL: Tuple[str, ...] = (
    "runtime",          # 同梱の Python（runtime\python.exe / pythonw.exe）
)

#: 中にあっても写さないもの（名前で見る。フォルダならその下ごと）
EXCLUDE_NAMES: Tuple[str, ...] = (
    "__pycache__", "*.pyc", "*.pyo", ".pytest_cache", ".coverage", ".coverage.*",
    "htmlcov", "*.tmp", "*.bak", "*.bak-*", ".DS_Store", "Thumbs.db", "desktop.ini",
    "*.sqlite3", "*.sqlite3-wal", "*.sqlite3-shm", "*.sqlite3-journal",
    "*.log", "*.log.*", "logs",
    "instance.lock", "instance.json", "*.lock",
    "local.json",       # 端末の上書き設定（本来 %LOCALAPPDATA% にある）
    # 統合版: 機能ごとの試験・開発用ツール・手元DBの写しは、どの階層にあっても写さない
    "tests", "tools", "*.db", "*.db-wal", "*.db-shm", "user_config.json",
)

#: 配布設定のフォルダ（``common/dist_settings.py`` の決まり。中は機能ごと）。
#: **INCLUDE には入れない** ── 入れるかどうかは with_settings で決める
SETTINGS = _dist_settings.ROOT_NAME

#: できたフォルダに **入っていてはいけない** もの（最後に確かめる）
FORBIDDEN: Tuple[str, ...] = ("tests", "tools", ".git", "config/local.json",
                               "src-tauri", ".github")

MEMO_NAME = "配布メモ.txt"


class BuildRefused(Exception):
    """作るのを断った（理由の文つき）。"""


@dataclass
class BuildResult:
    out: str
    lines: List[str] = field(default_factory=list)
    files: int = 0
    with_settings: bool = False
    zip_path: str = ""
    #: 一式を入れた中のフォルダ(``<out>\\機側ツール``。統合 1.2.66)
    tool_dir: str = ""

    def to_dict(self) -> dict:
        return {"out": self.out, "tool_dir": self.tool_dir, "lines": list(self.lines), "files": self.files,
                "withSettings": self.with_settings, "zipPath": self.zip_path}


#: 配布用フォルダの名前の頭(統合 1.2.48・現場の指定。機側(ラインの PC)に配る統合ツール)
DIST_PREFIX = "機側用統合"
#: 一式を入れる中のフォルダの名前(統合 1.2.66・現場の指定)。**版を入れない**。版は親の ``機側用統合_VER<版>`` に入れる。
#: 配った先では、この「機側ツール」をそのまま決まった場所に置く・上書きする(業務ツール統合ランチャー 1.8.9: フォルダ名に版を付けない)
TOOL_DIR = "機側ツール"


def dist_name(version: str = "") -> str:
    """配布用フォルダの名前: ``機側用統合_VER1.2.48``(版は統合ツールの版)。"""
    return "%s_VER%s" % (DIST_PREFIX, version or APP_VERSION)


def default_out() -> Path:
    """既定の置き場所: アプリの隣に ``機側用統合_VER<統合ツールの版>``(以前は ``nlm.coil-packing-tools_v版``)。

    **作るための入れ物の名前**。配った先では、この名前のまま置かずに、決まったフォルダ(名前に版を付けない)へ
    中身を上書きする(業務ツール統合ランチャー 1.8.9。配布メモに書く)。
    """
    return ROOT.parent / dist_name()


def _excluded(name: str) -> bool:
    return any(fnmatch.fnmatch(name, pattern) for pattern in EXCLUDE_NAMES)


def _ignore(directory: str, names: List[str]) -> set:
    return {n for n in names if _excluded(n)}


def _stray_settings(name: str) -> bool:
    """配るものの中に紛れた配布設定（古い置き場所・書き出しの途中）。"""
    return name == SETTINGS or name.startswith(SETTINGS + ".")


def _ignore_app(directory: str, names: List[str]) -> set:
    """アプリ本体を写すとき。配布設定は **選んだときだけ、決まった場所へ** 入れるので、
    機能のフォルダの中に残っている ``配布設定\\`` は写さない。"""
    return {n for n in names if _excluded(n) or _stray_settings(n)}


def _inside(path: Path, parent: Path) -> bool:
    try:
        path.resolve().relative_to(parent.resolve())
    except ValueError:
        return False
    return True


def _label_of(module, key: str) -> str:
    """設定の項目の呼び名（機能ごとの一覧から）。"""
    item_label = getattr(module, "item_label", None)
    if callable(item_label):
        return item_label(key)
    return (getattr(module, "ITEM_LABELS", None) or {}).get(key, key)


def _settings_lines(folder: Path, module=None) -> List[str]:
    """配布設定の中身を、メモと画面に出す形で。"""
    if module is None:
        from . import distribution as module
    path = folder / module.SETTINGS_NAME
    if not path.is_file():
        return ["  （設定.json がありません）"]
    try:
        data = json.loads(path.read_text(encoding="utf-8-sig"))
    except (OSError, ValueError) as exc:
        return ["  （読めませんでした: %s）" % exc]
    lines = []
    for key, value in (data.get("settings") or {}).items():
        shown = ("する" if value else "しない") if isinstance(value, bool) else value
        lines.append("  %s: %s" % (_label_of(module, key), shown))
    if data.get("created_at"):
        lines.append("  （作成 %s / %s）" % (data.get("created_at"),
                                            data.get("created_on", "")))
    return lines or ["  （中身がありません）"]


def _settings_sources(src_root: Path, root: Optional[Path]) -> list:
    """配布設定のうち、書き出してあるもの: ``[(機能, 呼び名, 置き場所, モジュール)]``。

    3機能と、共通（ログの出力先・残す日数。統合 1.0.14）。
    読むのは **各機能が書き出した場所そのもの**（各機能の ``distribution.DIR``）。
    名前で探すと、置き場所を変えている場合に「書き出したのに入らない」になる。
    ``root`` を渡したとき（試験・写しから作るとき）は、その下の決まった場所。
    """
    found = []
    for key, label, modname in _dist_settings.ALL:
        module = importlib.import_module(modname)
        src = Path(module.DIR) if root is None else src_root / SETTINGS / key
        if src.is_dir() and (src / module.SETTINGS_NAME).is_file():
            found.append((key, label, src, module))
    return found


def find_exe(src_root: Optional[Path] = None) -> Optional[Path]:
    """入口の exe(``EXE_CANDIDATES`` の先に見つかったもの)。無ければ None。"""
    base = Path(src_root or ROOT)
    for name in EXE_CANDIDATES:
        path = base / name
        if path.is_file():
            return path
    return None


def build(out: Optional[Path] = None, *, with_settings: bool = True,
          force: bool = False, make_zip: bool = False,
          root: Optional[Path] = None, exe: Optional[Path] = None) -> BuildResult:
    """配布用フォルダを作る。断るときは ``BuildRefused``（理由の文つき）。

    ``exe`` は入口の exe(省けば ``find_exe``)。**無ければ断る**(Start.vbs も stop.bat も
    exe を呼ぶだけになったので、無いと何も起動できない。統合 1.3.0)。
    """
    src_root = (root or ROOT).resolve()
    if exe is not None and not Path(exe).is_file():
        raise BuildRefused("指定された exe がありません: %s" % exe)
    out = Path(out) if out else default_out()
    if not out.is_absolute():
        raise BuildRefused("作る場所はフルパスで指定してください: %s" % out)
    out = out.resolve()
    if _inside(out, src_root) or _inside(src_root, out):
        raise BuildRefused("アプリのフォルダの中（またはその上）には作れません: %s\n"
                           "（次に作るとき、前に作ったものまで写してしまいます）" % out)
    if out.exists() and not out.is_dir():
        raise BuildRefused("同じ名前のファイルがあります: %s" % out)
    if out.exists() and any(out.iterdir()):
        if not force:
            raise BuildRefused("%s はもうあって、中身があります。\n"
                               "別の場所を指定するか、作り直してください。" % out)
        # 打ち間違えた場所を消さない: 前にここで作ったフォルダだけ消す
        if not (out / MEMO_NAME).is_file():
            raise BuildRefused("%s は配布用フォルダではない（%s がない）ので、"
                               "消して作り直すことはしません。別の場所を指定してください。"
                               % (out, MEMO_NAME))
        shutil.rmtree(out)
    out.mkdir(parents=True, exist_ok=True)
    parent = out
    # 一式は中の「機側ツール」へ(統合 1.2.66)。配布メモは親に置く(置き方の説明。一式には混ぜない)
    out = parent / TOOL_DIR
    out.mkdir()

    try:
        missing = []
        for name in INCLUDE + OPTIONAL:
            src = src_root / name
            if not src.exists():
                if name not in OPTIONAL:
                    missing.append(name)
                continue
            if src.is_dir():
                shutil.copytree(str(src), str(out / name), ignore=_ignore_app,
                                dirs_exist_ok=True)
            else:
                shutil.copy2(str(src), str(out / name))
        if missing:
            raise BuildRefused("配るはずのファイルがありません: " + ", ".join(missing))

        lines = ["配布用フォルダを作りました: %s" % parent,
                 "一式は中の「%s」フォルダです（フォルダ名に版は入れていません）" % TOOL_DIR,
                 # 統合ツールの版と3機能の版(分けて持つ。common/versions.py)
                 "版: %s" % _versions.describe(),
                 "   （ペナラベルの中身の指紋 %s / %s）" % (code_stamp(), APP_BUILD)]
        if (out / "runtime").is_dir():
            lines.append("同梱の Python（runtime フォルダ）を入れました。")
        else:
            lines.append("同梱の Python（runtime フォルダ）はありません。"
                         "配った先に Python が要ります。")

        exe = Path(exe) if exe is not None else find_exe(src_root)
        if exe is None:
            raise BuildRefused("入口の exe がありません。GitHub Actions の「デスクトップ版(Windows)」で"
                               "作った CoilPackingTools.exe を、アプリのフォルダの直下に置いてから"
                               "作り直してください（Start.vbs も stop.bat もこの exe を呼びます）。")
        shutil.copy2(str(exe), str(out / EXE_NAME))
        lines.append("exe を入れました: %s（元: %s）" % (EXE_NAME, exe))

        # 配布設定: 入れる/入れないをはっきり決める。**3機能ぶん（と共通）まとめて**。
        # 配った先では各機能が 配布設定\<機能>\ を読むので、入れる先は決まった名前。
        found = _settings_sources(src_root, root)
        included = False
        if with_settings and found:
            lines.append("%s フォルダを入れました（配った先が起動時に読み込みます）:"
                         % SETTINGS)
            for key, label, src, module in found:
                dest = out / SETTINGS / key
                shutil.copytree(str(src), str(dest), ignore=_ignore)
                lines.append("  [%s] %s\\%s" % (label, SETTINGS, key))
                lines += ["  " + ln for ln in _settings_lines(dest, module)]
            have = {key for key, _, _, _ in found}
            rest = [label for key, label, _ in _dist_settings.MODULES if key not in have]
            if rest:
                lines.append("  書き出していない機能: %s（配った先で 1 台ずつ設定します）"
                             % "・".join(rest))
            included = True
        else:
            lines.append("配布設定は入れていません。配った先で 1 台ずつ"
                         "各機能の設定画面から設定してください。")
            if with_settings:
                lines.append("  （各機能の設定画面の「配布設定」で書き出すと、次からは一緒に配れます）")

        # 入っていてはいけないものが無いか、最後に確かめる
        leaked = [p for p in FORBIDDEN if (out / p).exists()]
        leaked += [str(p.relative_to(out)) for p in out.rglob("*") if _excluded(p.name)]
        # 配布設定は決まった場所（直下の 配布設定\）だけ。選ばなければそれも無い
        leaked += [str(p.relative_to(out)) for p in out.rglob("*")
                   if _stray_settings(p.name) and p != out / SETTINGS]
        if not included and (out / SETTINGS).exists():
            leaked.append(SETTINGS)
        if leaked:
            raise BuildRefused("配ってはいけないものが入ったため、作るのをやめました: "
                               + ", ".join(sorted(set(leaked))))

        files = sum(1 for p in out.rglob("*") if p.is_file())
        lines.append("ファイル数: %d" % files)
        # Windows のメモ帳でも崩れないよう BOM 付き・CRLF
        (parent / MEMO_NAME).write_text(_memo(lines).replace("\n", "\r\n"),
                                        encoding="utf-8-sig", newline="")
    except BuildRefused:
        shutil.rmtree(str(parent), ignore_errors=True)
        raise
    except OSError as exc:
        shutil.rmtree(str(parent), ignore_errors=True)
        raise BuildRefused("作れませんでした: %s" % exc)

    result = BuildResult(out=str(parent), lines=lines, files=files,
                         with_settings=included, tool_dir=str(out))
    if make_zip:
        archive = shutil.make_archive(str(parent), "zip", root_dir=str(parent.parent),
                                      base_dir=parent.name)
        result.zip_path = archive
        result.lines.append("zip も作りました: %s" % archive)
    log.info("配布用フォルダを作りました: %s（%d ファイル、配布設定 %s）",
             parent, files, "あり" if included else "なし")
    return result


def reply(body: dict) -> dict:
    """画面の「配布用フォルダを作る」への答え(合言葉は、受けた側が確かめてある)。"""
    raw = str(body.get("out") or "").strip()
    try:
        made = build(Path(raw) if raw else None, with_settings=bool(body.get("withSettings", True)),
                     force=bool(body.get("force")), make_zip=bool(body.get("zip")))
    except BuildRefused as exc:
        return {"ok": False, "level": "warn", "message": str(exc)}
    return {**made.to_dict(), "ok": True, "level": "info",
            "message": "配布用フォルダを作りました（%d ファイル）: %s" % (made.files, made.out)}


def _memo(lines: List[str]) -> str:
    today = dt.datetime.now().strftime("%Y-%m-%d %H:%M")
    return "\n".join([
        "%s 配布メモ（%s）" % (APP_NAME, today),
        "",
        *lines,
        "",
        "配った先ですること",
        "  1. 中の「%s」フォルダを、決まった場所（例 C:\\業務ツール\\。共有サーバーでもよい）に置く。" % TOOL_DIR,
        "     版はこの親フォルダ（%s_VER…）の名前にだけ入っています。「%s」の名前は変えない" % (DIST_PREFIX, TOOL_DIR),
        "     （版が変わるたびに道が変わると、業務ツール統合ランチャーの登録やショートカットが切れる）",
        "  2. runtime フォルダが無い場合は、Python が入っているか確かめる（.venv は作らない）",
        "  3. scripts\\make_shortcuts.vbs をダブルクリックすると、そのフォルダに",
        "     ショートカットが2つできる（%s(ブラウザ版)・%s(デスクトップ版)）。" % (APP_NAME, APP_NAME),
        "  4. %s で起動する（デスクトップ版。ポートを使いません）。" % EXE_NAME,
        "     ブラウザで使うときは Start.vbs（どちらも同じ exe が動きます）。",
        "     配布設定があれば、起動したときに読み込みます",
        "     （その端末ですでに入れてある設定は上書きしません）",
        "     デスクトップ版とブラウザ版は同時には動きません（片方を終えてから）",
        "",
        "以前の版から入れ替えるとき（統合 1.2.64 から: 決まったフォルダを丸ごと上書きする）",
        "  1. 古い版を止める。業務ツール統合ランチャーに登録しているときは［更新のため全 PC で止める］。",
        "     そうでなければ、画面の「終了」か stop.bat",
        "  2. 置いてある「%s」フォルダへ、新しい「%s」の中身を丸ごと上書きする（名前は変えない）" % (TOOL_DIR, TOOL_DIR),
        "     端末ごとの設定・作業状態・書き出した CSV・記録・ログは %LOCALAPPDATA% の下（PackingDetails・",
        "     PackingPenaLabel・CoilMaterialTool。統合アプリのログは CoilPackingTools）にあるので、",
        "     上書きしても消えません。ツールのフォルダの中には何も書きません",
        "     配布設定（%s\\配布設定\\）は、新しい一式に入っているものに置き換わります" % TOOL_DIR,
        "  3. 起動して確かめる",
        "  1.2.83 以前の版へ戻すときは、launcher_check.bat と launcher_stop.bat を消してください",
        "     （前の exe はこの2つの呼び方を知らず、窓が開いてしまいます）",
        "",
        "入れていないもの: tests・tools・.git・src-tauri（exe のソース）・"
        "*.sqlite3（マスタの写しなど）・ログ・起動中の印",
        "",
    ])
