"""画面が居なくなったら終わる (基盤仕様書 2.8「自動終了」)

【統合版で採ったもの】
梱包明細と資材計算の両方に同名のモジュールがあった。中身はほぼ同じで、
違いは「PCのスリープから戻ったこと」の見つけ方だけ:

    資材計算 … 見張りの刻み(単調時計)が `SUSPEND_SEC` 以上飛んだら
    梱包明細 … 壁時計と単調時計の**両方**で測り、どちらかが飛んだら。
              戻ったことを外へ知らせる口(`on_wake`)も持つ

単調時計は OS によってスリープ中に進んだり進まなかったりする(Linux は
進まない、Windows は進むことがある)ので、両方で測る梱包明細のほうを採る。
資材計算の呼び名(`_notice_suspend` / `SUSPEND_SEC`)は別名で残してある。

**見張りはプロセスに1つ。** 3機能の画面はどれも同じ見張りへ心拍を送る
(統合画面の外枠も送る)。**生き死には画面ごとに持ち**(下の 6.)、1枚でも
生きている画面があれば終わらない。
ペナラベルは移植元に自動終了が無かった(「使っている間は止まらない」)。
同じプロセスに同居するので統合版ではこの見張りに従うが、**別のタブで開いた
3機能の画面(帳票・印刷ビュー)も自分で心拍を送る**(統合アプリが差し込む
`static/js/tab_alive.js`)ので、使っている間は終わらない。統合画面と
別のタブを全部閉じたら終わる。

【なぜ要るのか】
このアプリに窓はありません。見えているのはブラウザのタブだけなので、
**タブを閉じたら終わったつもりになります。** ところが Python は動いた
ままで、次に起動すると多重起動の判定が「すでに起動しています」と答え、
古いプロセスのブラウザが開きます ── 入れ替えたはずの新しい版が、
いつまでも動きません。

【どう決めるか】
画面が一定の間隔で心拍(`POST /api/alive`)を送ります。**途切れたら
誰も見ていない**と判断して終わります。タブを閉じたことは
`sendBeacon` で即座に伝わるので、たいていは待たずに終わります。

【間違って落とさないための3つ】
1. **猶予を置く。** 画面の作り直し(再読込・画面遷移)でも心拍は
   一瞬途切れます。閉じた合図が来ても `GRACE_SEC` は待ち、そのあいだに
   心拍が戻れば取り消します
2. **処理中・保存していない入力があるときは落とさない。** 取り込みの途中で
   終わると、DBが中途半端な状態で残ります(`/api/shutdown` と同じ判断を使う)
3. **1度も繋がっていなければ落とさない。** `--no-browser` で立てて
   おく使い方(検証・並行運用)を巻き添えにしません
4. **裏に回った画面の心拍は待たない。** ブラウザは裏に回ったタブの
   タイマーを間引く(Chrome は5分を過ぎると1分に1回、Edge のスリープ
   タブは完全に止める)。画面は裏に回るとき合図(`hidden`)を送るので、
   12時間(`HIDDEN_SEC`)は「心拍が無い」ことを理由に落とさない。
   **閉じた合図(`leaving`)は裏でも効く** ── 裏のまま閉じても終わる
5. **スリープから戻った直後に落とさない。** 止まっていた時間をまとめて
   「心拍なし」と数えると、画面の心拍が届く前に終わってしまう(実測)。
   見張りの刻みが大きく飛んだら、スリープから戻ったとみなして数え直す。
   **戻ったあとは、どれかの画面から心拍が1回届くまで「心拍が無い」ことを理由に
   終わらない**(統合 1.2.56)。以前は数え直した当時の 90 秒だけ待っていたので、ブラウザの
   タブが休止したまま・戻りが遅いと間に合わずに終わっていた(実ブラウザで再現。
   ほかのツールでも起きた)。心拍が届いたら、そこから全部の画面を数え直す。
   閉じた合図(`leaving`)はそのあいだも効く
7. **確認の窓のあいだも落とさない。** confirm / alert / prompt が出ているあいだは
   画面の JavaScript が止まり心拍も止まる。画面は出す前に「裏に回った」と同じ合図
   (`reason: dialog`)を送り、閉じたら戻す(`static/js/shell.js` `tab_alive.js`。
   統合 1.2.56。印刷の窓は統合 1.2.20 から同じ扱い)
6. **別のタブの画面を巻き添えにしない。** 3機能とも印刷は別のタブで開く
   (梱包明細の帳票・ペナラベルの印刷ビュー・資材計算のチェックリストと発注票)。
   画面は名乗り(`client`)を付けて心拍を送り、見張りは**画面ごとに**生き死にを
   持つ。1枚でも生きていれば終わらない ── 外枠のタブを閉じても、開いたままの
   帳票は使える(帳票で書き足した値の保存・発注票の再表示もサーバが要る)

【裏のまま二度と戻らなかったら】
裏に回ったままブラウザが落ちると、閉じた合図が来ないので、12時間たつまで終わらない。
それでも困らない: 次に `Start.vbs` を押すと、動いている方の画面をそのまま開く。
止めたいときは `stop.bat`。**裏で誤って終わるより、ずっと害が小さい。**
"""
from __future__ import annotations

