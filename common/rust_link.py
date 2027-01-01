"""Rust に切り替えた機能と、まだ Python が持つものとのつなぎ(docs/Rust移行台帳.md)

    外枠(Rust) ◀── 知らせ facts ──  この PC の実際の置き場所・版(起動のとき1回)
               ◀── 知らせ kick ───  Rust が持ち主の裏の仕事を、いま動かす(明細の履歴を送る)
               ──▶ 頼み ask ──────  まだ Python が持ち主のもの(画面の持ち主・ログ・設定の書き込みなど。`ASKS`)

**同じデータの持ち主を、Python と Rust の2つにしない。** Rust の道が、持ち主が Python のままのものに
触るときは、ここへ頼む。画面からは届かない(標準入出力の外枠の頼みだけ。URL ではない)。
切り替えが進むほど、ここは短くなる。最後の 撤1 で無くなる。

【置き場所を Python が教える理由】Microsoft Store の Python は `%LOCALAPPDATA%` を別の場所に置き換える
(`app_config.real_location`)。Rust が自分で決めると、別のファイルを見てしまう。
"""
from __future__ import annotations

import logging
import os
import platform
import threading
from typing import Any, Callable, Dict, List, Optional

LEVELS = {"DEBUG": logging.DEBUG, "INFO": logging.INFO, "WARNING": logging.WARNING, "ERROR": logging.ERROR}


#: 外枠へ知らせる口(`bridge.py` が入れる。試験・単体起動では無い)
_tell: Optional[Callable[..., None]] = None


def connect(tell: Callable[..., None]) -> None:
    global _tell
    _tell = tell


def kept() -> List[str]:
    """設定で Python の処理に戻している区切り(台帳の8章)。この PC の設定と config/app.json の両方。"""
    from . import app_config, local_settings
    out: List[str] = []
    for found in (local_settings.get("python_features"), app_config.load().get("python_features")):
        out += [str(x).strip() for x in found] if isinstance(found, list) else []
    # 作業(明4)は履歴(明2)・取り込み(明3)を Rust の中で呼ぶ。そちらを戻すなら一緒に戻す
    if {"明2", "明3"} & set(out) and "明4" not in out:
        out.append("明4")
    # 設定・作業の記録(明5)は作業の画面も書く。そちらを戻すなら、書く人を2人にしないよう一緒に戻す
    if "明4" in out and "明5" not in out:
        out.append("明5")
    # ペナラベルの画面・計算(ペ3)と設定・印刷(ペ4)は、状態DB・この端末の設定・画面の持ち主を共に使う。
    # どちらかを戻すなら一緒に戻す。マスタ管理(ペ1)は画面の中の1枚なので、そちらを戻すときも同じ
    if {"ペ1", "ペ3", "ペ4"} & set(out):
        out += [part for part in ("ペ3", "ペ4") if part not in out]
    # 資材計算の計算(資2)・チェックリストと発注票(資3)・設定(資4)は、作業状態・画面の持ち主・手元DB・
    # この PC の設定を共に使う。どれかを戻すなら3つとも戻す
    if {"資2", "資3", "資4"} & set(out):
        out += [part for part in ("資2", "資3", "資4") if part not in out]
    # 統合画面・終わり方・ログ(統2)と管理者以外停止(統3)は、開いている画面と打ちかけの入力を共に使う
    if {"統2", "統3"} & set(out):
        out += [part for part in ("統2", "統3") if part not in out]
    return out


def owns(part: str) -> bool:
    """その区切りの持ち主が Rust か。**外枠が「答えられる」と言い、設定で Python に戻していないとき**だけ。"""
    if _tell is None or part not in os.environ.get("COIL_PACKING_TOOLS_RUST_PARTS", "").split(","):
        return False
    back = _facts_kept if _facts_kept is not None else kept()
    return part not in back and "all" not in back


#: 組み立てた本体(戻した形で、Python の断りの文をそのまま作るとき)
_app = None

#: 外枠に教えた「戻している区切り」。起動のあとに設定が変わっても、持ち主は途中で入れ替えない
_facts_kept: Optional[List[str]] = None


