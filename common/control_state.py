"""止めてよいかの判定(連携契約 v1 §6)── 処理中・保存していない入力・管理者以外停止モード

外枠(Rust)の `--stop` と、外枠の状態(`--status` の busy)は、ここで決めた答えを使う。

【保存していない入力をどう知るか】
統合画面は、3機能の画面に訊いた「保存していない入力」(`window.cptUnsaved()`)を心拍に添えて送る。
変わったら約1秒で送り直し、裏に回るとき・閉じるときにも送る。**外から止める頼みが来ても、画面に
確認の窓は出さない**(だれも見ていない画面で止まり続けるため)。残っていれば 3 で断り、名前を返す。

    画面が閉じた(合図が来た)        その画面の入力はもう無い
    表の画面が3分・裏の画面が12時間、音沙汰なし   閉じたとみなす(契約 §10)
    窓(デスクトップ版)の画面が黙った   分からないので止めない(3)

スリープしていた時間は数えない(見張りの刻みが飛んだら、そこから数え直す)。
"""
from __future__ import annotations

import sys
import threading
import time
from typing import Any, Callable, Iterable, Optional

from common import idle_exit, shell
from common.logging_utils import get_logger

log = get_logger("coil_packing_tools", "control_state")

#: 止めてよい / 止めない(処理中・未保存)/ 止められない。外枠の終了コードと同じ
STOP, REFUSE, FAIL = 0, 3, 1

TICK_SEC = 1.0

UNKNOWN_MESSAGE = "画面が答えないので、保存していない入力があるか分かりません。窓を確かめてください"


class _Page:
    __slots__ = ("at", "hidden", "labels", "fields")

    def __init__(self) -> None:
        self.at = 0.0
        self.hidden = False
        self.labels: list = []
        self.fields: list = []

    def live(self, now: float) -> bool:
        return now - self.at < (idle_exit.HIDDEN_SEC if self.hidden else idle_exit.IDLE_SEC)


_lock = threading.Lock()
_pages: dict = {}
#: 閉じた合図が来た画面。閉じる途中の「裏に回った」合図は**あとから届く**ので、それで生き返らせない
_closed: dict = {}
_ever = False
_stopping = False
_last_tick: Optional[tuple] = None


def page(client: str, *, hidden: Optional[bool] = None, leaving: bool = False, replaces: str = "",
         labels: Optional[Iterable[Any]] = None, fields: Optional[Iterable[Any]] = None) -> None:
    """画面の合図(`/api/alive`)。`labels` が None なら、入力の有無は前のまま。"""
    global _ever
    client = str(client or "")[:64]
    if not client:
        return
    with _lock:
        if replaces:
            _pages.pop(str(replaces)[:64], None)
        if leaving:
            _pages.pop(client, None)
            _closed.pop(client, None)
            _closed[client] = True
            while len(_closed) > idle_exit.MAX_SCREENS:
                del _closed[next(iter(_closed))]
            return
        if client in _closed:
            if hidden is not False:
                return
            del _closed[client]                       # 表の心拍が来た = 開き直された(戻るボタンなど)
        _ever = True
        if client not in _pages and len(_pages) >= idle_exit.MAX_SCREENS:
            del _pages[min(_pages, key=lambda k: _pages[k].at)]
        p = _pages.setdefault(client, _Page())
        p.at = time.monotonic()
        if hidden is not None:
            p.hidden = hidden
        if labels is not None:
            p.labels = [str(x)[:200] for x in list(labels)[:50]]
            p.fields = [{k: str(f.get(k, ""))[:300] for k in ("screen", "label", "value")}
                        for f in list(fields or [])[:200] if isinstance(f, dict)]


def unsaved(*, live_only: bool = True) -> list:
    """保存していない入力の名前。`live_only=False` なら、黙ってしまった画面のものも数える。"""
    now = time.monotonic()
    out: list = []
    with _lock:
        for p in _pages.values():
            if live_only and not p.live(now):
                continue
            out += [n for n in p.labels if n not in out]
    return out


def held() -> bool:
    """自分から終わる前に待つか。**閉じた合図の無い画面に入力が残っていれば待つ**(契約 §6)。"""
    return bool(unsaved(live_only=False))


def values() -> tuple:
    """(名前, 打っていた値)。強制で止める前の控え用(古くても使う)。"""
    names: list = []
    found: list = []
    with _lock:
        for p in _pages.values():
            names += [n for n in p.labels if n not in names]
            found += p.fields
    return names, found