import threading
import time
from typing import Callable, Optional

from .logging_utils import get_logger

log = get_logger("coil_packing_tools", "idle_exit")

# 心拍が途切れてから終わるまで(秒)。**表の画面は3分、裏の画面は12時間**(連携契約 v1 §10。
# 統合 1.3.0。以前は表 90 秒・裏は無期限)。スリープしていた時間は数えない(`check_wake`)
IDLE_SEC = 180.0
HIDDEN_SEC = 12 * 60 * 60.0

# 「閉じました」を受けてから終わるまで(秒)。
# 再読込でも閉じた合図は飛ぶので、戻ってくるぶんを待つ
GRACE_SEC = 8.0

# 画面が心拍を送る間隔(ミリ秒)。画面へ渡す値の出どころはここ1つ
HEARTBEAT_MS = 20_000

# 見張る間隔(秒)
TICK_SEC = 2.0

# 見張りの刻みがこれ以上飛んだら、**スリープ(または長い停止)から戻った**
# とみなす。刻みは2秒なので、15秒も飛ぶのは止まっていたときだけ
WAKE_GAP_SEC = 15.0
# 資材計算での呼び名。値は同じもの
SUSPEND_SEC = WAKE_GAP_SEC


#: 名乗らない画面の呼び名。梱包明細・資材計算の画面(統合画面の中の iframe)は
#: 名乗らずに送ってくる。**名乗らないものは全部で1枚**として数える
#: (移植元と同じ数え方。中の iframe は外枠と同じ文書の中で生き死にする)
ANONYMOUS = ""

#: 覚えておく画面の数の上限。名乗った画面は開くたびに新しい名前になるので、
#: 閉じた合図が届かなかった画面が溜まり続けないようにする
MAX_SCREENS = 64


class _Screen:
    """1枚の画面の生き死に。"""

    __slots__ = ("seen", "leaving_at", "hidden")

    def __init__(self) -> None:
        self.seen: Optional[float] = None       # 最後の心拍。None = まだ1度も
        self.leaving_at: Optional[float] = None
        # 画面が裏に回っているか。裏では心拍が間引かれるので待たない
        self.hidden = False