def kick(what: str) -> None:
    """Rust が持ち主の裏の仕事を、いま動かす。"""
    if _tell is not None:
        _tell("kick", what=what)


#: Rust に頼んで終わりを待っているもの(頼み → 終わりの印)
_waiting: Dict[str, threading.Event] = {}


def kick_and_wait(what: str, seconds: float) -> bool:
    """Rust に頼み、終わるまで待つ(起動の途中で、先に済んでいないと困るもの)。間に合えば True。"""
    done = _waiting[what] = threading.Event()
    kick(what)
    return done.wait(seconds)


def wait(what: str, seconds: float) -> bool:
    """前に頼んだものの終わりを、もう少し待つ。"""
    return _waiting[what].wait(seconds)


def facts(app) -> dict:
    """Rust が答えを作るのに要る、変わらない値。"""
    from modules.packing_details.meisai import config as details

    from modules.packing_details.meisai import app_config as details_app
    from modules.packing_details.meisai import shared_settings

    from modules.packing_details.meisai import distribution

    from . import app_config, dist_settings, local_settings
    global _facts_kept, _app
    _facts_kept, _app = kept(), app
    real = app_config.real_location
    return {
        "python_features": _facts_kept,
        "who": " / ".join(x for x in (shared_settings.pc_name(), shared_settings.login_id()) if x),
        "display_name": app.config["DISPLAY_NAME"],
        "versions": app.config["VERSIONS"],
        "settings": real(local_settings.path()),
        "details": {
            "display_name": details_app.display_name(),
            "version": details_app.version(),
            "pc": shared_settings.pc_name(),
            "login": shared_settings.login_id(),
            "hoso_url": details.URL_HOSO_SHIYOSHO,
            "user_config": real(details.USER_CONFIG_PATH),
            "shared_dir": str(details.SHARED_DIR),
            "master_db": details.MASTER_DB_NAME,
            "db": real(details.DB_PATH),
            "history_db": details.HISTORY_DB_NAME,
            "records": real(details.RECORDS_DIR),
            "lot_dir": str(details.LOT_DB_DIR),
            "lot_dir2": str(details.LOT_DB_DIR2 or ""),
            "konpo_dir": str(details.KONPO_DB_DIR),
            "lot_files": list(details.LOT_DB_FILES.items()),
            "konpo_files": list(details.KONPO_DB_FILES.items()),
            "export_dir": real(details.EXPORT_DIR),
            "distribution": str(distribution.DIR),
            "distribution_shown": dist_settings.where(distribution.DIR),
            "node": platform.node(),
        },
        "pena": _pena_facts(app),
        "material": _material_facts(app),
        "shell": _shell_facts(app),
    }


