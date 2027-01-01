"""外枠(コイル梱包ツール.exe)からの入口 ── **ポートを使わない**

窓(デスクトップ版)でもブラウザ版(`--browser`)でも、外枠(Rust、`src-tauri/`)がこのプロセスを
子として起動し、**標準入出力**で要求を渡す。ブラウザ版の待ち受け(127.0.0.1)は外枠が持つので、
Python はソケットを1つも開かない。どちらで起こされたかは `common/shell.py`。

    外枠(Rust) ──標準入力──▶ bridge.py ──▶ 統合アプリ(Flask を WSGI として呼ぶだけ)
               ◀──標準出力──

Flask は「URL を関数に振り分ける部品」として使い続ける(3機能と統合画面の経路と、
試験 1,800 件余りがその形で書かれている)。待ち受け(waitress)は使わない。
**静的ファイル(CSS・JS・画像)は外枠が直接返す**(`static_map`。Python を通さない)。

【やりとりの形】1件 = 見出し1行(JSON)+ 本文(見出しの `len` バイト)

    要求  {"id": 7, "method": "POST", "path": "/api/x", "query": "a=1",
           "headers": [["Content-Type", "application/json"], ...], "len": 12}\\n<本文>
    頼み  {"id": 8, "ask": "details.screen", "len": 20}\\n<本文 = JSON>    (Rust に切り替えた機能から。common/rust_link.py)
    応答  {"id": 7, "status": 200, "headers": [[...], ...], "len": 345}\\n<本文>
    知らせ {"event": "quit"}\\n                     (`len` なし。本文なし)

本文を JSON に埋めない(base64 にしない)のは、帳票やラベル(バーコードの SVG)が
大きくなるため。見出しと生のバイト列を分ければ、余計な変換が要らない。

【知らせ】
    started  … 受け付けを始めた(待機画面を出せる)。`static` に静的ファイルの置き場所
    facts    … Rust に切り替えた機能が使う、実際の置き場所と版(`facts`。`static` と一緒に1回)
    kick     … Rust が持ち主の裏の仕事を、いま動かす(`what`。明細の履歴を送る)
    stage    … 準備の何をしているか(`text`)
    ready    … 業務画面を開ける(1回だけ)
    state    … 残っているもの(`left`: 処理中・保存していない入力)と、管理者以外停止中か(`admin_stop`)。
               変わるたびに
    failed   … 起動できない。理由の画面は Python が出し続ける(`message` `hint` `code`)
    existing … 1.2.83 以前のブラウザ版が動いていて止められない(`url` `pid`)
    quit     … 終了してよい(画面の「終了」・閉じる確認を通った)
    fatal    … 起動できず、もう答えない(`message` `hint` `log_dir` `code`)。外枠が理由を画面に出す

【標準出力を守る】
やりとりに使う標準出力へ、ほかの誰かが1文字でも書くと、以降すべてずれる。
そこで**最初に**本物の標準出力を別に取っておき、ファイル記述子 1 は標準エラーへ
付け替える(`print` も C 拡張の出力も標準エラーへ行く)。
"""
from __future__ import annotations

import json
import os
import sys

# **アプリのフォルダに `__pycache__` を作らない**(統合 1.2.64。業務ツール統合ランチャー 1.8.9: ツールのフォルダは
# 更新のたびに丸ごと上書きされる前提)。書き先(ローカル領域の pycache\)が決まるまで書かない。以前は
# `start_app` と `common` を読み込んだ時点で、アプリのフォルダに `__pycache__` ができていた
sys.dont_write_bytecode = True

import threading  # noqa: E402
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from typing import Any, BinaryIO, Callable, Optional

APP_ROOT = Path(__file__).resolve().parent
sys.path.insert(0, str(APP_ROOT))

# 同時に捌く要求の数。統合画面は3機能の画面を同時に開き、それぞれが
# 「操作 + 進み具合 + 心拍」を投げる(ブラウザ版の waitress と同じ 12)
WORKERS = 12

