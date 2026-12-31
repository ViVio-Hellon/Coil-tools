"""Rust に切り替えた機能と、まだ Python が持つものとのつなぎ(docs/Rust移行台帳.md)

    外枠(Rust) ◀── 知らせ facts ──  この PC の実際の置き場所・版(起動のとき1回)
               ──▶ 頼み ask ──────  まだ Python が持ち主のもの(画面の持ち主・ログ・設定の書き込み)

**同じデータの持ち主を、Python と Rust の2つにしない。** Rust の道が、持ち主が Python のままのものに
触るときは、ここへ頼む。画面からは届かない(標準入出力の外枠の頼みだけ。URL ではない)。
切り替えが進むほど、ここは短くなる。最後の 撤1 で無くなる。

【置き場所を Python が教える理由】Microsoft Store の Python は `%LOCALAPPDATA%` を別の場所に置き換える
(`app_config.real_location`)。Rust が自分で決めると、別のファイルを見てしまう。
"""
from __future__ import annotations

import logging
from typing import Any, Callable, Dict

LEVELS = {"DEBUG": logging.DEBUG, "INFO": logging.INFO, "WARNING": logging.WARNING, "ERROR": logging.ERROR}


def facts(app) -> dict:
    """Rust が答えを作るのに要る、変わらない値。"""
    from modules.packing_details.meisai import config as details

    from . import app_config, local_settings
    real = app_config.real_location
    return {
        "display_name": app.config["DISPLAY_NAME"],
        "versions": app.config["VERSIONS"],
        "settings": real(local_settings.path()),
        "details": {
            "user_config": real(details.USER_CONFIG_PATH),
            "shared_dir": str(details.SHARED_DIR),
            "master_db": details.MASTER_DB_NAME,
        },
    }


def _log(body: dict) -> dict:
    logging.getLogger(str(body["name"])).log(
        LEVELS.get(body.get("level"), logging.INFO), "%s", body["text"],
        extra={"ctx": f" [要求 {body['request']}]" if body.get("request") else ""})
    return {}


def _details_screen(body: dict) -> dict:
    """梱包明細の画面の持ち主か(持ち主なら心拍も進む。明4 で Rust へ)。"""
    from modules.packing_details.meisai import screen
    return {"ok": screen.beat(str(body.get("screen", "")))}


def _details_export_dir(_body: dict) -> dict:
    """CSV の書き出し先(作っておく)。"""
    from modules.packing_details.meisai import config

    from . import app_config
    folder = config.export_dir()
    try:
        folder.mkdir(parents=True, exist_ok=True)
    except OSError as exc:
        return {"error": f"書き出し先のフォルダを作れません: {folder} ({exc})"}
    return {"folder": app_config.real_location(folder)}


def _save_setting(body: dict) -> dict:
    """統合アプリの設定を1つ書く(ログの設定もこのファイルに書くので、持ち主は Python のまま。土4 で Rust へ)。"""
    from . import local_settings
    try:
        local_settings.save(str(body["key"]), body.get("value"))
    except OSError as exc:
        return {"error": str(exc)}
    return {}


def _incident(body: dict) -> dict:
    """Rust の機能が思わず止まった。エラーの記録を作って、画面に出す文を返す。"""
    import app as app_module

    from . import incidents
    eid = incidents.new_id()
    message = app_module.server_error_message(eid)
    incidents.record("server", str(body.get("title", ""))[:300], shown=message, eid=eid)
    return {"error_id": eid, "message": message}


ASKS: Dict[str, Callable[[dict], Any]] = {
    "log": _log,
    "incident": _incident,
    "details.screen": _details_screen,
    "details.export_dir": _details_export_dir,
    "save_setting": _save_setting,
}


def answer(name: str, body: dict) -> dict:
    return ASKS[name](body)