def _shell_facts(app) -> dict:
    """統合画面・起動の確かめ・ログの画面・管理者以外停止が使う、変わらない値。"""
    import sys

    from modules.packing_details.app import module_conf as details_conf
    from modules.packing_details.meisai import app_config as details_app
    from modules.packing_details.meisai import config as details_paths
    from modules.packing_material_calculation.app import module_conf as material_conf

    from . import app_config, log_distribution, dist_settings, logging_utils, remote_stop, shell
    c, d, m, real = app.config, details_conf(), material_conf(), app_config.real_location
    pc, login = remote_stop.identity()
    return {
        "pc": pc, "login": login, "mode": str(c["MODE"]), "started_at": c["STARTED_AT"],
        "version_label": app_config.version_label(), "health_poll_ms": app_config.health_poll_seconds() * 1000,
        "modules": c["MODULES"], "keep_dir": real(app_config.local_dir("data") / "停止控え"),
        "health": {
            "app_id": c["APP_ID"], "display_name": c["DISPLAY_NAME"], "version": c["VERSION"], "versions": c["VERSIONS"],
            "version_set": c["VERSION_SET"], "version_problem": app_config.version_problem(), "app_root": str(app_config.APP_ROOT),
            "mode": c["MODE"], "port": c["PORT"], "pid": shell.pid(), "job": None,
            "modules": [{k: x[k] for k in ("key", "label", "display_name", "version", "ported_from", "home")} for x in c["MODULES"]],
        },
        "health_details": {
            "app_id": d["APP_ID"], "display_name": d["DISPLAY_NAME"], "version": d["VERSION"], "mode": d["MODE"],
            "app_root": str(app_config.APP_ROOT), "module_root": str(details_app.APP_ROOT), "python": platform.python_version(),
            "python_exe": sys.executable, "version_problem": details_app.version_problem(), "db_path_problem": details_paths.db_path_problem(),
            "port": c["PORT"], "pid": shell.pid(), "job": None,
        },
        "health_material": {"ok": True, "app_id": m["APP_ID"], "display_name": m["DISPLAY_NAME"], "version": m["VERSION"], "mode": m["MODE"]},
        "log": {
            "app_root": str(app_config.APP_ROOT), "local_logs": real(app_config.local_dir("logs")), "env_dir": os.environ.get(logging_utils.ENV_LOG_DIR, ""),
            "pc_name": logging_utils.pc_name(), "tool_id": logging_utils.tool_id(), "node": platform.node(),
            "dist_dir": str(log_distribution.DIR), "dist_shown": dist_settings.where(log_distribution.DIR),
        },
    }


def _material_facts(app) -> dict:
    """資材計算の置き場所・版・既定(変わらない値)。設定の中身は Rust が自分で読む。"""
    from modules.packing_material_calculation.app.routes import settings
    from modules.packing_material_calculation.coil_tool import app_config as material_app
    from modules.packing_material_calculation.coil_tool import config, distribution, modes

    from . import app_config, dist_settings
    real = app_config.real_location
    return {
        "app_root": str(app_config.APP_ROOT), "db": real(config.DB_PATH), "user_config": real(config.USER_CONFIG_PATH),
        "cache": real(material_app.local_dir("cache")), "master_dir": str(config.DEFAULT_MASTER_DB_DIR), "master_db": config.MATERIAL_DB_NAME,
        "lot_dir": str(config.DEFAULT_LOT_DB_DIR), "lot_dir2": str(config.DEFAULT_LOT_DB_DIR_FALLBACK or ""),
        "lot_files": list(config.LOT_DB_FILES.items()), "konpo_dir": str(config.DEFAULT_KONPO_DB_DIR), "konpo_file": config.KONPO_DB_FILE,
        "workers": list(config.WORKERS), "spec_url": config.URL_HOSO_SHIYOSHO, "auto_import": bool(config.AUTO_IMPORT_DEFAULT),
        "node": platform.node(), "display_name": material_app.display_name(), "version": material_app.version(),
        "distribution": str(distribution.DIR), "distribution_shown": dist_settings.where(distribution.DIR),
        "about": settings.about(modes.MAIN, int(app.config.get("PORT") or 0)),
    }


def _pena_facts(app) -> dict:
    """ペナラベルの置き場所・版・だれが(変わらない値)。設定の中身は Rust が自分で読む。"""
    import sys

    from modules.packing_pena_label.app import config
    from modules.packing_pena_label.app.services import dist_folder, distribution, work_record

    from . import app_config, dist_settings
    cfg = config.load_config()
    return {
        "root": config.ROOT_DIR, "app_root": str(app_config.APP_ROOT), "local": app_config.real_location(cfg.local_dir),
        "app_name": cfg.app_name, "version": cfg.version, "build": cfg.build, "code_stamp": config.code_stamp(),
        "pc": work_record.pc_name(), "user": work_record.user_name(), "node": platform.node(),
        "distribution": str(distribution.DIR), "distribution_shown": dist_settings.where(distribution.DIR),
        "default_out": str(dist_folder.default_out()), "log_dir": app_config.real_location(cfg.logs_dir),
        "port": 0 if app.config.get("BRIDGE") else int(app.config.get("PORT") or cfg.port),        # 窓はポートを使わない
        "about": [["Python", sys.version.split()[0], sys.executable], ["OS", platform.platform(), ""]],
    }


