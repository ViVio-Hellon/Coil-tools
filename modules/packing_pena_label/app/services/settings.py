# -*- coding: utf-8 -*-
"""設定画面（/settings）の定義・検証・反映。

VBA では参照先パスがコード内の定数（``PATH_AIM_参照`` など）や
各所のリテラルに散らばっており、現場ごとに書き換えるには
VBE を開いて該当行を探す必要があった。
移植版では **設定として外へ出し、画面から変更できる** ようにする。

保存先は **端末ごとのローカル領域**（``%LOCALAPPDATA%\\<AppId>\\config\\local.json``）。
アプリ本体を共有フォルダーへ置いた場合でも、そこへ書き戻さない。
"""

from __future__ import annotations

import json
import os
from dataclasses import dataclass
from typing import Any, Dict, List, Optional, Tuple

from common import record_file

from ..config import (LAYER_LABEL, Config, clear_local_overrides,
                      load_local_overrides, save_local_overrides, LocalConfigUnreadable)

#: 資材マスタのファイル名（VBA でハードコードされていたもの）
ACCDB_NAME = "梱包資材マスタ.accdb"


@dataclass
class SettingSpec:
    """設定 1 項目の定義。画面はこの定義から生成する。"""
    key: str
    label: str
    kind: str                  # dir / file / text / bool / int / choice
    group: str
    help: str = ""
    placeholder: str = ""
    #: 空欄のときに実際に使われる値の説明
    default_hint: str = ""
    #: 変更に再起動が必要か
    restart: bool = False
    #: 空を許さないか
    required: bool = False
    #: int の範囲
    minimum: Optional[int] = None
    maximum: Optional[int] = None
    #: dir/file のとき、書込できる必要があるか
    need_write: bool = False
    #: このフォルダーの中に存在すべきファイル名（aim_ref_path 用）
    must_contain: str = ""
    #: 変えるのに合言葉が要るか(パス以外。テストモードなど。統合 1.2.40)
    need_password: bool = False
    #: kind="choice" の選択肢 ((値, 見出し), ...)。統合 1.2.44
    choices: Tuple[Tuple[str, str], ...] = ()


GROUP_REF = "参照先（外部ファイル）"
GROUP_MASTER = "マスタの差し替え"
GROUP_OUTPUT = "出力先"
GROUP_LABEL = "ラベル印刷"
GROUP_BEHAVIOR = "動作（Access(.accdb) → SQLite(.sqlite3) 移行）"
GROUP_STARTUP = "起動（変更後に再起動が必要）"

#: 画面に出す設定の一覧。`settings_spec.json` へ 1 行足せば画面にも出る(Rust 版も同じファイルを読む)。
#: 「帳票の保存先フォルダー」(export_dir_path)の欄は外した(統合 1.2.22)。移植元から欄だけがあって、
#: そこへ帳票を書き出す処理がどこにも無かった。前の設定に値が残っていても使わない
def _load_specs() -> List[SettingSpec]:
    with open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "settings_spec.json"),
              encoding="utf-8") as f:
        rows = json.load(f)
    for row in rows:
        row["choices"] = tuple(tuple(c) for c in row.get("choices", ()))
    return [SettingSpec(**row) for row in rows]


SETTINGS: List[SettingSpec] = _load_specs()

SETTINGS_BY_KEY = {s.key: s for s in SETTINGS}

#: 統合版(コイル梱包ツールの中で動くとき)は、この画面で扱わない項目と、その理由。
#: 使用ポートは統合アプリが決める(`modules/packing_pena_label/server.py` が要求のたびに
#: 統合アプリのポートを入れ直す)。画面に残すと、変えても効かず、由来の表示も誤る
#: (移植漏れの点検で見つかった)。単体で動かす試験(入口なし)では従来どおり扱う
INTEGRATED_OWNED = {
    "port": "使用ポートはコイル梱包ツール(統合アプリ)の config/app.json で決まります。",
}