def live_pages() -> int:
    now = time.monotonic()
    with _lock:
        return sum(1 for p in _pages.values() if p.live(now))


def stopping() -> bool:
    """外から止めると決めたか(ブラウザ版の画面が「終了しました」に替わるために聞く)。"""
    return _stopping


def _busy() -> list:
    app = sys.modules.get("app")
    return list(app._busy_labels()) if app is not None and hasattr(app, "_busy_labels") else []


def left() -> list:
    return unsaved() + _busy()


def admin_stop() -> bool:
    """この PC が管理者以外停止のお願いを受けているか(メモリだけを見る)。"""
    mod = sys.modules.get("common.remote_stop")
    get = getattr(mod, "get", None)                   # 起動の途中は、まだ読み込みかけのことがある
    watcher = get() if get is not None else None
    return watcher is not None and watcher.request is not None


def decide(force: bool) -> tuple:
    """外から止める頼みへの答え `(コード, 1行の理由)`。

    管理者以外停止モード中は、ふつうの停止は断る(3)。`force` のときだけ、打ちかけの控えを
    残してから止める。控えを残せなければ止めずに 1(止めると入力が消える)。
    """
    from common import remote_stop, stop_keep

    refusal = remote_stop.stop_bat_refusal()
    if force:
        if refusal or admin_stop():
            ok, saved = stop_keep.save()
            if not ok:
                return FAIL, ("管理者以外停止モード中で、保存していない入力の控えを残せないので止めませんでした"
                              f"(控えの場所: {stop_keep.keep_dir()})")
            if saved:
                return STOP, f"控えに残して終了します: {'、'.join(saved)}"
        return STOP, "終了します"
    if refusal:
        return REFUSE, refusal
    names = unsaved()
    if names:
        return REFUSE, f"保存していない入力があります: {'、'.join(names)}"
    running = _busy()
    if running:
        return REFUSE, f"処理中です: {'、'.join(running)}"
    if shell.kind() == shell.DESKTOP and _ever and not live_pages():
        return REFUSE, UNKNOWN_MESSAGE
    return STOP, "終了します"


def answer(force: bool) -> dict:
    """`decide` の答えを外枠へ返す形で。止めると決めたら、画面にも分かるようにする。"""
    global _stopping
    code, message = decide(force)
    log.info("外からの停止の頼み(force=%s): %s %s", force, code, message)
    if code == STOP:
        _stopping = True
    pages = live_pages() if shell.kind() == shell.BROWSER else 0
    return {"ok": True, "code": code, "message": message, "pages": pages}


# ------------------------------------------------------------------
# 外枠へ知らせ続ける(--status の busy。Python が答えなくなったときの最後の様子にもなる)
# ------------------------------------------------------------------
def skip_sleep(wall: Optional[float] = None, mono: Optional[float] = None) -> bool:
    """見張りの刻みが飛んでいたら(スリープ)、画面の音沙汰を数え直す。飛んでいたら True。"""
    global _last_tick
    wall = time.time() if wall is None else wall
    mono = time.monotonic() if mono is None else mono
    last, _last_tick = _last_tick, (wall, mono)
    if last is None or max(wall - last[0], mono - last[1]) < idle_exit.WAKE_GAP_SEC:
        return False
    with _lock:
        for p in _pages.values():
            p.at = mono
    return True


def start(report: Callable[[list, bool], None]) -> threading.Event:
    """変わるたびに `report(残っているもの, 管理者以外停止中か)` を呼ぶ。返した Event を立てると止まる。"""
    global _halt
    halt = _halt = threading.Event()

    def loop() -> None:
        last: Any = None
        while not halt.is_set():
            try:
                skip_sleep()
                now = (left(), admin_stop())
                if now != last:
                    report(*now)
                    last = now
            except OSError:
                return                                # 外枠が先に終わった
            except Exception:                         # noqa: BLE001 - 見張りは止めない
                log.exception("様子を確かめられませんでした(次に確かめます)")
            halt.wait(TICK_SEC)

    threading.Thread(target=loop, name="control-state", daemon=True).start()
    return halt


_halt: Optional[threading.Event] = None


def hand_over() -> None:
    """見張りを外枠(Rust)に渡す。ここから先、残っているものを知らせるのは Rust だけ。"""
    if _halt is not None:
        _halt.set()


def reset() -> None:
    """試験用。"""
    global _ever, _stopping, _last_tick
    with _lock:
        _pages.clear()
        _closed.clear()
    _ever = _stopping = False
    _last_tick = None