def _log(body: dict) -> dict:
    logging.getLogger(str(body["name"])).log(
        LEVELS.get(body.get("level"), logging.INFO), "%s", body["text"],
        extra={"ctx": f" [要求 {body['request']}]" if body.get("request") else ""})
    return {}


def _details_screen(body: dict) -> dict:
    """梱包明細の画面の持ち主か(持ち主なら心拍も進む。明4 を Python に戻したときだけ)。"""
    from modules.packing_details.meisai import screen
    return {"ok": screen.beat(str(body.get("screen", "")))}


def _details_export_dir(body: dict) -> dict:
    """CSV の書き出し先(作っておく。`look` なら場所を言うだけ)。"""
    from modules.packing_details.meisai import config

    from . import app_config
    folder = config.export_dir()
    if body.get("look"):
        return {"folder": str(folder)}
    try:
        folder.mkdir(parents=True, exist_ok=True)
    except OSError as exc:
        return {"error": f"書き出し先のフォルダを作れません: {folder} ({exc})"}
    return {"folder": app_config.real_location(folder)}


def _details_history_sent(body: dict) -> dict:
    """共有へ送れた明細の履歴に、手元のDBで印を付ける(明4 を Python に戻したときだけ)。"""
    from modules.packing_details.meisai import db, slip_history
    with db.connect() as conn:
        slip_history.mark_sent(conn, body["rows"])
    return {}


def _details_places(_body: dict) -> dict:
    """設定の画面に出す場所のうち、持ち主が Python のもの(CSV の書き出し先・ログ)。"""
    from dataclasses import asdict

    from modules.packing_details.meisai import config

    from . import app_config, logging_utils, storage_places
    return {"export_dir": str(config.export_dir()), "log_dir": app_config.real_location(logging_utils.log_dir()),
            "log": asdict(storage_places.log_place()), "log_dist": asdict(storage_places.log_dist_place())}


def _details_default_password(body: dict) -> dict:
    """管理者パスワードの既定と同じか(既定の値は Python の設定だけが知っている。ログにも答えにも出さない)。"""
    import hmac

    from modules.packing_details.meisai import config
    given = str(body.get("password", "")).encode("utf-8")
    return {"ok": hmac.compare_digest(given, str(config.ADMIN_PASSWORD).encode("utf-8"))}


def _done(body: dict) -> dict:
    """`kick_and_wait` で頼んだものが終わった。"""
    event = _waiting.get(str(body.get("what")))
    if event is not None:
        event.set()
    return {}


def _details_qa(_body: dict) -> dict:
    """いま刷る右上の文字(明5 を Python に戻したときだけ)。"""
    from modules.packing_details.meisai import qa_mark
    value, snapshot = qa_mark.resolve()
    return {"qa": value, "notice": qa_mark.notice(snapshot)}


def _details_record(body: dict) -> dict:
    """作業の記録を1件足す(明5 を Python に戻したときだけ)。"""
    from modules.packing_details.meisai import work_record
    work_record.append(str(body["kind"]), body.get("payload"))
    return {}


def _details_record_status(_body: dict) -> dict:
    from modules.packing_details.meisai import work_record
    return work_record.status()


def _details_import_note(_body: dict) -> dict:
    """台帳を入れ替えたあと、開いているロットが古いままだと言う文(明4 を Python に戻したときだけ)。"""
    from modules.packing_details.app.routes import meisai
    from modules.packing_details.meisai import db
    with db.connect() as conn:
        return {"note": meisai.stale_lot_note(conn)}


def _pena_context(body: dict) -> dict:
    """資材マスタの場所と、この画面が書いてよいか・だれが(画面の使用権は ペ3、設定は ペ4 まで Python が持ち主)。"""
    from modules.packing_pena_label import server
    from modules.packing_pena_label.app.services import work_record

    from . import app_config
    ctx = server.context()
    screen, path = str(body.get("screen") or "").strip(), ctx.materials.db_path
    return {"active": not screen or ctx.screens.is_active(screen), "who": work_record.who(ctx.cfg),
            "db_path": app_config.real_location(os.path.abspath(path)) if path else ""}