def integrated(cfg) -> bool:
    """統合版の中で動いているか(入口 `/pena` が付いている)。"""
    return bool(getattr(cfg, "url_prefix", ""))

#: パス系の変更に要るパスワード。
#:
#: 参照先を書き換えると**全員の計算に影響する**（別のマスタを読み始める）。
#: 現場で誤って触られないよう、パス系だけパスワードを求める。
#: 秘密を守る仕組みではなく、**うっかり防止**のための手掛かり。
#:
#: 以前はここに決まった値を書いていた(変えられなかった)。いまは**梱包明細の共有の管理者パスワード**
#: (全ラインで1つ・画面で変えられる)で確かめる(統合 1.2.75・構造点検の改善案4)。
#: `PATH_PASSWORD` は一度も変えていないときの値(試験が使う)。
def _shared_password():
    from modules.packing_details.meisai import admin_password, config as details_config
    return admin_password, details_config


PATH_PASSWORD = _shared_password()[1].ADMIN_PASSWORD

#: 合言葉が要る種別（フォルダー・ファイルのパス）
PATH_KINDS = frozenset({"dir", "file"})


def is_path_key(key: str) -> bool:
    """その設定がパス系（合言葉が要る）か。"""
    spec = SETTINGS_BY_KEY.get(key)
    return bool(spec and spec.kind in PATH_KINDS)


def path_keys() -> List[str]:
    return [s.key for s in SETTINGS if s.kind in PATH_KINDS]


def changed_path_keys(values: Dict[str, Any], cfg) -> List[str]:
    """送られてきた値のうち、**実際に変わる**パス系の項目。

    値が今と同じなら合言葉は要らない（保存ボタンを押しただけのとき）。
    """
    out = []
    for key, raw in (values or {}).items():
        spec = SETTINGS_BY_KEY.get(key)
        if not is_path_key(key) and not (spec and spec.need_password):
            continue
        now = getattr(cfg, key, "")
        if spec and spec.kind == "bool":
            if _truthy(raw) != bool(now):
                out.append(key)
            continue
        if str(raw or "").strip() != str(now or "").strip():
            out.append(key)
    return out


def _truthy(raw) -> bool:
    if isinstance(raw, str):
        return raw.strip().lower() in ("1", "true", "on", "yes")
    return bool(raw)


def password_ok(given: str) -> bool:
    """梱包明細の共有の管理者パスワードと合うか(照合は梱包明細の1か所。控えが読めなければ通さない)。"""
    try:
        return bool(_shared_password()[0].verify(str(given or "")))
    except Exception:                                # noqa: BLE001 - 確かめられなければ通さない
        import logging
        logging.getLogger(__name__).exception("管理者パスワードを確かめられませんでした(通しません)")
        return False
GROUP_ORDER = [GROUP_REF, GROUP_MASTER, GROUP_LABEL,
               GROUP_BEHAVIOR, GROUP_STARTUP]


# ============================================================ 検証
@dataclass
class CheckResult:
    ok: bool
    level: str          # ok / warn / error
    message: str


def check_path(spec: SettingSpec, value: str) -> CheckResult:
    """パスの実在・種別・書込可否を確かめる。"""
    v = (value or "").strip()
    if not v:
        if spec.required:
            return CheckResult(False, "error", "必須です")
        return CheckResult(True, "warn", "未設定（%s）" % (spec.default_hint or "既定値"))

    if not os.path.exists(v):
        return CheckResult(False, "error", "見つかりません")

    if spec.kind == "dir":
        if not os.path.isdir(v):
            return CheckResult(False, "error", "フォルダーではありません")
        if spec.need_write and _inside_app(v):
            # 書く場所はツールのフォルダの外(統合 1.2.64。更新のたびに丸ごと上書きされる)
            return CheckResult(False, "error", "ツールのフォルダの中です。外のフォルダーを指定してください"
                                               "(更新のたびに丸ごと上書きされ、書いたものが消えます)")
        if spec.must_contain:
            target = os.path.join(v, spec.must_contain)
            if not os.path.exists(target):
                return CheckResult(False, "error",
                                   "このフォルダーに %s がありません" % spec.must_contain)
        if spec.need_write and not os.access(v, os.W_OK):
            return CheckResult(False, "warn", "書込できません（読取のみ）")
        return CheckResult(True, "ok", "フォルダーを確認しました")

    if not os.path.isfile(v):
        return CheckResult(False, "error", "ファイルではありません")
    if not os.access(v, os.R_OK):
        return CheckResult(False, "error", "読取できません")
    return CheckResult(True, "ok", "ファイルを確認しました")