# 1件の本文の上限(壊れた見出しで巨大な読み込みをしないため)
MAX_BODY = 64 * 1024 * 1024

# 外枠がデスクトップ版の画面を読み込む宛先のホスト名(`common/security.BRIDGE_HOSTS`)
DEFAULT_HOST = "app.localhost"


# ==================================================================
# やりとりの形
# ==================================================================
def read_frame(stream: BinaryIO) -> Optional[tuple[dict, bytes]]:
    """1件読む。終わり(相手が閉じた)なら `None`。"""
    line = stream.readline()
    if not line:
        return None
    head = json.loads(line.decode("utf-8"))
    size = int(head.get("len", 0) or 0)
    if size < 0 or size > MAX_BODY:
        raise ValueError(f"本文の長さが不正です: {size}")
    body = b""
    while len(body) < size:
        chunk = stream.read(size - len(body))
        if not chunk:
            raise EOFError("本文の途中で終わりました")
        body += chunk
    return head, body


class FrameWriter:
    """応答と知らせを書く。**1件ずつ丸ごと**書く(複数のスレッドから来る)。"""

    def __init__(self, stream: BinaryIO) -> None:
        self._stream = stream
        self._lock = threading.Lock()

    def write(self, head: dict, body: bytes = b"") -> None:
        head = dict(head)
        if body or "id" in head:
            head["len"] = len(body)
        data = json.dumps(head, ensure_ascii=False).encode("utf-8") + b"\n" + body
        with self._lock:
            self._stream.write(data)
            self._stream.flush()

    def event(self, name: str, **fields: Any) -> None:
        self.write({"event": name, **fields})


def call_wsgi(app: Callable, head: dict, body: bytes) -> tuple[int, list, bytes]:
    """要求1件を WSGI アプリに渡して、応答を丸ごと返す。"""
    import io

    from werkzeug.datastructures import Headers
    from werkzeug.test import EnvironBuilder

    headers = Headers([(str(k), str(v)) for k, v in head.get("headers", [])])
    host = headers.get("Host") or DEFAULT_HOST
    builder = EnvironBuilder(
        path=head.get("path") or "/",
        method=(head.get("method") or "GET").upper(),
        query_string=head.get("query") or "",
        headers=headers,
        base_url=f"http://{host}",
        input_stream=io.BytesIO(body),
        content_length=len(body),
    )
    try:
        environ = builder.get_environ()
    finally:
        builder.close()
    environ["REMOTE_ADDR"] = "127.0.0.1"

    captured: dict[str, Any] = {}

    def start_response(status: str, response_headers: list, exc_info=None):
        captured["status"] = int(status.split(" ", 1)[0])
        captured["headers"] = [[k, v] for k, v in response_headers]
        return lambda data: captured.setdefault("written", []).append(data)

    result = app(environ, start_response)
    try:
        chunks = list(captured.pop("written", [])) + [c for c in result]
    finally:
        close = getattr(result, "close", None)
        if close is not None:
            close()
    return captured.get("status", 500), captured.get("headers", []), b"".join(chunks)


def answer_ask(name: str, body: bytes) -> tuple[int, list, bytes]:
    """外枠(Rust)からの頼み1件。"""
    from common import rust_link
    data = rust_link.answer(name, json.loads(body.decode("utf-8") or "{}"))
    return 200, [["Content-Type", "application/json"]], json.dumps(data, ensure_ascii=False).encode("utf-8")


def static_map(app) -> list:
    """静的ファイルの経路の頭と、そのフォルダ: `[["/details/static/", "<フォルダ>"], ...]`。

    **静的ファイル(CSS・JS・画像・フォント)は外枠(Rust)が直接返す**(Python を通さない)。
    画面を開くたびに3機能で数十本を読むので、Python の手を空ける。正本は Flask の
    登録(`*.static` の経路)── 機能を足しても、ここを直さずに済む。
    返し方(控えてよい期間)は `common/security.apply_cache_policy` と同じにする。
    """
    out = []
    for rule in app.url_map.iter_rules():
        if not (rule.endpoint == "static" or rule.endpoint.endswith(".static")):
            continue
        head = rule.rule.split("<", 1)[0]
        if rule.endpoint == "static":
            folder = app.static_folder
        else:
            bp = app.blueprints.get(rule.endpoint.rsplit(".", 1)[0])
            folder = getattr(bp, "static_folder", None)
        if head.endswith("/") and folder:
            out.append([head, str(Path(folder).resolve())])
    # 長い頭から(`/details/static/` を `/static/` より先に見る)
    return sorted(out, key=lambda pair: -len(pair[0]))