def _pena_password(body: dict) -> dict:
    """管理パスワードの照合(明5 を Python に戻したときだけ)。"""
    from modules.packing_pena_label.app.services import settings
    return {"ok": settings.password_ok(body.get("password"))}


def _pena_master_changed(_body: dict) -> dict:
    """資材マスタを直した。計算とラベルが、次から新しい中身を使うように(計算・ラベルは ペ3・ペ4 まで Python)。"""
    from modules.packing_pena_label import server
    ctx = server.context()
    ctx.materials.clear_cache()
    ctx.wf.refresh_label_sheets(force=True)
    return {}


def _pena_results(_body: dict) -> dict:
    """コイル外径を引く仕掛ファイルの場所(資材計算の設定。資2〜資4 を Python に戻したときだけ)。"""
    from modules.packing_material_calculation.coil_tool import config
    dirs = config.lot_db_dirs()
    return {"first": [str(config.konpo_db_dir()), config.konpo_db_file()],
            "second": [str(dirs[1]), config.ls4_db2_file()] if len(dirs) > 1 else None}


_state_lock = threading.Lock()
_state_no = 0


def _material_state(body: dict) -> dict:
    """資材計算の作業状態が変わった。**写しだけ**を持つ(強制で止めるときの控え `stop_keep` が読む)。"""
    from modules.packing_material_calculation.app import session

    from . import stop_keep
    with _state_lock:                             # 頼みは並んで届く。古いほうがあとから来たら捨てる
        global _state_no
        if int(body["no"]) > _state_no:
            _state_no = int(body["no"])
            session.keep(stop_keep.build_material_state(body["state"]))
    return {}


def _material_kept_state(_body: dict) -> dict:
    """前に止めたときの控えから戻した作業状態。"""
    from modules.packing_material_calculation.app import session

    from . import stop_keep
    return stop_keep.material_dict(session.get())


def _material_password(body: dict) -> dict:
    """管理者パスワード(明5 を Python に戻したときだけ)。`current` があれば変える。無ければ、変えてあるかと控えの場所だけ。"""
    from modules.packing_details.meisai import shared_settings
    from modules.packing_material_calculation.coil_tool import admin_password
    if "current" not in body:
        return {"custom": admin_password.is_custom(), "place": str(shared_settings.shared_path())}
    done = admin_password.change(*(str(body.get(k, "")) for k in ("current", "new", "confirm")))
    return {"ok": done.ok, "reason": done.reason, "message": done.message}


def _pena_dist_build(body: dict) -> dict:
    """配布用フォルダを作る(合言葉は Rust が確かめてある)。`scripts/make_dist.py` と同じ部品。"""
    from modules.packing_pena_label.app.services import dist_folder
    return dist_folder.reply(body)


def _pena_stop(_body: dict) -> dict:
    """「終了」。止め方は `start_app` が差し込んだもの。"""
    from modules import packing_pena_label
    return {"ok": packing_pena_label.request_shutdown()}


def _pena_incident(body: dict) -> dict:
    """ペナラベルの Rust の処理が失敗した。エラーの記録を作って番号を返す。"""
    from . import incidents
    eid = incidents.new_id()
    incidents.record("server", f"ペナラベル {body.get('path')}: {body.get('why')}"[:300],
                     shown=f"処理に失敗しました(エラー番号 {eid})", eid=eid, facts=body.get("facts") or {})
    return {"error_id": eid}


def _details_forget_located(_body: dict) -> dict:
    """「無い・届かない」の覚えを捨てる(ペナラベルのロット引き・設定の画面が、まだ Python で探すため)。"""
    from . import source_db
    source_db.forget_located()
    return {}


def _details_boot_import_done(_body: dict) -> dict:
    """起動のときの取り込みが終わった(画面を出してよい)。"""
    from modules.packing_details.meisai import data_sync
    data_sync.boot_import_done()
    return {}