CSV_KEYS = ("material_csv_file", "kataban_csv_file")


def field_check(spec: SettingSpec, value: str) -> CheckResult:
    """欄の下に出す確かめ(パスの実在など)。"""
    r = check_path(spec, value)
    v = (value or "").strip().strip('"')
    if spec.key in CSV_KEYS and v and not v.lower().endswith(".csv"):
        # 拡張子の無い名前(「ペナ型番」など)は Excel で開けない。気づけるように出す
        return CheckResult(r.ok, "warn", r.message + "（名前が .csv で終わっていません）")
    return r


def check_input(cfg: Config, key: str, raw: Any) -> Dict[str, Any]:
    """入力中の値をその場で確かめる(保存はしない。統合 1.2.11)。

    欄に打った値・「手本を出す」で入った値が、保存してある値と違うときは
    「入力中の値」「まだ保存していません」と出す(保存してある値の確かめと取り違えない)。
    """
    spec = SETTINGS_BY_KEY.get(key)
    if spec is None or spec.kind not in ("dir", "file"):
        return {"ok": False, "level": "warn", "message": "確かめられる欄ではありません"}
    try:
        value = coerce(spec, raw)
    except ValueError as exc:
        return {"ok": True, "level": "error", "message": "入力中の値: %s" % exc, "saved": False}
    saved = str(value) == str(getattr(cfg, key, "") or "")
    r = field_check(spec, str(value))
    if saved:
        return {"ok": True, "level": r.level, "saved": True,
                "message": "保存してある値: " + r.message}
    if r.ok and r.level == "ok":
        msg = ("入力中の値: %s。まだ保存していません（「この欄を保存」を押すと使います）"
               % ("ファイルがあります" if spec.kind == "file" else r.message))
        return {"ok": True, "level": "ok", "saved": False, "message": msg}
    return {"ok": True, "level": r.level, "saved": False,
            "message": "入力中の値: %s（まだ保存していません）" % r.message}


def coerce(spec: SettingSpec, raw: Any) -> Any:
    """画面から来た値を設定の型へ直す。範囲外・型違いは ValueError。"""
    if spec.kind == "bool":
        if isinstance(raw, bool):
            return raw
        return str(raw).lower() in ("1", "true", "on", "yes")

    if spec.kind == "float":
        t = str(raw).strip()
        if t == "":
            raise ValueError("数値を入力してください")
        try:
            f = float(t)
        except ValueError:
            raise ValueError("数値を入力してください")
        if spec.minimum is not None and f < spec.minimum:
            raise ValueError("%s 以上にしてください" % spec.minimum)
        if spec.maximum is not None and f > spec.maximum:
            raise ValueError("%s 以下にしてください" % spec.maximum)
        return f

    if spec.kind == "choice":
        value = str(raw or "").strip()
        allowed = [v for v, _ in spec.choices]
        if value not in allowed:
            raise ValueError("選べる値は %s です" % "・".join(label for _, label in spec.choices))
        return value

    if spec.kind == "int":
        s = str(raw).strip()
        if s == "":
            raise ValueError("数値を入力してください")
        try:
            n = int(float(s))
        except ValueError:
            raise ValueError("数値を入力してください")
        if spec.minimum is not None and n < spec.minimum:
            raise ValueError("%d 以上にしてください" % spec.minimum)
        if spec.maximum is not None and n > spec.maximum:
            raise ValueError("%d 以下にしてください" % spec.maximum)
        return n

    s = "" if raw is None else str(raw).strip()
    # 末尾の区切り記号は落としておく（\\server\share\ のような入力に備える）
    if spec.kind == "dir" and len(s) > 3:
        s = s.rstrip("\\/") or s
    if spec.required and s == "":
        raise ValueError("必須です")
    return s