# ==================================================================
# サーバ(待ち受けの代わり)
# ==================================================================
def _protect_stdout() -> BinaryIO:
    """本物の標準出力を取っておき、記述子 1 は標準エラーへ向ける。"""
    proto = os.fdopen(os.dup(sys.stdout.fileno()), "wb", buffering=0)
    sys.stdout.flush()
    os.dup2(sys.stderr.fileno(), sys.stdout.fileno())
    sys.stdout = sys.stderr
    return proto


def make_server_class():
    """`server.AppServer` を受け継ぐ。**段・準備完了・失敗の伝え方は共通**。

    違うのは「どう待ち受けて、どう止めるか」だけ。ここで遅れて読むのは、
    `server` が統合アプリを読むので、標準出力を守ったあとにしたいから。
    """
    from common import app_config, control_state, rust_link, shell
    from server import AppServer

    class BridgeServer(AppServer):
        def __init__(self, mode: str, token: str, writer: FrameWriter,
                     reader: BinaryIO) -> None:
            # **受け付けを始める前に、この(主)スレッドで読み込み終えておく。**
            # 1件目の要求は本体(Flask)を組み立てている最中に届く。2つの
            # スレッドが werkzeug を同時に読み始めると、片方が読みかけの
            # モジュールを掴んで落ちる(python-web-tools で起きた)
            import werkzeug  # noqa: F401
            import werkzeug.datastructures  # noqa: F401
            import werkzeug.test  # noqa: F401
            super().__init__(mode, shell.port(), token=token)
            self.writer = writer
            self.reader = reader
            self.url = (f"http://{app_config.host()}:{self.port}/" if self.port
                        else f"http://{DEFAULT_HOST}/")
            self._told_ready = False
            self.static_map: list = []
            rust_link.connect(self.tell)

        def tell(self, event: str, **fields: Any) -> None:
            """外枠へ知らせる。外枠が先に終わっていれば何もしない。"""
            try:
                self.writer.event(event, **fields)
            except (BrokenPipeError, OSError):
                pass

        def build(self) -> None:
            super().build()
            # 窓の画面は外枠の中だけの宛先(app.localhost)から来る。Host の確認に宛先名を足し、
            # 窓まわりのスクリプト(desktop.js)を差し込む。ブラウザ版ではどちらもしない
            self.app.config["BRIDGE"] = shell.kind() != shell.BROWSER
            # 窓はポートを使わない。3機能の「このアプリについて」などは 0 を「なし」と出す
            self.app.config["PORT"] = self.port
            self.tell("static", static=static_map(self.app))
            self.tell("facts", facts=rust_link.facts(self.app))

        def mark_stage(self, stage: str, key: str = "prepare") -> None:
            super().mark_stage(stage, key)
            self.tell("stage", text=stage, key=key)

        def mark_error(self, message: str) -> None:
            super().mark_error(message)
            self.tell("trouble", message=message)

        def mark_ready(self, ready: bool = True, *, stage: str = "起動完了") -> None:
            super().mark_ready(ready, stage=stage)
            if ready and self.app is not None and not self._told_ready:
                self._told_ready = True
                # 残っているものを先に(ready を受けてすぐ --status を呼ばれても食い違わない)
                # 持ち主が Rust なら、外枠が自分で確かめる
                if not rust_link.owns("統2"):
                    self.tell("state", left=control_state.left(), admin_stop=control_state.admin_stop())
                self.tell("ready", text=stage)

        def mark_failed(self, message: str, *, code: str = "internal") -> None:
            super().mark_failed(message, code=code)
            self.tell("failed", message=message, hint="", code=code)

        def serve_forever(self) -> None:
            """標準入力から要求を読み、別スレッドで答える。相手が閉じたら終わる。"""
            from common.logging_utils import get_logger
            log = get_logger("coil_packing_tools", "bridge")
            pool = ThreadPoolExecutor(max_workers=WORKERS, thread_name_prefix="bridge")

            def answer(head: dict, body: bytes) -> None:
                try:
                    if "ask" in head:
                        status, headers, data = answer_ask(head["ask"], body)
                    else:
                        status, headers, data = call_wsgi(self.wsgi, head, body)
                except Exception as exc:          # noqa: BLE001 - 1件の失敗で止めない
                    log.exception("要求を処理できませんでした: %s", head.get("path") or head.get("ask"))
                    status, headers = 500, [["Content-Type", "text/plain; charset=utf-8"]]
                    data = f"内部エラー: {exc}".encode("utf-8")
                try:
                    self.writer.write({"id": head.get("id"), "status": status,
                                       "headers": headers}, data)
                except (BrokenPipeError, OSError):
                    pass                          # 外枠が先に終わった

            log.info("外枠からの要求を受け付けます(ポートは使いません)")
            self.writer.event("started")
            watch = control_state.start(
                lambda left, admin_stop: self.writer.event("state", left=left, admin_stop=admin_stop))
            try:
                while not self._stop_requested:
                    try:
                        frame = read_frame(self.reader)
                    except (ValueError, EOFError) as exc:
                        log.error("要求を読めませんでした: %s", exc)
                        break
                    if frame is None:
                        log.info("外枠が閉じました")
                        break
                    pool.submit(answer, *frame)
            finally:
                watch.set()
                pool.shutdown(wait=True, cancel_futures=False)
                self._stop_requested = True
                self._stopped.set()

        def stop(self) -> None:
            """終了してよいことを外枠へ知らせる。外枠が標準入力を閉じて終わる。"""
            with self._stop_lock:
                if self._stop_requested:
                    return
                self._stop_requested = True
            self.tell("quit")
            self._stopped.set()

    return BridgeServer