class IdleWatch:
    """画面の生き死にを見て、**全部の画面が**居なくなったら止める。

    【画面ごとに数える理由(統合版)】
    移植元は画面が1枚だったので、生き死にを1つだけ持っていた。統合版では
    外枠のタブのほかに、ペナラベルの印刷ビューが**別のタブ**で開く。
    1つだけで持つと、どちらかのタブを閉じた合図で、開いている他方ごと
    終わってしまう。そこで画面が名乗った名前(`client`)ごとに持ち、
    **1枚でも生きていれば終わらない**ようにする。名乗らない画面は
    `ANONYMOUS` の1枚として、移植元と同じに数える。
    """

    def __init__(self, stop: Callable[[], None],
                 busy: Callable[[], bool],
                 *, idle_sec: float = IDLE_SEC,
                 grace_sec: float = GRACE_SEC,
                 tick_sec: float = TICK_SEC,
                 wake_gap_sec: float = WAKE_GAP_SEC,
                 hidden_sec: float = HIDDEN_SEC,
                 held: Optional[Callable[[], bool]] = None,
                 on_wake: Optional[Callable[[float], None]] = None) -> None:
        self._stop = stop
        self._busy = busy
        # 保存していない入力が残っているか(閉じた合図の無い画面)
        self._held = held
        self.idle_sec = idle_sec
        self.hidden_sec = hidden_sec
        self.grace_sec = grace_sec
        self.tick_sec = tick_sec
        self.wake_gap_sec = wake_gap_sec
        self._on_wake = on_wake

        self._lock = threading.Lock()
        # 名乗った名前 → その画面。1度も心拍が無ければ空
        self._screens: dict[str, _Screen] = {}
        # 見張りの前回の刻み(壁時計・単調時計)。飛びを測ってスリープを知る
        self._last_wall: Optional[float] = None
        self._last_mono: Optional[float] = None
        # スリープから戻って、まだどの画面からも心拍が届いていない(統合 1.2.56)。
        # このあいだは「心拍が無い」ことを理由に終わらない
        self._after_wake = False
        self._done = threading.Event()
        self._thread: Optional[threading.Thread] = None

    # -- 名乗らない画面(移植元の呼び名。試験が直接触る) -----------------
    def _anon(self) -> _Screen:
        s = self._screens.get(ANONYMOUS)
        if s is None:
            s = self._screens[ANONYMOUS] = _Screen()
        return s

    @property
    def _seen(self) -> Optional[float]:
        s = self._screens.get(ANONYMOUS)
        return None if s is None else s.seen

    @_seen.setter
    def _seen(self, value: Optional[float]) -> None:
        self._anon().seen = value

    @property
    def _leaving_at(self) -> Optional[float]:
        s = self._screens.get(ANONYMOUS)
        return None if s is None else s.leaving_at

    @_leaving_at.setter
    def _leaving_at(self, value: Optional[float]) -> None:
        self._anon().leaving_at = value

    @property
    def _hidden(self) -> bool:
        s = self._screens.get(ANONYMOUS)
        return False if s is None else s.hidden

    @_hidden.setter
    def _hidden(self, value: bool) -> None:
        self._anon().hidden = value

    # -- 画面から ------------------------------------------------------
    def beat(self, *, hidden: Optional[bool] = None,
             keep_leaving: bool = False, client: str = ANONYMOUS) -> None:
        """画面が生きている。**閉じた合図も取り消す**(再読込のとき)。

        `hidden` は画面が今どちらに居るか(裏 True / 前 False)。None なら
        変えない。

        `keep_leaving` なら閉じた合図を取り消さない。**「裏に回った」と
        いう合図は、閉じた合図を取り消してはいけない。** タブを閉じると
        ブラウザは「裏に回った」と「閉じた」を両方送り、届く順は決まって
        いない。後から来た「裏に回った」で取り消すと、閉じたのに終わらない
        (試験で見つかった)。

        `client` は画面の名乗り。名乗らなければ `ANONYMOUS` の1枚。
        """
        client = _client_name(client)
        with self._lock:
            s = self._screens.get(client)
            if s is None:
                self._forget_oldest()
                s = self._screens[client] = _Screen()
                if client:
                    log.info("画面が開きました: %s(見ている画面 %d 枚)",
                             client, len(self._screens))
            now = time.monotonic()
            if self._after_wake:
                # スリープから戻って最初の心拍。ブラウザが動き出したので、ここから全部の画面を
                # 数え直す(まだ心拍の届かない画面にも、いつもの待ち時間を与える)
                self._after_wake = False
                for other in self._screens.values():
                    if other.seen is not None:
                        other.seen = now
                log.info("スリープから戻って最初の心拍が届きました%s。ここから心拍を待つ時間を数えます",
                         f"({client})" if client else "")
            s.seen = now
            if not keep_leaving:
                s.leaving_at = None
            if hidden is not None and hidden != s.hidden:
                s.hidden = hidden
                log.info("画面%sが%sに回りました%s", f"({client})" if client else "",
                         "裏" if hidden else "前",
                         "(心拍が止まっても終了しません)" if hidden else "")

    def _forget_oldest(self) -> None:
        """覚えている画面が多すぎたら、いちばん長く音沙汰の無いものを忘れる。"""
        while len(self._screens) >= MAX_SCREENS:
            oldest = min(self._screens, key=lambda k: self._screens[k].seen or 0.0)
            del self._screens[oldest]

    @property
    def after_wake(self) -> bool:
        """スリープから戻って、まだどの画面からも心拍が届いていないか。"""
        with self._lock:
            return self._after_wake

    @property
    def hidden(self) -> bool:
        """名乗らない画面が裏に回っているか(移植元の呼び名)。"""
        with self._lock:
            return self._hidden

    def screens(self) -> dict[str, dict]:
        """いま覚えている画面(診断・試験用)。"""
        now = time.monotonic()
        with self._lock:
            return {k: {"hidden": s.hidden,
                        "since_beat": None if s.seen is None else round(now - s.seen, 1),
                        "leaving": s.leaving_at is not None}
                    for k, s in self._screens.items()}

    def forget(self, client: str) -> bool:
        """その画面をすぐ忘れる(**同じタブで開き直された**とき)。忘れたら True。

        ブラウザは裏に回したタブを休ませ、長くなると**捨てる**(Chrome のメモリセーバー・
        Edge のタブのスリープ)。捨てるときは何の合図も来ないので、その画面は「裏に
        回ったまま」で残り、裏の画面は心拍が途切れても数え続けるため、あとで全部を
        閉じても自分で終わらなかった(通し試験で見つかった)。戻ってきたタブは読み直され、
        新しい名乗りで開く。そのとき前の名乗りを言ってくるので、ここで忘れる。
        名乗らない画面(`ANONYMOUS`)は忘れない(3機能の iframe が共有している)。
        """
        client = _client_name(client)
        if not client:
            return False
        with self._lock:
            gone = self._screens.pop(client, None) is not None
        if gone:
            log.info("画面(%s)は同じタブで開き直されたので、数えるのをやめます", client)
        return gone

    def leaving(self, client: str = ANONYMOUS) -> None:
        """画面が閉じた(`sendBeacon`)。猶予のあとでその画面を忘れる。

        裏に回っていたかどうかに関わらず効く(裏のまま閉じることもある)。
        **他の画面が生きていれば終わらない。**
        """
        client = _client_name(client)
        with self._lock:
            s = self._screens.get(client)
            if s is None or s.seen is None:
                return                          # 1度も繋がっていない
            s.leaving_at = time.monotonic()
            # 同じときに閉じている画面(ブラウザごと閉じたとき)は数えない
            others = sum(1 for k, o in self._screens.items()
                         if k != client and o.seen is not None and o.leaving_at is None)
        if others:
            log.info("画面%sが閉じました。ほかに %d 枚開いているあいだは終了しません",
                     f"({client})" if client else "", others)
        else:
            log.info("画面が閉じました。%.0f秒 待って終了します", self.grace_sec)

    # -- 見張り --------------------------------------------------------
    def start(self) -> None:
        if self._thread is not None:
            return
        self._thread = threading.Thread(target=self._loop, name="idle-watch",
                                        daemon=True)
        self._thread.start()
        log.info("自動終了の見張りを始めました(無通信 %.0f秒 / 閉じたら %.0f秒)",
                 self.idle_sec, self.grace_sec)

    def cancel(self) -> None:
        self._done.set()

    def _loop(self) -> None:
        waiting = False
        while not self._done.wait(self.tick_sec):
            # **先にスリープを疑う。** 止まっていた時間を「心拍なし」と
            # 数えてから気づいても遅い
            self.check_wake()
            why = self.overdue()
            if why is None:
                waiting = False
                continue
            if self._busy():
                # **処理中は落とさない。** 取り込みの途中で終わると、
                # DBが中途半端な状態で残る。終わればまた見に来る
                log.info("誰も見ていませんが、処理中なので待ちます")
                continue
            if self._held is not None and self._held():
                if not waiting:
                    log.info("誰も見ていませんが、保存していない入力があるので、終了せずに待ちます")
                waiting = True
                continue
            log.info("誰も見ていないので終了します(%s)", why)
            self._done.set()
            self._stop()
            return

    def check_wake(self, *, wall: Optional[float] = None,
                   mono: Optional[float] = None) -> float:
        """見張りの刻みが飛んでいたら、スリープから戻ったとみなす。

        飛んだ秒数を返す(飛んでいなければ 0)。

        **壁時計と単調時計の両方で測る。** 単調時計は OS によって
        スリープ中に進んだり進まなかったりする(Linux は進まない、
        Windows は進むことがある)。壁時計は必ず進む。どちらかが大きく
        飛べば止まっていた。時計を手で進めたときも飛んで見えるが、
        心拍を待つ時間が1回ぶん延びるだけで害は無い。
        """
        wall = time.time() if wall is None else wall
        mono = time.monotonic() if mono is None else mono
        with self._lock:
            last_wall, last_mono = self._last_wall, self._last_mono
            self._last_wall, self._last_mono = wall, mono
            if last_wall is None or last_mono is None:
                return 0.0
            gap = max(wall - last_wall, mono - last_mono) - self.tick_sec
            if gap < self.wake_gap_sec:
                return 0.0
            # 止まっていた時間は数えない。**どの画面もここから数え直す**
            for s in self._screens.values():
                if s.seen is not None:
                    s.seen = mono
                s.leaving_at = None
            # 画面の心拍が1回届くまでは、心拍が無いことを理由に終わらない(統合 1.2.56)
            self._after_wake = any(s.seen is not None for s in self._screens.values())
        log.info("スリープ(または長い停止)から戻りました(約%.0f秒)。"
                 "画面の心拍が届くまで終了しません", gap)
        if self._on_wake is not None:
            try:
                self._on_wake(gap)
            except Exception:                   # noqa: BLE001 - 見張りは止めない
                log.exception("スリープからの戻りの後始末に失敗しました")
        return gap

    # 資材計算での呼び名(試験が使う)。中身は `check_wake`
    def _notice_suspend(self) -> float:
        return self.check_wake()

    def _gone(self, s: _Screen, now: float) -> Optional[str]:
        """その画面が居なくなったか。居なくなっていれば理由。"""
        if s.seen is None:
            return None
        # **閉じた合図は裏でも効く。** 裏のままタブを閉じても終わる
        if s.leaving_at is not None and now - s.leaving_at >= self.grace_sec:
            return "画面が閉じられました"
        if self._after_wake:
            # スリープから戻って、まだどの画面の心拍も届いていない。ブラウザが動き出すのを待つ
            return None
        if s.hidden:
            # 裏に回っている。心拍が止まるのはブラウザの間引きで、画面は閉じられていない。
            # それでも長く戻らなければ、閉じた合図を出せずに消えたとみなす
            return (f"裏に回ったまま {self.hidden_sec / 3600:.0f}時間 心拍がありません"
                    if now - s.seen >= self.hidden_sec else None)
        if now - s.seen >= self.idle_sec:
            return f"{self.idle_sec:.0f}秒 心拍がありません"
        return None

    def overdue(self) -> Optional[str]:
        """終わってよいか。よければ理由、まだなら `None`。

        **1枚でも生きている画面があれば終わらない。** 居なくなった画面は
        ここで忘れる(次に心拍が来れば、また数える)。
        """
        now = time.monotonic()
        with self._lock:
            live = [k for k, s in self._screens.items() if s.seen is not None]
            if not live:
                # 1度も繋がっていない。`--no-browser` で立てておく使い方を
                # 巻き添えにしない
                return None
            gone = {k: why for k in live
                    if (why := self._gone(self._screens[k], now)) is not None}
            if len(gone) < len(live):
                for k in gone:
                    del self._screens[k]
                if gone:
                    # 残りの名前と裏かどうかも出す(全部閉じても終わらないときの手がかり。統合 1.2.75)
                    left = ", ".join(f"{k or '名乗らない画面'}{'(裏)' if v.hidden else ''}"
                                     for k, v in self._screens.items())
                    log.info("画面を %d 枚見送りました(残り %d 枚: %s)",
                             len(gone), len(self._screens), left)
                return None
        # 全部居なくなった。閉じた画面があればそれを理由にする
        reasons = list(gone.values())
        return "画面が閉じられました" if "画面が閉じられました" in reasons else reasons[0]