def _inside_app(path: str) -> bool:
    """ツールのフォルダの中か(統合版のときだけ見る。単体のペナラベルは見ない)。"""
    try:
        from common import app_config as _app
    except Exception:                                   # noqa: BLE001 - 単体のペナラベル
        return False
    return _app.inside_app(path)


def validate_all(values: Dict[str, Any]) -> Dict[str, str]:
    """保存前の検証。``{キー: エラー文}``（空なら問題なし）。"""
    errors: Dict[str, str] = {}
    for key, raw in values.items():
        spec = SETTINGS_BY_KEY.get(key)
        if spec is None:
            errors[key] = "不明な設定です"
            continue
        try:
            value = coerce(spec, raw)
        except ValueError as exc:
            errors[key] = str(exc)
            continue
        if spec.kind == "dir" and spec.need_write and value and _inside_app(str(value)):
            # 書く場所はツールのフォルダの外(統合 1.2.64。更新のたびに丸ごと上書きされる。相対で書くとここになる)
            errors[key] = "ツールのフォルダの中には書けません(更新のたびに丸ごと上書きされます)。外のフォルダーを指定してください"
    return errors


# ============================================================ 画面用
def describe(cfg: Config) -> List[dict]:
    """設定画面へ渡す一覧を組み立てる。"""
    overrides = load_local_overrides(cfg)
    sources = getattr(cfg, "sources", {}) or {}
    out = []
    for spec in SETTINGS:
        if integrated(cfg) and spec.key in INTEGRATED_OWNED:
            continue
        value = getattr(cfg, spec.key, "")
        layer = sources.get(spec.key, "default")
        item = {
            "key": spec.key, "label": spec.label, "kind": spec.kind,
            "group": spec.group, "help": spec.help,
            "placeholder": spec.placeholder, "defaultHint": spec.default_hint,
            "restart": spec.restart, "required": spec.required,
            "value": value,
            "layer": layer,
            "layerLabel": LAYER_LABEL.get(layer, layer),
            "overridden": spec.key in overrides,
            "choices": [list(c) for c in spec.choices],
        }
        if spec.kind in ("dir", "file"):
            r = field_check(spec, str(value))
            item["check"] = {"ok": r.ok, "level": r.level, "message": r.message}
            item["resolved"] = _resolved_path(cfg, spec.key)
        out.append(item)
    return out


def _resolved_path(cfg: Config, key: str) -> str:
    """空欄のときに実際に使われるパスを見せる。"""
    mapping = {
        "size_master_file": cfg.size_master_path,
        "material_csv_file": cfg.material_csv_file or "(未設定。CSV は読みません)",
        "kataban_csv_file": cfg.kataban_csv_path,
        "export_dir_path": cfg.export_dir,
        "aim_ref_path": cfg.accdb_path,
        "material_db_file": cfg.material_db_file,
        "label_stock_file": cfg.label_stock_path,
    }
    return mapping.get(key, str(getattr(cfg, key, "")))


