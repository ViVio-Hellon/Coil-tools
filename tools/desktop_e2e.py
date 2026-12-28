#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""デスクトップ版(exe)を窓の中で操作する通し試験(Linux の開発機・GitHub Actions の Windows)

    python tools/desktop_e2e.py --exe <CoilPackingTools のパス>

ブラウザ版の通し試験(`tools/e2e_scenarios.py`)のデスクトップ版。本物の exe を起動し、
WebDriver(tauri-driver)で窓を操作する。
    Linux   … 仮想画面(Xvfb)+ WebKitWebDriver(窓は WebKitGTK)
    Windows … Microsoft Edge WebDriver(msedgedriver)(窓は**現場と同じ WebView2**)
試験用の取り込み元は `e2e_scenarios.make_sources` と同じものを作る。

【確かめること】
1. 一連の流れ(3機能)と、**11 の印刷プレビューがすべて別の窓で開く**こと。
   どの窓でも「印刷する」が押せ(印刷の窓の代わりに呼ばれた回数を数える)、閉じられる
2. 画面の色が開いている別の窓にも届く・印刷の窓は白地のまま
3. 上の帯の「ログ」・包装仕様NOのコピー・閲覧システム(アプリの外)は窓の中で開かない。
   上の帯の「説明書」は見ているタブの説明書をダイアログで開き(写真は外枠が返す)、
   「別の窓で開く」で別の窓になる
4. 画面を離れた合図(sendBeacon)が Python まで届く
5. どのプロセスもポートで待ち受けない(WebDriver を使わずに起動して確かめる。
   WebDriver で動かすあいだは、WebDriver の検査口が待ち受けるため)
6. 「終了」・窓の × は統合画面と同じ確かめを通る(キャンセルなら残る・OK で exe も Python も終わる)
7. 2つ目の exe は起動せずに終わる(1つ目はそのまま)
8. Python が見つからないときは、窓に理由が出る。窓とブラウザ版(同じ exe の --browser)は同時に動かない
9. --status / --stop(stop.bat・launcher_*.bat の中身)が窓に効く。保存していない入力があれば 3 で残る

【要るもの】(現場の PC には要らない)
    共通    tauri-driver(cargo install tauri-driver)
    Linux   Xvfb・xdotool・WebKitWebDriver(webkit2gtk-driver)
    Windows msedgedriver(WebView2 と同じ版。`--native-driver` か環境変数 MSEDGEDRIVER で場所を渡す)
    exe は `cd src-tauri && cargo build`(target/debug/CoilPackingTools)