# ==================================================================
# 入口
# ==================================================================
def main(argv: Optional[list[str]] = None) -> int:
    proto = _protect_stdout()
    writer = FrameWriter(proto)
    reader = sys.stdin.buffer

    import start_app
    from common import shell

    def fatal(error: "start_app.StartupError") -> int:
        try:
            from common import app_config, logging_utils
            # 外枠(exe)は Python の外。実際に置かれている場所を知らせる(Store の Python)
            log_dir = app_config.real_location(logging_utils.log_dir())
        except Exception:                         # noqa: BLE001 - 失敗の報告で失敗しない
            log_dir = ""
        try:
            start_app.log().error("起動に失敗: %s / %s", error, error.hint)
        except Exception:                         # noqa: BLE001
            pass
        writer.event("fatal", message=str(error), hint=error.hint, log_dir=log_dir, code=error.code)
        return 1

    if shell.diagnostic():
        from common import logging_utils
        logging_utils.set_diagnostic(True)
    try:
        start_app.run_environment_checks(bridge=True)
    except start_app.StartupError as exc:
        exc.code = "config_error"
        return fatal(exc)
    try:
        return start_app.start_bridge(
            os.environ.get("COIL_PACKING_TOOLS_MODE", start_app.AUTO),
            token=os.environ.get("COIL_PACKING_TOOLS_TOKEN", ""),
            server_factory=lambda mode, token: make_server_class()(
                mode, token, writer, reader),
            on_existing=lambda url, pid: writer.event("existing", url=url, pid=pid))
    except start_app.StartupError as exc:
        return fatal(exc)
    except Exception as exc:                      # noqa: BLE001 - 理由を外枠へ渡す
        return fatal(start_app.StartupError(f"起動中に思わぬエラー: {exc}",
                                            "ログを確認してください。"))


if __name__ == "__main__":
    raise SystemExit(main())