def _client_name(client: object) -> str:
    """画面の名乗りを、覚えてよい形にする(長さ・文字を絞る)。"""
    if not isinstance(client, str):
        return ANONYMOUS
    name = "".join(ch for ch in client[:64] if ch.isalnum() or ch in "-_.")
    return name


# ------------------------------------------------------------------
# プロセスに1つ
# ------------------------------------------------------------------
_watch: Optional[IdleWatch] = None
_lock = threading.Lock()


def install(stop: Callable[[], None], busy: Callable[[], bool],
            **kwargs) -> IdleWatch:
    """見張りを1つ立てる。2度呼んでも1つ。"""
    global _watch
    with _lock:
        if _watch is None:
            _watch = IdleWatch(stop, busy, **kwargs)
            _watch.start()
        return _watch


def get() -> Optional[IdleWatch]:
    return _watch


def signal(*, client: str = ANONYMOUS, leaving: bool = False,
           hidden: Optional[bool] = None, replaces: str = "") -> bool:
    """画面からの合図(心拍・裏に回った・閉じた)を見張りへ渡す。

    統合画面の外枠とペナラベルの受け口(`/api/alive`)が使う。見張りが
    まだ無ければ何もせず False。

    **「裏に回った」は閉じた合図を取り消さない**(`beat` の説明を参照)。
    `replaces` は同じタブの前の名乗り(開き直したとき)。それは忘れる(`forget`)。
    """
    watch = _watch
    if watch is None:
        return False
    if replaces and _client_name(replaces) != _client_name(client):
        watch.forget(replaces)
    if leaving:
        watch.leaving(client)
    else:
        watch.beat(hidden=hidden, keep_leaving=hidden is True, client=client)
    return True


def reset() -> None:
    """テスト用。"""
    global _watch
    with _lock:
        if _watch is not None:
            _watch.cancel()
        _watch = None