Windows では GitHub Actions が、作った exe でこの試験を流す(`.github/workflows/desktop-windows.yml`)。
確かめの窓(confirm)が WebView2 で本当に出て、「キャンセル」で止まることもここで分かる
(別のリポジトリでは、デスクトップ版で確かめの窓が出ずに「OK」扱いで進む不具合があった)。
"""
from __future__ import annotations

import argparse
import base64
import ctypes
import ctypes.util
import json
import os
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "tools"))
sys.path.insert(0, str(ROOT / "scripts"))
import e2e_scenarios as E  # noqa: E402
import exe_shell  # noqa: E402
from desktop_smoke import children, listening_ports, processes, still_running  # noqa: E402

ELEM = "element-6066-11e4-a52e-4f735466cecf"
WD_PORT = 4444                               # 試験の道具だけが使う(アプリは使わない)
TITLE = "コイル梱包ツール"                      # 外枠の窓の名前(src-tauri/src/main.rs の TITLE)
WINDOWS = os.name == "nt"
results: list = []


def press_close_button(display: str, title: str) -> int:
    """窓の × を押したのと同じ合図を送る。送った窓の数を返す。

    WebDriver の「窓を閉じる」は WebView を直接閉じるので、外枠の「閉じてよいか」
    (CloseRequested)を通らない。本物の × と同じ道を通すため、
    Linux はウィンドウマネージャが送るのと同じ ClientMessage(WM_DELETE_WINDOW)を、
    Windows は × を押したときに窓へ届くのと同じ WM_CLOSE を ctypes で送る。
    """
    if WINDOWS:
        return _press_close_windows(title)
    found = subprocess.run(["xdotool", "search", "--onlyvisible", "--name", f"^{title}$"],
                           env=dict(os.environ, DISPLAY=display),
                           capture_output=True, text=True).stdout.split()
    if not found:
        return 0

    class ClientMessage(ctypes.Structure):
        _fields_ = [("type", ctypes.c_int), ("serial", ctypes.c_ulong),
                    ("send_event", ctypes.c_int), ("display", ctypes.c_void_p),
                    ("window", ctypes.c_ulong), ("message_type", ctypes.c_ulong),
                    ("format", ctypes.c_int), ("l", ctypes.c_long * 5)]

    class XEvent(ctypes.Union):
        _fields_ = [("xclient", ClientMessage), ("pad", ctypes.c_long * 24)]

    x11 = ctypes.cdll.LoadLibrary(ctypes.util.find_library("X11"))
    x11.XOpenDisplay.restype = ctypes.c_void_p
    x11.XOpenDisplay.argtypes = [ctypes.c_char_p]
    x11.XInternAtom.restype = ctypes.c_ulong
    x11.XInternAtom.argtypes = [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_int]
    x11.XSendEvent.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int, ctypes.c_long,
                               ctypes.POINTER(XEvent)]
    x11.XFlush.argtypes = [ctypes.c_void_p]
    x11.XCloseDisplay.argtypes = [ctypes.c_void_p]
    dpy = x11.XOpenDisplay(display.encode())
    if not dpy:
        return 0
    try:
        protocols = x11.XInternAtom(dpy, b"WM_PROTOCOLS", 0)
        delete = x11.XInternAtom(dpy, b"WM_DELETE_WINDOW", 0)
        for wid in found:
            ev = XEvent()
            ev.xclient.type = 33                   # ClientMessage
            ev.xclient.window = int(wid)
            ev.xclient.message_type = protocols
            ev.xclient.format = 32
            ev.xclient.l[0] = delete
            ev.xclient.l[1] = 0                    # CurrentTime
            x11.XSendEvent(dpy, int(wid), 0, 0, ctypes.byref(ev))
        x11.XFlush(dpy)
    finally:
        x11.XCloseDisplay(dpy)
    return len(found)


def _press_close_windows(title: str) -> int:
    from ctypes import wintypes
    user32 = ctypes.windll.user32
    user32.GetWindowTextLengthW.argtypes = [wintypes.HWND]
    user32.GetWindowTextW.argtypes = [wintypes.HWND, wintypes.LPWSTR, ctypes.c_int]
    user32.IsWindowVisible.argtypes = [wintypes.HWND]
    user32.PostMessageW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM]
    found = []

    @ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    def each(hwnd, _param):
        if user32.IsWindowVisible(hwnd):
            size = user32.GetWindowTextLengthW(hwnd)
            buf = ctypes.create_unicode_buffer(size + 1)
            user32.GetWindowTextW(hwnd, buf, size + 1)
            if buf.value == title:
                found.append(hwnd)
        return True

    user32.EnumWindows(each, 0)
    for hwnd in found:
        user32.PostMessageW(hwnd, 0x0010, 0, 0)    # WM_CLOSE
    return len(found)


def check(label, ok, detail=""):
    results.append((label, bool(ok)))
    print(f"  {'OK' if ok else 'NG'}  {label}  {str(detail)[:150]}", flush=True)


def port_in_use(port: int) -> bool:
    import socket
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.settimeout(0.5)
        return sock.connect_ex(("127.0.0.1", port)) == 0


def until(fn, sec=10.0, step=0.25):
    end = time.time() + sec
    while time.time() < end:
        try:
            if fn():
                return True
        except Exception:                          # noqa: BLE001 - 読み込み中は待つ
            pass
        time.sleep(step)
    return False


# ======================================================================
# WebDriver(標準ライブラリだけで話す)
# ======================================================================
def wd(method, path, body=None, timeout=60):
    data = None if body is None else json.dumps(body).encode()
    req = urllib.request.Request(f"http://127.0.0.1:{WD_PORT}{path}", data=data, method=method,
                                 headers={"Content-Type": "application/json"})
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    try:
        with opener.open(req, timeout=timeout) as res:
            return json.loads(res.read().decode() or "{}").get("value")
    except urllib.error.HTTPError as exc:
        raise RuntimeError(f"{method} {path}: {exc.read().decode()[:300]}") from None


class Window:
    """1つの WebDriver の窓口(exe を1つ起動する)。"""

    def __init__(self, exe: str):
        caps = {"capabilities": {"alwaysMatch": {"tauri:options": {"application": exe}}}}
        self.sid = wd("POST", "/session", caps, timeout=180)["sessionId"]
        self.main = self.handles()[0]

    def end(self):
        try:
            wd("DELETE", f"/session/{self.sid}", timeout=15)
        except Exception:                          # noqa: BLE001 - 先に終わっていてもよい
            pass

    def js(self, script, *args):
        return wd("POST", f"/session/{self.sid}/execute/sync", {"script": script, "args": list(args)})

    def el(self, css):
        return wd("POST", f"/session/{self.sid}/element", {"using": "css selector", "value": css})[ELEM]

    def click(self, css):
        wd("POST", f"/session/{self.sid}/element/{self.el(css)}/click", {})

    def type(self, css, text, clear=True):
        eid = self.el(css)
        if clear:
            wd("POST", f"/session/{self.sid}/element/{eid}/clear", {})
        wd("POST", f"/session/{self.sid}/element/{eid}/value", {"text": text})

    def frame(self, css=None):
        wd("POST", f"/session/{self.sid}/frame", {"id": None if css is None else {ELEM: self.el(css)}})

    def handles(self):
        return wd("GET", f"/session/{self.sid}/window/handles")

    def switch(self, handle):
        wd("POST", f"/session/{self.sid}/window", {"handle": handle})

    def close_current(self):
        return wd("DELETE", f"/session/{self.sid}/window")

    def alert_text(self):
        try:
            return wd("GET", f"/session/{self.sid}/alert/text")
        except RuntimeError:
            return ""

    def accept(self):
        try:
            wd("POST", f"/session/{self.sid}/alert/accept", {})
            return True
        except RuntimeError:
            return False

    def dismiss(self):
        try:
            wd("POST", f"/session/{self.sid}/alert/dismiss", {})
            return True
        except RuntimeError:
            return False

    def shot(self, path: Path):
        path.write_bytes(base64.b64decode(wd("GET", f"/session/{self.sid}/screenshot")))

    def text(self, css):
        return self.js("var e=document.querySelector(arguments[0]);"
                       "return e?(e.value!==undefined&&e.tagName!=='BUTTON'?e.value:e.textContent).trim():''",
                       css) or ""

    def tab(self, key):
        self.switch(self.main)
        self.frame(None)
        self.click(f"#tab-{key}")
        self.frame(f"#pane-{key} iframe")


class Rig:
    """仮想画面・tauri-driver・試験用の置き場所。"""

    def __init__(self, exe: str, display: str, shots: Path, native_driver: str):
        self.exe, self.display, self.shots = exe, display, shots
        os.environ["COIL_PACKING_TOOLS_TEST_EXE"] = exe      # ブラウザ版・--stop も配る exe で確かめる
        os.environ["COIL_PACKING_TOOLS_QUIET"] = "1"         # 知らせの窓(OK を押すまで止まる)を出さない
        self.native_driver = native_driver
        self.home = Path(tempfile.mkdtemp(prefix="cpt-desk-e2e-"))
        E.make_sources(self.home)
        self.app = E.App(self.home)               # ブラウザ版と同じ置き場所・取り込み元
        self.xvfb = None
        if not WINDOWS:
            self.xvfb = subprocess.Popen(["Xvfb", display, "-screen", "0", "1600x1000x24"],
                                         stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            time.sleep(1)
        self.driver = None

    def env(self, **extra):
        # 印刷ビューを開いたときに自分で刷らせない(ペナラベル `pages.NO_AUTOPRINT_ENV`)。
        # Windows(WebView2)では開いたときの window.print() が本物の印刷の画面を出し、人が閉じるまで
        # その窓の画面が止まる(同時に出せる印刷の画面は1つで、出ているあいだは次の窓の
        # window.print() はすぐ戻る。そのため CI では印刷ビューが1つおきに NG になっていた)。
        # WebDriver は本物の印刷の画面を押せないので、試験では「印刷する」ボタンから刷る
        env = dict(self.app.env, DISPLAY=self.display, COIL_PACKING_TOOLS_ROOT=str(ROOT),
                   COIL_PACKING_TOOLS_PYTHON=sys.executable, PYTHONDONTWRITEBYTECODE="1",
                   WEBKIT_DISABLE_COMPOSITING_MODE="1", COIL_PACKING_TOOLS_E2E_NO_AUTOPRINT="1")
        env.update(extra)
        return env

    def start_driver(self, **extra):
        self._driver_extra = dict(extra)          # 開き直すときに同じ環境で起こす(`window`)
        self.stop_driver()
        # tauri-driver・msedgedriver の出力は残す(窓を開けなかったときの手がかり。写しと一緒に上げる)
        self.driver_log = open(self.shots / "tauri-driver.log", "ab")
        self.driver = subprocess.Popen(
            ["tauri-driver", "--port", str(WD_PORT), "--native-driver", self.native_driver],
            env=self.env(**extra), stdout=self.driver_log, stderr=subprocess.STDOUT)
        until(lambda: urllib.request.build_opener(urllib.request.ProxyHandler({})).open(
            f"http://127.0.0.1:{WD_PORT}/status", timeout=2), 15)

    def stop_driver(self):
        if self.driver and self.driver.poll() is None and WINDOWS:
            # Windows の terminate は tauri-driver だけを止め、子の msedgedriver が残る。
            # 残った msedgedriver が次の tauri-driver の口(4445)をふさぎ、2つ目の窓口が
            # 「Remote end closed connection」で開けなかった(CI)。子ごと止める
            subprocess.run(["taskkill", "/F", "/T", "/PID", str(self.driver.pid)],
                           capture_output=True)
        if self.driver and self.driver.poll() is None:
            self.driver.terminate()
            try:
                self.driver.wait(timeout=10)
            except subprocess.TimeoutExpired:
                self.driver.kill()
        if WINDOWS and self.driver is not None:
            # 子の msedgedriver は tauri-driver の子として残らないことがある(CI で 4445 の口が
            # ふさがったまま次の窓口が開けなかった)。この試験で使う msedgedriver を名前で止め、
            # 口が空くのを待つ
            subprocess.run(["taskkill", "/F", "/IM", Path(self.native_driver).name], capture_output=True)
            until(lambda: not port_in_use(WD_PORT + 1), 10)
        self.driver = None

    def window(self) -> "Window":
        """exe を起こして WebDriver の窓口を開く。**WebView2 につながらなかったら、片付けて1度だけ開き直す。**

        Windows の CI で、前の窓を閉じた直後(ブラウザ版を止めた直後)に、新しい窓口が
        「session not created ... unable to connect to renderer」(msedgedriver の connect failed: 10055)
        で開けなかった。窓が開いたあとの確かめは、開き直しても1つも省かない。
        """
        try:
            return Window(self.exe)
        except RuntimeError as exc:
            if "session not created" not in str(exc):
                raise
            print(f"  (窓口を開けませんでした。残った exe を片付けて1度だけ開き直します: {str(exc)[:120]})")
        self.stop_driver()
        self.kill_exes()
        time.sleep(5)                               # WebView2 の片付けと、閉じたつなぎの後始末を待つ
        self.start_driver(**getattr(self, "_driver_extra", {}))
        return Window(self.exe)

    def kill_exes(self) -> None:
        """この試験の exe(と、その子の WebView2)を止めて、居なくなるのを待つ。"""
        procs = self.exe_pids()
        for pid in procs:
            if WINDOWS:
                subprocess.run(["taskkill", "/F", "/T", "/PID", str(pid)], capture_output=True)
            else:
                try:
                    os.kill(pid, 9)
                except OSError:
                    pass
        until(lambda: not self.running(procs), 15)

    def exe_pids(self) -> dict:
        """動いている exe: pid → (親, 起動した時刻, 名前)。生きているかは `running` で見る。

        名前ではなく**実行ファイルの場所**で見分ける(配る名前は「コイル梱包ツール.exe」。
        Linux のプロセス名は15バイトで切れる)。
        """
        procs = processes()
        if WINDOWS:
            name = Path(self.exe).name.lower()
            return {p: v for p, v in procs.items() if v[2].lower() == name}
        target = os.path.realpath(self.exe)
        found = {}
        for p, v in procs.items():
            try:
                if os.readlink(f"/proc/{p}/exe").replace(" (deleted)", "") == target:
                    found[p] = v
            except OSError:
                pass
        return found

    @staticmethod
    def running(procs: dict) -> list:
        """`procs` のうち、まだ動いているもの(番号の使い回しは別のプロセスとみなす)。"""
        return still_running(procs, list(procs))

    @staticmethod
    def bridge_pids():
        if WINDOWS:
            script = ("Get-CimInstance Win32_Process -Filter \"Name like 'python%'\" | "
                      "ForEach-Object { \"$($_.ProcessId)|$($_.CommandLine)\" }")
            out = subprocess.run(["powershell", "-NoProfile", "-NonInteractive", "-Command", script],
                                 capture_output=True, text=True, errors="replace").stdout
            return [int(line.split("|", 1)[0]) for line in out.splitlines()
                    if "bridge.py" in line and line.split("|", 1)[0].strip().isdigit()]
        out = []
        for p in os.listdir("/proc"):
            if p.isdigit():
                try:
                    if b"bridge.py" in Path(f"/proc/{p}/cmdline").read_bytes():
                        out.append(int(p))
                except OSError:
                    pass
        return out

    def log_text(self):
        logs = sorted((self.home / "local" / "logs").rglob("coilpacking_*.log"))   # 外枠の shell.log は別
        return logs[-1].read_text(encoding="utf-8", errors="replace") if logs else ""

    def close(self):
        self.stop_driver()
        if self.xvfb:
            self.xvfb.terminate()


# ======================================================================
# 印刷プレビュー(11)
# ======================================================================
STUB = "window.__printed=0; window.print=function(){window.__printed++}"


def new_window(w: Window, prev: set, path_part: str, sec=12):
    """`prev` に無かった窓のうち、`path_part` を開いているものの handle(無ければ None)。

    窓の数では比べない。Windows(msedgedriver)では、開いたとき自分で刷る画面(ペナラベルの
    印刷ビュー)の**印刷の画面の写し**も同じ道の handle として見える。写しでは画面の script が
    動いていない(ボタンを押しても何も起きない)ので、script が動いている窓(desktop.js が
    window.open を置き換えた窓)を選ぶ。見つからなければ道が合うものを返す
    """
    live, any_match = [], []

    def look():
        for h in [h for h in w.handles() if h not in prev]:
            try:
                w.switch(h)
                if path_part not in (w.js("return location.pathname") or ""):
                    continue
                if h not in any_match:
                    any_match.append(h)
                if w.js("return !/native code/.test(String(window.open))"):
                    live.append(h)
                    return True
            except Exception:                      # noqa: BLE001 - 読み込み中・名残の handle は飛ばす
                pass
        w.switch(w.main)
        return False
    until(look, sec, step=0.5)
    return (live or any_match or [None])[0]


def print_window(w: Window, rig: Rig, label: str, opener, path_part: str, button: str, shot=""):
    """`opener()` で別の窓が開き、「印刷する」が押せ、閉じられる。"""
    prev = set(w.handles())
    opener()
    new = new_window(w, prev, path_part)
    if not new:
        check(f"印刷プレビュー: {label}", False, {"窓が開かない": why_no_window(w, path_part)})
        close_others(w)                            # 手がかり集めで開いた窓は閉じておく
        return
    w.switch(new)
    until(lambda: w.js("return document.readyState") == "complete", 12)
    w.js(STUB)                                     # 開いたとき自分で刷る画面もある。それは数えない
    found = w.js("return document.querySelectorAll(arguments[0]).length", button)
    name = w.text(button)
    clicked = 0
    if found == 1:
        w.click(button)
        clicked = w.js("return window.__printed")
    if shot:
        w.shot(rig.shots / f"desktop_{shot}.png")
    w.js("window.close()")
    closed = until(lambda: new not in w.handles(), 8)
    check(f"印刷プレビュー: {label}",
          found == 1 and name == "印刷する" and clicked == 1 and closed,
          {"道": w_path(path_part), "名前": name, "印刷": clicked, "閉じた": closed})
    if not closed:
        close_others(w)
    w.switch(w.main)


def close_others(w: Window) -> None:
    """メインの窓のほかを閉じる。閉じられなくても試験は先へ進める(1つの NG で残りを止めない)。"""
    for h in [h for h in w.handles() if h != w.main]:
        try:
            w.switch(h)
            w.close_current()
        except Exception as exc:                   # noqa: BLE001
            print(f"  (窓を閉じられませんでした: {str(exc)[:160]})")
    w.switch(w.main)
    until(lambda: len(w.handles()) == 1, 4)


def why_no_window(w: Window, path: str) -> dict:
    """窓が開かなかったときの手がかり(Windows の CI で、閉じた直後の2つ目が開かなかった)。

    - 画面の window.open が外枠の置き換え(desktop.js)になっているか(読み込み直しの途中なら素のまま)
    - 外枠の open_window を直に頼んだ答え(窓を作れなかったなら、外枠のエラーの文言)
    """
    out = {}
    try:
        # 外枠(Tauri)が持っている窓と、WebDriver に見えている窓を比べる。外枠にあって
        # WebDriver に無いなら、窓はできているが msedgedriver が見つけていない
        out["WebDriver の窓"] = len(w.handles())
        out["外枠の窓"] = wd("POST", f"/session/{w.sid}/execute/async", {"script": (
            "var done=arguments[arguments.length-1];"
            "var t=window.__TAURI__||(window.top&&window.top.__TAURI__);"
            "try{Promise.resolve(t.window.getAllWindows()).then("
            "function(a){done(a.map(function(x){return x.label}))},function(e){done('err: '+e)});}"
            "catch(e){done('err: '+e)}"), "args": []}, timeout=30)
        out["置き換え"] = w.js("return !/native code/.test(String(window.open))")
        out["readyState"] = w.js("return document.readyState")
        out["外枠に直に頼む"] = wd("POST", f"/session/{w.sid}/execute/async", {"script": (
            "var done=arguments[arguments.length-1];"
            "var t=window.__TAURI__||(window.top&&window.top.__TAURI__);"
            "if(!t){done('__TAURI__ が無い');return;}"
            "t.core.invoke('open_window',{url:arguments[0],title:null})"
            ".then(function(){done('ok')},function(e){done('err: '+e)});"), "args": [path]}, timeout=30)
        out["そのあと開いた"] = until(lambda: len(w.handles()) > 1, 8)
    except Exception as exc:                       # noqa: BLE001 - 手がかり集めは止めない
        out["例外"] = str(exc)[:200]
    return out


def w_path(part):
    return part


# ======================================================================
# 段
# ======================================================================
def scenario_main(rig: Rig):
    print("■ 1. 窓の中で3機能を使う(印刷プレビュー11・画面の色・ログ・終了)")
    rig.start_driver()
    w = rig.window()
    try:
        ok = until(lambda: w.js("return document.querySelectorAll('iframe.pane__frame').length") == 3
                   and w.text("#conn") == "接続OK", 60)
        check("窓に統合画面と3機能・接続OK", ok, w.text("#conn"))
        token = w.js("return window.SHELL && window.SHELL.token")

        # ---- 静的ファイルは外枠(Rust)が返す
        w.frame("#pane-details iframe")
        served = w.js("""return Promise.all([...document.querySelectorAll('link[rel=stylesheet],script[src]')]
            .map(e=>e.href||e.src).filter(u=>u.includes('/static/'))
            .map(u=>fetch(u).then(r=>r.headers.get('X-Served-By'))))""")
        check("CSS・JS は外枠(Rust)が返す", served and all(s == "desktop" for s in served), served)

        # ---- 梱包明細
        w.type("#lotNo", "L5160Z0")
        check("梱包明細: ロットが引ける", until(lambda: w.text("#warisu"), 15), w.text("#warisu"))
        w.type("#weight1", "250")
        w.type("#weight2", "248\t")
        time.sleep(0.6)
        w.click("#btnStrands")
        until(lambda: w.js("return !document.querySelector('#strandCard').hidden"), 8)
        w.type("#stackMax", "4\t")
        until(lambda: w.js("return document.querySelectorAll('#stack button.slot').length") == 4, 5)
        for key in ("1-12", "1-11", "2-12", "2-11"):
            w.click(f'#grid button.coil[data-key="{key}"]')
            time.sleep(0.2)
        w.click("#btnOutput")
        time.sleep(0.6)
        if w.js("var d=document.querySelector('#confirmDialog');return !!(d&&d.open)"):
            w.click('#confirmDialog button[value="yes"]')
        check("梱包明細: 出力できる", until(lambda: "出力しました" in w.text("#notice"), 10),
              w.text("#notice"))
        print_window(w, rig, "梱包明細 明細表(1枚)", lambda: w.click("#btnPrint"),
                     "/details/report/L5160Z0/1", "p.editbar button.print", "details_report")
        w.tab("details")
        print_window(w, rig, "梱包明細 明細表(まとめて)",
                     lambda: w.js(f"window.open('/details/report/L5160Z0?nos=1&t={token}','_blank','noopener')"),
                     "/details/report/L5160Z0", "p.editbar button.print")
        hid = ""
        for db in rig.home.rglob("packing_details.db"):
            with sqlite3.connect(str(db)) as conn:
                row = conn.execute("SELECT 履歴ID FROM 明細出力 WHERE 履歴ID != '' LIMIT 1").fetchone()
            if row:
                hid = row[0]
        w.tab("details")
        print_window(w, rig, "梱包明細 履歴から作り直した紙面",
                     lambda: w.js(f"window.open('/details/report/history?ids={hid}&t={token}','_blank','noopener')"),
                     "/details/report/history", "p.editbar button.print")

        # ---- ペナラベル
        w.tab("pena")
        until(lambda: w.text("#conn") == "接続OK", 15)
        if not w.js("return document.querySelector('#cbMode').checked"):
            w.click("#cbMode")
        w.click('input[name=size][data-kind=cb][data-cb="5"]')
        until(lambda: w.text("#lblSize1") and not w.js("return document.querySelector('#weight1').disabled"), 8)
        w.type("#kensaNo", "w111111")
        w.type("#weight1", "10")
        w.type("#weight2", "12")
        w.click("button[data-act=applyWeight]")
        # 遅い CI の窓では 10 秒で届かなかったことがある(1.2.34)。待ちを長くし、NG のときは
        # 実際に出ていた知らせと表示の重量を出す(何が起きたか後から分かるように)
        applied = until(lambda: "重量を反映しました" in w.text("#toast .toast-body"), 25)
        check("ペナラベル: 重量反映", applied,
              "" if applied else {"知らせ": w.text("#toast .toast-body"),
                                  "表示の重量": w.text("#lblWeight1"),
                                  "接続": w.text("#conn")})
        for i, n in enumerate(("11", "11", "10", "10"), 1):
            w.type(f"#coilH{i}", n)
        w.click("button[data-act=calcTare]")
        check("ペナラベル: 風袋計算", until(lambda: w.text("#nw1") == "110.0", 10), w.text("#nw1"))

        def labels():
            # 押す → 画面の中の確かめで OK。OK を押したその操作で窓が開く(統合 1.2.20。以前は
            # window.confirm だった。読んでから押すまでが長いと、ブラウザ版ではポップアップの
            # ブロックに止められた)
            w.click("button[data-act=printLabels]")
            until(lambda: w.js("return !!document.querySelector('dialog.pplconfirm[open] button[data-ok]')"), 8)
            w.click("dialog.pplconfirm[open] button[data-ok]")
        print_window(w, rig, "ペナラベル 小ラベルの印刷(実寸)", labels, "/pena/labels/print",
                     ".printbar [data-print-now]", "pena_labels")
        # 試験の印(開いたときに刷らない)が exe の中の Python まで届いているか。届いていないと
        # Windows では印刷ビューが本物の印刷の画面で止まり、下の確かめが1つおきに NG になる
        w.tab("pena")
        html = w.js("var x=new XMLHttpRequest();x.open('GET','/pena/tare/print',false);x.send();"
                    "return x.responseText")
        check("(準備)印刷ビューを開いたときに刷らない試験の印が届いている",
              "data-print-now" in html and "window.print();})" not in html)
        for label, path in (("風袋計算の印刷ビュー", "/pena/tare/print"),
                            ("羅列計算の印刷ビュー", "/pena/list/print"),
                            ("ラベル台紙の印刷ビュー", "/pena/labels/sheet?ob=5"),
                            ("位置合わせ(試し刷り)", "/pena/labels/calibration"),
                            ("全サイズの印刷ビュー", "/pena/all-size/print?combo=x")):
            w.tab("pena")
            print_window(w, rig, f"ペナラベル {label}",
                         lambda p=path: w.js(f"window.open('{p}','_blank','noopener')"),
                         path.split("?")[0], ".printbar [data-print-now]")

        # ---- 画面の色: 別の窓にも届く・印刷の窓は白地のまま
        w.tab("pena")
        prev = set(w.handles())
        w.js("window.open('/pena/tare/print','_blank','noopener')")
        other = new_window(w, prev, "/pena/tare/print")
        if not other:
            check("画面の色: 開いている別の窓にも届く", False,
                  {"窓が開かない": why_no_window(w, "/pena/tare/print")})
            close_others(w)
        else:
            w.switch(w.main)
            w.frame(None)
            w.click('[data-theme-set="dark"]')
            time.sleep(0.6)
            dark_main = w.js("return document.documentElement.getAttribute('data-theme')")
            w.switch(other)
            got = w.js("return document.documentElement.getAttribute('data-theme')")
            bg = w.js("return getComputedStyle(document.body).backgroundColor")
            check("画面の色: 開いている別の窓にも届く", dark_main == "dark" and got == "dark", got)
            check("画面の色: 印刷の窓は白地のまま", bg == "rgb(255, 255, 255)", bg)
            w.js("window.close()")              # 開いた印刷の窓(メインの窓ではない)
            if not until(lambda: other not in w.handles(), 8):
                close_others(w)
        w.switch(w.main)
        w.frame(None)
        w.click('[data-theme-set="auto"]')

        # ---- 資材計算
        w.tab("material")
        until(lambda: w.js("var g=document.querySelector('#gate');return !g||g.hidden"), 15)
        opts = w.js("return [...document.querySelectorAll('#rb-worker option')].map(o=>o.value).filter(Boolean)")
        if opts:
            w.js("var e=document.querySelector('#rb-worker');e.value=arguments[0];"
                 "e.dispatchEvent(new Event('change',{bubbles:true}))", opts[0])
            time.sleep(0.8)
        w.type("#lot", "A123456")
        check("資材計算: ロットが引ける", until(lambda: w.text("#o-包装") == E.SPEC_NO, 12))
        w.type("#ins", "10\t")
        time.sleep(0.8)
        w.click("#run")
        check("資材計算: 計算できる", until(lambda: w.text("#r-台数") == "2", 10),
              (w.text("#r-種類"), w.text("#r-台数")))
        before = len(w.handles())
        href = w.js("return location.href")
        w.click("#o-包装")
        time.sleep(1.5)
        check("資材計算: 閲覧システム(アプリの外)は窓の中で開かない",
              len(w.handles()) == before and w.js("return location.href") == href)
        check("資材計算: 包装仕様NOのコピー", "コピーしました" in w.text("#toast"), w.text("#toast"))
        w.click("#size-fixed")
        w.click("#add")
        time.sleep(1.0)
        w.click('nav.rail a.rail__item[href*="/checklist"]')
        until(lambda: "/checklist" in w.js("return location.pathname") and w.text("#sub").startswith("1 /"), 12)
        print_window(w, rig, "資材計算 チェックリスト", lambda: w.click("a#print"),
                     "/material/report/checklist", "#printNow", "material_checklist")
        w.tab("material")
        w.click("a#to-order")
        until(lambda: "/order" in w.js("return location.pathname"), 10)
        until(lambda: w.js("var g=document.querySelector('#gate');return !g||g.hidden"), 15)
        w.click("#build")
        until(lambda: not w.js("return document.querySelector('a#print').hidden"), 10)
        print_window(w, rig, "資材計算 発注票", lambda: w.click("a#print"),
                     "/material/report/order", "#printNow")

        # ---- ログ・画面を離れた合図
        w.switch(w.main)
        w.frame(None)
        w.click("#logBtn")
        check("上の帯の「ログ」が開く", until(lambda: w.js(
            "var f=document.querySelector('#logBody iframe');"
            "return !!(f&&f.contentDocument&&f.contentDocument.querySelector('#incRows'))"), 10))
        w.click("#logClose")

        # ---- 説明書(統合 1.2.0): 見ているタブの説明書がダイアログで開き、写真は外枠が返す。
        #      「別の窓で開く」で別の窓になり、閉じられる
        w.tab("pena")
        w.switch(w.main)
        w.frame(None)
        w.click("#manualBtn")
        shown = until(lambda: w.js(
            "var f=document.querySelector('#manualBody iframe');var d=f&&f.contentDocument;"
            "if(!d||d.readyState!=='complete'||!/\\/manual\\/pena/.test(f.contentWindow.location.pathname))"
            "return null;var im=[].slice.call(d.images);"
            "return im.length>3&&im.every(function(i){return i.complete&&i.naturalWidth>0})?im.length:null"), 15)
        served = w.js("var f=document.querySelector('#manualBody iframe');"
                      "var src=f.contentDocument.images[0].src;"
                      "var x=new XMLHttpRequest();x.open('GET',src,false);x.send();"
                      "return x.getResponseHeader('X-Served-By')")
        check("説明書: 見ているタブ(ペナラベル)の説明書が開き、写真が出る(外枠が返す)",
              shown and served == "desktop", {"写真": shown, "返した": served})
        prev = set(w.handles())
        w.click("#manualPop")
        new = new_window(w, prev, "/manual/pena")
        opened = bool(new)
        ok = False
        if opened:
            w.switch(new)
            ok = until(lambda: w.js("return document.readyState") == "complete", 12)
            w.js("window.close()")
            if not until(lambda: new not in w.handles(), 8):
                close_others(w)
        w.switch(w.main)
        w.frame(None)
        check("説明書: 「別の窓で開く」で別の窓に開き、閉じられる", opened and ok)
        w.tab("material")
        sent = w.js("return navigator.sendBeacon('/api/client-log', new Blob([JSON.stringify("
                    "{kind:'offline', message:'desktop-beacon', source:'/probe', count:1})],"
                    "{type:'application/json'}))")
        check("画面を離れた合図(sendBeacon)が Python まで届く",
              sent and until(lambda: "desktop-beacon" in rig.log_text(), 5))
        w.switch(w.main)
        w.frame(None)
        w.shot(rig.shots / "desktop_main.png")

        # ---- 「終了」(統合 1.2.5): 確かめは保存していない入力があるときだけ。
        # 「閉じない」なら終わらない・入力を片付ければ確かめなしで終わる
        exe = rig.exe_pids()
        w.tab("details")
        w.type("#lotNo", "L51")                   # 7桁になっていない LOT(送っていない入力)
        w.switch(w.main)
        w.frame(None)
        w.click("#quit")
        time.sleep(0.8)
        dismissed = w.dismiss()
        time.sleep(1.5)
        check("「終了」: 保存していない入力があれば確かめ、「キャンセル」なら終わらない",
              dismissed and exe and len(rig.running(exe)) == len(exe)
              and w.text("#conn") == "接続OK", {"確かめ": dismissed, "接続": w.text("#conn")})
        w.tab("details")
        w.js("document.querySelector('#lotNo').value = window.APP.state.lot_no || ''")
        w.switch(w.main)
        w.frame(None)
        w.click("#quit")
        time.sleep(0.8)
        # 片付けた LOT は並ばない。上で作った発注票は記録していないので訊く(止めると消える)
        said = w.alert_text()
        asked = w.accept()
        gone = until(lambda: not rig.running(exe), 15)
        check("「終了」: 片付けた入力は訊かず、記録していない発注票だけ訊いて「OK」で終わる",
              asked and "発注票" in said and "梱包明細" not in said
              and gone and not rig.bridge_pids(),
              {"確かめ": said or asked, "残り": rig.bridge_pids()})
    finally:
        w.end()
    bad = [line for line in rig.log_text().splitlines() if "| ERROR |" in line or "Traceback" in line]
    check("ログに ERROR・Traceback が無い", not bad, bad[:2])


def scenario_close_and_second(rig: Rig):
    print("■ 2. 窓の × ・2つ目の起動")
    rig.start_driver()
    w = rig.window()
    try:
        until(lambda: w.text("#conn") == "接続OK", 60)
        first = rig.exe_pids()
        # 2つ目: 起動せずに終わる(1つ目はそのまま)
        second = subprocess.Popen([rig.exe], env=rig.env(), stdout=subprocess.DEVNULL,
                                  stderr=subprocess.DEVNULL)
        try:
            code = second.wait(timeout=20)
        except subprocess.TimeoutExpired:
            second.kill()
            code = "終わらない"
        check("2つ目の exe は起動せずに終わる", code == 0, code)
        check("1つ目はそのまま使える", first and len(rig.running(first)) == len(first)
              and w.text("#conn") == "接続OK", w.text("#conn"))
        # 窓の ×(ランチャーの「窓を閉じる」も同じ): 統合画面の「終了」と同じ流れ。
        # 保存していない入力があるときだけ確かめる(キャンセルなら残る・OK で終わる)
        w.tab("pena")
        before = w.text("#kensaNo")
        w.type("#kensaNo", "W1234")               # ボタンを押していない新検番
        w.switch(w.main)
        w.frame(None)
        sent = press_close_button(rig.display, TITLE)
        dismissed = until(w.dismiss, 10)
        time.sleep(4.0)                           # 外枠は3秒待って、受け取られなければ終える
        check("窓の × : 保存していない入力があれば確かめ、「キャンセル」なら終わらない",
              dismissed and len(rig.running(first)) == len(first)
              and w.text("#conn") == "接続OK", {"送った窓": sent, "確かめ": dismissed})
        # 入力を片付けてから × : 確かめずに終わる(ランチャーが窓を閉じて止めるときの動き)
        w.tab("pena")
        w.js("document.querySelector('#kensaNo').value = arguments[0]", before)
        w.switch(w.main)
        w.frame(None)
        sent = press_close_button(rig.display, TITLE)
        time.sleep(1.0)
        said = w.alert_text()
        asked = w.accept()
        gone = until(lambda: not rig.running(first), 15)
        check("窓の × : 入力が無ければ確かめずに exe も Python も終わる",
              not asked and gone and not rig.bridge_pids(),
              {"確かめ": said or asked, "残り": rig.bridge_pids()})
    finally:
        w.end()


def scenario_ports(rig: Rig):
    print("■ 4. ポートで待ち受けない(WebDriver を使わずに起動して確かめる)")
    work_log = rig.home / "local" / "logs"
    mark = len(rig.log_text())
    proc = subprocess.Popen([rig.exe], env=rig.env(), stdout=subprocess.DEVNULL,
                            stderr=subprocess.DEVNULL)
    try:
        seen = until(lambda: '"GET /details/meisai' in rig.log_text()[mark:], 60)
        check("画面が Python から届く(統合画面の中の梱包明細まで)", seen)
        before = processes()
        tree = {proc.pid, *children(proc.pid, before)}
        ports = listening_ports(tree)
        check("どのプロセスもポートで待ち受けない(exe・Python・窓)", tree and not ports,
              {"プロセス": len(tree), "待ち受け": ports})
        others = [p for p in tree if p != proc.pid]
    finally:
        proc.terminate()
        proc.wait(timeout=30)
    left = until(lambda: not still_running(before, others), 20)
    check("exe を止めたら Python も終わる(取り残さない)", left)
    assert work_log


def scenario_failures(rig: Rig):
    print("■ 3. 起動できないとき・ブラウザ版とのすみ分け")
    # Python が見つからない
    rig.start_driver(COIL_PACKING_TOOLS_PYTHON="/nonexistent/python3")
    w = rig.window()
    try:
        ok = until(lambda: "起動できませんでした" in w.js("return document.body.innerText"), 30)
        body = w.js("return document.body.innerText")
        check("Python が見つからないとき、理由と入れ方が窓に出る",
              ok and "Python" in body and "python.org" in body, body[:120])
        w.shot(rig.shots / "desktop_no_python.png")
    finally:
        w.end()
    # ブラウザ版が動いている → 窓は出さず、理由を知らせて終わる(ランチャー管理下なら契約の error)
    h = rig.app.start()
    check("(準備)同じ exe でブラウザ版を起動", h, (h or {}).get("version_set"))
    alone = subprocess.run([rig.exe], env=rig.env(), stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=60)
    managed = exe_shell.Running(rig.env(), rig.home, args=("--launcher-protocol", "1"))
    said = managed.wait_for("ready", "error", timeout=60)
    managed.proc.wait(timeout=30)
    check("ブラウザ版が動いていれば、窓を開かずに終わる(戻り値 1・already_running_other_mode)",
          alone.returncode == 1 and managed.proc.returncode == 1
          and said.get("code") == "already_running_other_mode" and "ブラウザ版" in said.get("message", ""),
          (alone.returncode, managed.proc.returncode, said))
    check("ブラウザ版はそのまま使える", rig.app.health() is not None)
    rig.app.stop()
    until(lambda: not rig.app.alive(), 20)
    # 窓が動いている → ブラウザ版は起動しない。--status / --stop(stop.bat・launcher_*.bat の中身)は窓にも効く
    rig.start_driver()
    w = rig.window()
    call = lambda *a: exe_shell.call(rig.env(), rig.home, *a)          # noqa: E731
    try:
        until(lambda: w.text("#conn") == "接続OK", 60)
        other = exe_shell.Running(rig.env(), rig.home)
        said = other.wait_for("ready", "error", timeout=60)
        other.proc.wait(timeout=30)
        check("窓が動いているあいだ、ブラウザ版は起動しない",
              other.proc.returncode == 1 and said.get("code") == "already_running_other_mode", said)
        check("--status は窓の状態を返す(0)", until(lambda: call("--status")[0] == 0, 60), call("--status"))
        exe = rig.exe_pids()
        w.tab("pena")
        before = w.text("#kensaNo")
        w.type("#kensaNo", "W1234")               # ボタンを押していない新検番
        got = {}
        refused = until(lambda: got.update(r=call("--status", "--text")) or "ペナラベル" in got["r"][1], 15)
        code, why = call("--stop")
        time.sleep(1.0)
        check("--stop: 保存していない入力があれば 3 と理由1行。窓も入力も残る",
              refused and code == 3 and len(why.splitlines()) == 1 and "ペナラベル" in why
              and len(rig.running(exe)) == len(exe) and w.text("#kensaNo") == "W1234", (code, why, got.get("r"), w.text("#kensaNo")))
        w.js("document.querySelector('#kensaNo').value = arguments[0]", before)
        ended = until(lambda: got.update(r=call("--stop")) or got["r"][0] == 0, 15)
        check("--stop: 片付ければ 0 で、窓も Python も終わる",
              ended and until(lambda: not rig.running(exe), 15) and not rig.bridge_pids(), got.get("r"))
    finally:
        w.end()
        rig.app.stop()


def diagnose(rig: "Rig", error: Exception) -> None:
    """窓を開けなかったとき(Windows の「DevToolsActivePort file doesn't exist」など)の手がかりを残す。

    写しのフォルダ(CI では成果物 desktop-e2e-shots)に diag.txt・msedgedriver.log を置く。
    1. いま動いている exe・WebView2
    2. exe をそのまま起こして、すぐ終わってしまわないか(2つ目の起動として断っていないか・落ちていないか)
    3. msedgedriver を直に詳しいログ付きで起こし、WebView2 の窓を開けるか
    4. DevToolsActivePort がどこにできたか
    """
    out = [f"error: {error}", f"exe: {rig.exe}", f"native: {rig.native_driver}"]
    def run(cmd):
        try:
            return subprocess.run(cmd, capture_output=True, timeout=30).stdout.decode("mbcs" if WINDOWS else "utf-8", "replace")
        except Exception as exc:                   # noqa: BLE001 - 手がかり集めは止めない
            return f"({exc})"
    if WINDOWS:
        out.append("--- tasklist(exe・msedgewebview2・msedgedriver・tauri-driver)")
        out += [l for l in run(["tasklist"]).splitlines()
                if any(k in l.lower() for k in ("coilpacking", "msedgewebview2", "msedgedriver", "tauri-driver"))]
    out.append("--- exe をそのまま起こす(15秒)")
    try:
        proc = subprocess.Popen([rig.exe], env=rig.env(), stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        try:
            proc.wait(timeout=15)
            out.append(f"15秒以内に終わった: 終了コード {proc.returncode}")
            out.append((proc.stdout.read() or b"").decode("utf-8", "replace")[-2000:])
        except subprocess.TimeoutExpired:
            out.append("15秒たっても動いている(起動はできる)")
            proc.kill()
    except Exception as exc:                       # noqa: BLE001
        out.append(f"起こせない: {exc}")
    time.sleep(2)
    if WINDOWS and rig.native_driver:
        out.append("--- msedgedriver を直に(--verbose)")
        port = WD_PORT + 7
        log = rig.shots / "msedgedriver.log"
        drv = subprocess.Popen([rig.native_driver, f"--port={port}", "--verbose", f"--log-path={log}"],
                               env=rig.env(), stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            time.sleep(2)
            caps = {"capabilities": {"alwaysMatch": {"browserName": "webview2", "ms:edgeOptions": {
                "binary": rig.exe, "webviewOptions": {}}}}}
            req = urllib.request.Request(f"http://127.0.0.1:{port}/session", data=json.dumps(caps).encode(),
                                         method="POST", headers={"Content-Type": "application/json"})
            opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
            try:
                with opener.open(req, timeout=90) as res:
                    body = json.loads(res.read().decode())
                out.append("窓を開けた: " + json.dumps(body)[:300])
                sid = (body.get("value") or {}).get("sessionId")
                if sid:
                    opener.open(urllib.request.Request(f"http://127.0.0.1:{port}/session/{sid}", method="DELETE"),
                                timeout=15).read()
            except urllib.error.HTTPError as exc:
                out.append("開けない: " + exc.read().decode()[:600])
            except Exception as exc:               # noqa: BLE001
                out.append(f"開けない: {exc}")
        finally:
            drv.kill()
        # 成果物は外から取りにくいので、ログの要の行はここにも出す
        try:
            keys = ("webview2", "launch", "user-data", "remote-debugging", "devtools", "binary",
                    "error", "args", "environment")
            lines = [l for l in log.read_text(encoding="utf-8", errors="replace").splitlines()
                     if any(k in l.lower() for k in keys)]
            out.append("--- msedgedriver.log(要の行)")
            out += [l[:400] for l in lines[:80]]
        except OSError as exc:
            out.append(f"msedgedriver.log を読めない: {exc}")
        out.append("--- DevToolsActivePort の場所")
        for base in {rig.home, Path(tempfile.gettempdir()), Path(os.environ.get("LOCALAPPDATA", rig.home))}:
            for dirpath, _dirs, files in os.walk(base):
                if "DevToolsActivePort" in files:
                    out.append(str(Path(dirpath) / "DevToolsActivePort"))
        out.append("--- 環境(WEBVIEW2 で始まるもの)")
        out += [f"{k}={v}" for k, v in os.environ.items() if k.upper().startswith("WEBVIEW2")]
    text = "\n".join(out)
    (rig.shots / "diag.txt").write_text(text, encoding="utf-8")
    print(text[:6000], flush=True)


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--exe", required=True, help="CoilPackingTools(cargo build で作ったもの)")
    ap.add_argument("--only", choices=("main", "close", "ports", "failures"))
    ap.add_argument("--shots", default="", help="画面の写しを置くフォルダ")
    ap.add_argument("--display", default=":97")
    ap.add_argument("--native-driver", default="",
                    help="WebKitWebDriver(Linux)/ msedgedriver(Windows)の場所")
    args = ap.parse_args(argv)
    native = (args.native_driver or os.environ.get("MSEDGEDRIVER" if WINDOWS else "WEBKITWEBDRIVER", "")
              or shutil.which("msedgedriver" if WINDOWS else "WebKitWebDriver") or "")
    tools = ("tauri-driver",) if WINDOWS else ("Xvfb", "xdotool", "tauri-driver")
    for tool in tools:
        if not shutil.which(tool):
            print(f"{tool} がありません(説明はこの台本の先頭)")
            return 2
    if not native or not Path(native).exists():
        print(f"{'msedgedriver' if WINDOWS else 'WebKitWebDriver'} がありません(説明はこの台本の先頭)")
        return 2
    shots = Path(args.shots) if args.shots else Path(tempfile.mkdtemp(prefix="cpt-desk-shots-"))
    shots.mkdir(parents=True, exist_ok=True)
    rig = Rig(str(Path(args.exe).resolve()), args.display, shots, native)
    print("=" * 80)
    print("置き場所:", rig.home)
    try:
        if args.only in (None, "main"):
            try:
                scenario_main(rig)
            except RuntimeError as exc:
                if "session" in str(exc):
                    diagnose(rig, exc)
                raise
        if args.only in (None, "close"):
            scenario_close_and_second(rig)
        if args.only in (None, "ports"):
            scenario_ports(rig)
        if args.only in (None, "failures"):
            scenario_failures(rig)
    except Exception:
        # 落ちたときは tauri-driver・msedgedriver の出力の終わりをジョブのログに出す
        # (CI の成果物は手元で開けないことがある)
        log = shots / "tauri-driver.log"
        if log.exists():
            print("--- tauri-driver.log(終わり)")
            print(log.read_bytes()[-4000:].decode("utf-8", "replace"))
        raise
    finally:
        rig.close()
    print("=" * 80)
    ng = [r for r in results if not r[1]]
    print("結果: %d 項目中 %d 件 NG" % (len(results), len(ng)))
    if not ng:
        shutil.rmtree(rig.home, ignore_errors=True)
    return 1 if ng else 0


if __name__ == "__main__":
    sys.exit(main())