# ============================================================ 保存・反映
def save(values: Dict[str, Any], cfg: Config) -> Dict[str, Any]:
    """検証して端末ごとの設定へ保存する。

    戻り値には「再起動が必要な項目」を入れて、画面で知らせる。
    統合版では、統合アプリが決める項目(`INTEGRATED_OWNED`)は受け取っても保存しない。
    """
    if integrated(cfg):
        values = {k: v for k, v in values.items() if k not in INTEGRATED_OWNED}
    errors = validate_all(values)
    if errors:
        return {"ok": False, "level": "warn", "errors": errors,
                "message": "入力を確認してください"}

    try:
        current = load_local_overrides(cfg, strict=True)
    except LocalConfigUnreadable as exc:
        # 読めないのを空と取り違えて保存すると、この端末の設定が全部消える(統合 1.2.61)
        return {"ok": False, "level": "warn", "errors": {},
                "message": "この端末の設定ファイルを読めないので保存しませんでした。"
                           "開いているものを閉じてから、もう一度保存してください(%s)" % exc}
    changed: List[str] = []
    restart: List[str] = []

    # 「既定と同じか」は **同梱の既定（app.json まで）** と比べる。
    # 現在有効な値（＝端末の上書き込み）と比べると、設定画面は毎回
    # 全項目を送るため、同じ内容でもう一度保存しただけで
    # 上書きがすべて消えて同梱の既定へ戻ってしまう。
    from ..config import load_base_config
    # 読み直しは cfg と同じ app.json を見る（検証時の差し替えに追従するため）
    base = load_base_config(getattr(cfg, "app_config_used", "") or "")

    for key, raw in values.items():
        spec = SETTINGS_BY_KEY[key]
        new = coerce(spec, raw)
        effective = getattr(cfg, key, None)
        default = getattr(base, key, None)
        if new == default:
            # 同梱の既定と同じ値なら、端末側の上書きは残さない
            if key in current:
                changed.append(spec.label)
                if spec.restart:
                    restart.append(spec.label)
            current.pop(key, None)
            continue
        current[key] = new
        if new != effective:
            changed.append(spec.label)
            if spec.restart:
                restart.append(spec.label)

    path = save_local_overrides(current, cfg)

    # パスの実在は「保存を止める理由」にはしない。
    # 共有フォルダーが一時的に落ちていても設定はできるべきなので、
    # 保存はしたうえで警告として返す。
    warnings: List[str] = []
    for key, raw in values.items():
        spec = SETTINGS_BY_KEY[key]
        if spec.kind not in ("dir", "file"):
            continue
        r = check_path(spec, str(coerce(spec, raw)))
        if not r.ok and r.level == "error":
            warnings.append("%s: %s" % (spec.label, r.message))

    msg = ("変更はありません" if not changed
           else "保存しました（%d 項目）" % len(changed))
    if warnings:
        msg += " ※到達できないパスがあります"

    return {"ok": True, "level": "warn" if warnings else "info", "path": path,
            "changed": changed, "restart": restart, "warnings": warnings,
            "message": msg}


def reset(cfg: Config) -> Dict[str, Any]:
    """端末ごとの上書きを消して同梱の既定へ戻す。"""
    removed = clear_local_overrides(cfg)
    return {"ok": True, "level": "info",
            "message": ("同梱の既定へ戻しました。再起動すると反映されます。"
                        if removed else "この端末の上書きはありません")}


def apply_live(cfg: Config, ctx) -> List[str]:
    """再起動せずに反映できるものを、動いているオブジェクトへ適用する。

    戻り値は反映した内容の説明。
    """
    applied: List[str] = []

    # 資材マスタの参照先・読み方
    ctx.materials.reconfigure(
        accdb_dir=cfg.aim_ref_path,
        csv_path=cfg.material_csv_file,       # 指定した CSV だけ(同梱のサンプルは読まない)
        prefer_access=cfg.prefer_access,
        timeout_sec=cfg.access_timeout_sec,
        refresh_sec=cfg.material_refresh_sec,
        db_path=cfg.material_db_file)
    applied.append("資材マスタの参照先")

    # サイズ構成マスタ(足したサイズは資材マスタから読み直す)
    if ctx.master.reload(cfg.size_master_path):
        applied.append("サイズ構成マスタ")
    if getattr(ctx, "wf", None) is not None:
        ctx.wf.size_extra.invalidate()
        ctx.wf.refresh_label_sheets(force=True)

    # 型番マスタ
    if ctx.wf.all_size.reload_master(cfg.kataban_csv_path, cfg.material_db_file):
        applied.append("型番マスタ")

    # 状態DB のアイドル解放
    ctx.store.set_idle_close_sec(cfg.db_idle_close_sec)
    applied.append("状態DB のアイドル解放")

    return applied