def _shell_busy(_body: dict) -> dict:
    """途中で止めると困る処理の名前(資材計算を Python に戻したときだけ)。"""
    import app as app_module
    return {"busy": app_module._busy_labels()}


def _shell_importing(_body: dict) -> dict:
    import app as app_module
    return {"labels": app_module.importing_labels()}


def _shell_wake(body: dict) -> dict:
    """スリープから戻った(梱包明細を Python に戻したときだけ)。"""
    import app as app_module
    app_module.on_wake(float(body["gap"]))
    return {}


def _shell_put_material(body: dict) -> dict:
    """停止の控えから資材計算の作業を戻す(資材計算を Python に戻したときだけ)。"""
    from modules.packing_material_calculation.app import session

    from . import stop_keep
    if str(getattr(session.get(), "LOT", "") or "").strip():
        return {"done": "busy"}
    try:
        session.keep(stop_keep.build_material_state(body["state"]))
    except (TypeError, ValueError) as exc:
        logging.getLogger("coil_packing_tools.stop_keep").warning("資材計算の作業の控えを戻せませんでした: %s", exc)
        return {"done": "broken"}
    return {"done": "done"}


def _shell_refusal(body: dict) -> dict:
    """機能の停止口を断るなら、その返事(統2 を Python に戻したときだけ)。"""
    import app as app_module
    with _app.test_request_context(str(body["path"]), method="POST"):
        refused = app_module._shutdown_refusal(body.get("body") or {})
        return {} if refused is None else {"status": refused[1], "body": refused[0].get_json()}


def _log_status(_body: dict) -> dict:
    """いまのログの様子。`real_dir` は、外枠から見た実際の置き場所。"""
    from . import app_config, logging_utils
    return {**logging_utils.status(), "real_dir": app_config.real_location(logging_utils.log_dir())}


def _log_apply(_body: dict) -> dict:
    """設定を読み直して、ログを書く場所を切り替える。"""
    from . import logging_utils
    logging_utils.apply_settings()
    return _log_status({})


def _incident_screen(body: dict) -> dict:
    """画面(ブラウザ)で起きたエラーの記録を作る。"""
    from . import incidents
    return {"error_id": incidents.record("screen", str(body["title"]), shown="画面でエラーが起きました(記録しました)",
                                         facts=body["facts"], dedup_key=str(body["key"]))}


def _save_setting(body: dict) -> dict:
    """統合アプリの設定を1つ書く(ログの設定もこのファイルに書くので、持ち主は Python。統2 を戻したときだけ)。"""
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
    incidents.record("server", str(body.get("title", ""))[:300], shown=message, eid=eid, facts=body.get("facts") or {})
    return {"error_id": eid, "message": message}


ASKS: Dict[str, Callable[[dict], Any]] = {
    "log": _log,
    "incident": _incident,
    "details.screen": _details_screen,
    "details.export_dir": _details_export_dir,
    "details.boot_import_done": _details_boot_import_done,
    "details.forget_located": _details_forget_located,
    "details.history_sent": _details_history_sent,
    "details.import_note": _details_import_note,
    "details.qa": _details_qa,
    "details.record": _details_record,
    "details.record_status": _details_record_status,
    "details.places": _details_places,
    "details.default_password": _details_default_password,
    "done": _done,
    "pena.context": _pena_context,
    "pena.password": _pena_password,
    "pena.master_changed": _pena_master_changed,
    "pena.results": _pena_results,
    "pena.dist_build": _pena_dist_build,
    "pena.stop": _pena_stop,
    "pena.incident": _pena_incident,
    "material.state": _material_state,
    "material.kept_state": _material_kept_state,
    "material.password": _material_password,
    "save_setting": _save_setting,
    "shell.busy": _shell_busy,
    "shell.importing": _shell_importing,
    "shell.wake": _shell_wake,
    "shell.put_material": _shell_put_material,
    "shell.refusal": _shell_refusal,
    "log.status": _log_status,
    "log.apply": _log_apply,
    "incident.screen": _incident_screen,
}


def answer(name: str, body: dict) -> dict:
    return ASKS[name](body)
