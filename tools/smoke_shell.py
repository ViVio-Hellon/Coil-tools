#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""通しの動作確認(手動)── 起動から停止までを本物の経路で通す

Rust の試験(`cargo test`)は中身の正しさを見るもので、
本体(`coil-headless`)→ ブラウザ → 3つの iframe → 心拍 → 停止 を
本物の道筋で通すことはしない。配布前に一度これを流す。

    python tools/smoke_shell.py            # Chromium(playwright)があれば画面も確かめる
    python tools/smoke_shell.py --no-browser

確かめること
    起動(標準出力の通知・/api/health)/ 2重起動は既存へ合流 / 別モードは断る / 統合画面に3タブ /
    各機能の画面が iframe で開く / タブを切り替えても入力が残る /
    外枠と各機能の心拍が届く / 保存していない入力があると --stop は 3 / 停止 /
    取り込みを待たずに開く / 1.2.83 以前のブラウザ版との入れ替わり
"""
from __future__ import annotations

import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(Path(__file__).resolve().parent))
import exe_shell  # noqa: E402


def pena_material_csv(home: Path) -> str:
    """ペナラベルの資材マスタ(試験用)。同梱のサンプルの写しを「設定で指定した CSV」として読ませる。

    統合 1.2.31 から、ペナラベルは同梱の data/資材重量.csv(試験用のサンプル値)を読まない
    (共有の資材マスタに届かないだけでサンプルに落ち、間違った NW/GW が刷れたため)。
    """
    dest = Path(home) / "pena_material" / "資材重量.csv"
    dest.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(ROOT / "modules" / "packing_pena_label" / "data" / "資材重量.csv", dest)
    return str(dest)
results = []


def check(name, ok, detail=""):
    results.append((name, ok, detail))
    print("  %s %-44s %s" % ("OK " if ok else "NG ", name, detail))


def files_of(top: Path) -> list:
    return [str(p.relative_to(top)) for p in top.rglob("*")]


class Legacy:
    """1.2.83 以前のブラウザ版の代わり。起動の印(main.lock)を置き、ポートで待ち受けて、様子と停止の頼みに答える"""

    CODE = """
import http.server, json, os, sys, threading, time
busy, lock, app_id = sys.argv[1] == "1", sys.argv[2], "nlm.coil-packing-tools"
class H(http.server.BaseHTTPRequestHandler):
    def say(self, code, body):
        data = json.dumps(body).encode()
        self.send_response(code); self.send_header("Content-Type", "application/json"); self.send_header("Content-Length", str(len(data)))
        self.end_headers(); self.wfile.write(data)
    def do_GET(self):
        self.say(200, {"app_id": app_id, "mode": "main", "version": "1.2.83", "pid": os.getpid(), "ready": True})
    def do_POST(self):
        self.rfile.read(int(self.headers.get("Content-Length") or 0))
        if self.path != "/api/shutdown" or self.headers.get("X-Tool-Token") != "t":
            return self.say(401, {})
        if busy:
            return self.say(409, {"reason": "busy", "running": ["取り込み"]})
        self.say(200, {"ok": True})
        threading.Timer(0.3, lambda: os._exit(0)).start()
    def log_message(self, *a): pass
srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), H)
port = srv.server_address[1]
open(lock, "w", encoding="utf-8").write(json.dumps({"pid": os.getpid(), "port": port, "url": "http://127.0.0.1:%d/" % port, "token": "t", "started_at": time.time()}))
srv.serve_forever()
"""

    def __init__(self, home: Path, lock: Path, busy: bool = False) -> None:
        self.lock = lock
        lock.parent.mkdir(parents=True, exist_ok=True)
        lock.unlink(missing_ok=True)
        self.proc = subprocess.Popen([sys.executable, "-c", self.CODE, "1" if busy else "0", str(lock)], cwd=str(home))
        for _ in range(100):
            try:
                self.url = json.loads(lock.read_text(encoding="utf-8"))["url"]
                break
            except (OSError, ValueError):
                time.sleep(0.1)

    def ended(self) -> bool:
        try:
            return self.proc.wait(timeout=10) == 0
        except subprocess.TimeoutExpired:
            return False

    def __enter__(self):
        return self

    def __exit__(self, *_):
        if self.proc.poll() is None:
            self.proc.kill()
        self.proc.wait(timeout=10)
        self.lock.unlink(missing_ok=True)


def main(argv=None) -> int:
    no_browser = "--no-browser" in (argv or sys.argv[1:])
    home = Path(tempfile.mkdtemp(prefix="cpt-smoke-"))
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0)); port = s.getsockname()[1]
    conf = home / "app.json"
    conf.write_text(json.dumps({
        "app_id": "nlm.coil-packing-tools", "display_name": "コイル梱包ツール",
        "version": json.loads((ROOT / "config" / "app.json").read_text(encoding="utf-8"))["version"],
        "local_dir_name": "CoilPackingTools",
        "server": {"host": "127.0.0.1", "port_retry": 0, "roles": {"main": {"port": port}}},
    }, ensure_ascii=False), encoding="utf-8")
    local = home / "local"
    env = dict(os.environ,
               COIL_PACKING_TOOLS_APP_CONFIG=str(conf),
               COIL_PACKING_TOOLS_LOCAL_DIR=str(local),
               XDG_DATA_HOME=str(home / "xdg-data"), XDG_STATE_HOME=str(home / "xdg-state"),
               LOCALAPPDATA=str(home / "localappdata"),
               PACKING_DETAILS_SHARED_DIR=str(home / "share"),
               PACKING_DETAILS_LOT_DB_DIR=str(home / "lot"), PACKING_DETAILS_KONPO_DB_DIR=str(home / "konpo"),
               COIL_TOOL_MASTER_DB_DIR=str(home / "master"), COIL_TOOL_LOT_DB_DIR=str(home / "lot"),
               PPL_PREFER_ACCESS="0", PPL_MATERIAL_CSV=pena_material_csv(home))
    base = "http://127.0.0.1:%d" % port
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))

    def get(path, headers=None):
        req = urllib.request.Request(base + path, headers=headers or {})
        with opener.open(req, timeout=10) as r:
            return r.status, r.read().decode("utf-8")

    def post(path, payload, headers=None):
        """(HTTP番号, 本文)。断り(4xx)も本文ごと返す。"""
        req = urllib.request.Request(base + path, data=json.dumps(payload).encode(), method="POST",
                                     headers={"Content-Type": "application/json", **(headers or {})})
        try:
            with opener.open(req, timeout=10) as r:
                return r.status, json.loads(r.read().decode("utf-8"))
        except urllib.error.HTTPError as exc:
            try:
                return exc.code, json.loads(exc.read().decode("utf-8"))
            except Exception:
                return exc.code, {}

    print("=" * 76)
    print("■ 起動(ランチャーと同じ経路 = --browser --launcher-protocol 1)")
    check("動いていないとき --status は 1", exe_shell.call(env, home, "--status")[0] == 1)
    run = exe_shell.Running(env, home)
    proc = run.proc
    ready = run.wait_for("ready")
    base = run.url.rstrip("/")
    health = json.loads(get("/api/health")[1]) if ready else None
    check("通知は progress のあと ready が1回だけ", bool(ready) and run.events[0].get("event") == "progress"
          and sum(e.get("event") == "ready" for e in run.events) == 1 and not run.first("契約外の行"))
    check("url は入口だけ・合言葉を含まない", run.url.count("/") == 3 and "?" not in run.url, run.url)
    check("health の app_id・pid が通知と同じ", bool(health) and health["pid"] == ready["pid"] == proc.pid
          and health["app_id"] == ready["app_id"])
    check("起動して準備完了になる", bool(health and health.get("ready")),
          "%.0f秒" % 0 if not health else "stage=%s" % health.get("stage"))
    check("3機能が載っている", bool(health) and [m["key"] for m in health.get("modules", [])] == ["details", "pena", "material"])
    token = exe_shell.page_token(base)
    check("画面にトークンがある", bool(token))
    code, line = exe_shell.call(env, home, "--status", "--text")
    check("--status --text は 0 で、文に URL", code == 0 and run.url in line, line)

    print("■ 2重起動は既存へ合流する")
    second = exe_shell.Running(env, home)
    second.proc.wait(timeout=60)
    again = second.wait_for("ready", timeout=5)
    check("2台目は動いている方の URL・PID で ready(reused)、0 で終わる", second.proc.returncode == 0
          and again.get("reused") is True and again.get("url") == run.url and again.get("pid") == proc.pid)

    print("■ 画面と API")
    st, html = get("/?t=" + token)
    check("統合画面が出る", st == 200 and html.count("<iframe") == 3)
    for path, mark in (("/details/meisai?t=" + token, "コイル梱包明細"), ("/pena/", "梱包ペナ"), ("/material/calc?t=" + token, "資材計算")):
        st, html = get(path); check("開ける: " + path.split("?")[0], st == 200 and mark in html)
    hdr = {"X-Tool-Token": token, "X-Tool-Screen": "smoke"}
    st, body = post("/details/api/screen/claim", {"screen": "smoke"}, hdr)
    check("梱包明細の画面を名乗れる", st == 200, str(body)[:60])
    st, body = post("/details/api/lot", {"lot_no": "L5160Z0"}, hdr)
    check("梱包明細 API がトークンで通る(業務の断りは可)", st not in (401, 403, 409), "HTTP %s %s" % (st, str(body)[:50]))
    st, body = post("/details/api/lot", {"lot_no": "L5160Z0"})
    check("梱包明細 API はトークン無しで断る(401)", st == 401, "HTTP %s" % st)
    st, body = post("/material/api/calc/lot", {"LOT": "A123456"})
    check("資材計算 API はトークン無しで断る(403)", st == 403, "HTTP %s" % st)
    st, body = post("/material/api/calc/lot", {"LOT": "A123456"}, {"X-App-Token": token})
    check("資材計算 API がトークンで通る", st == 200, "HTTP %s" % st)
    st, body = post("/pena/api/state", {})
    check("ペナラベル API はトークン無しで断る(403)", st == 403, "HTTP %s" % st)
    st, body = post("/pena/api/state", {}, {"X-Tool-Token": token})
    check("ペナラベル API がトークンで通る", st == 200 and body.get("ok"))
    st, body = post("/api/alive", {"state": "visible", "reason": "smoke"})
    check("外枠の心拍が見張りへ届く", body.get("watching") is True)
    post("/details/api/screen/release", {"screen": "smoke"}, hdr)     # ブラウザに譲る

    if not no_browser:
        try:
            from playwright.sync_api import sync_playwright
        except ImportError:
            print("  (playwright が無いので画面の確認は飛ばします)")
        else:
            print("■ 画面(実ブラウザ)")
            with sync_playwright() as pw:
                exe = os.environ.get("PLAYWRIGHT_CHROMIUM", "/opt/pw-browsers/chromium")
                br = pw.chromium.launch(executable_path=exe if os.path.exists(exe) else None)
                ctx = br.new_context(viewport={"width": 1366, "height": 900})
                pg = ctx.new_page()
                errs = []
                pg.on("console", lambda m: errs.append(m.text) if m.type == "error" else None)
                alive_calls = []
                pg.on("request", lambda r: alive_calls.append(r.url) if r.url.endswith("/api/alive") else None)
                pg.goto(base + "/?t=" + token); pg.wait_for_timeout(2500)
                tabs = pg.eval_on_selector_all(".tab .tab__label", "e=>e.map(x=>x.textContent.trim())")
                check("タブは 梱包明細・ペナラベル・資材計算", tabs == ["梱包明細", "ペナラベル", "資材計算"], str(tabs))
                f_d = pg.frame(name="cpt-details"); f_p = pg.frame(name="cpt-pena"); f_m = pg.frame(name="cpt-material")
                check("梱包明細の画面が iframe に出る", f_d is not None and f_d.locator("#lotNo").count() == 1)
                check("ペナラベルの画面が iframe に出る", f_p is not None and f_p.locator("#mainForm").count() == 1)
                check("資材計算の画面が iframe に出る", f_m is not None and f_m.locator(".ribbon").count() == 1)
                check("梱包明細は1枚目として通る(2枚目の断りが出ない)", f_d.evaluate("()=>document.getElementById('secondScreen').hidden"))
                check("ペナラベルの覆いが外れる", f_p.evaluate("()=>document.getElementById('screenguard').hidden"))
                check("資材計算の帯が出る", f_m.evaluate("()=>!document.querySelector('.ribbon').hidden"))
                # ペナラベルのタブを見せてから入力し、別のタブへ切り替え、戻る
                pg.click("#tab-pena"); pg.wait_for_timeout(300)
                check("ペナラベルのタブに切り替わる", pg.evaluate("()=>!document.getElementById('pane-pena').hidden && document.getElementById('pane-details').hidden"))
                f_p.fill("#kensaNo", "W123456")
                pg.click("#tab-material"); pg.wait_for_timeout(300)
                check("資材計算のタブに切り替わる", pg.evaluate("()=>!document.getElementById('pane-material').hidden && document.getElementById('pane-pena').hidden"))
                pg.click("#tab-pena"); pg.wait_for_timeout(300)
                check("戻っても入力が残る", f_p.input_value("#kensaNo") == "W123456", f_p.input_value("#kensaNo"))
                pg.reload(); pg.wait_for_timeout(1500)
                check("読み直すと前のタブ(ペナラベル)が開く", pg.evaluate("()=>!document.getElementById('pane-pena').hidden"))
                before = len(alive_calls); pg.wait_for_timeout(1500)
                check("外枠と各機能が心拍を送る", len(alive_calls) >= 1, "%d 回" % len(alive_calls))
                check("接続表示が接続OK", pg.inner_text("#conn") == "接続OK", pg.inner_text("#conn"))
                # 裏に回った合図が届く(裏では心拍が止まっても終わらない)
                pg.evaluate("()=>{Object.defineProperty(document,'visibilityState',{get:()=>'hidden',configurable:true});document.dispatchEvent(new Event('visibilitychange'));}")
                pg.wait_for_timeout(800)
                log_text = "".join(p.read_text(encoding="utf-8") for p in (local / "logs").rglob("*.log"))
                check("裏に回った合図がサーバに届く", "hidden" in log_text and "裏に回りました" in log_text)
                check("コンソールにエラーが無い", not errs, "; ".join(errs)[:200])

                print("■ 印刷(3機能とも)")
                f_p = pg.frame(name="cpt-pena")       # 読み直したので枠を取り直す
                # 前に戻す(裏に回った印を外す)
                pg.evaluate("()=>{Object.defineProperty(document,'visibilityState',{get:()=>'visible',configurable:true});document.dispatchEvent(new Event('visibilitychange'));}")
                # 刷る関数を記録に差し替える(本当の印刷ダイアログは出さない)
                spy = ("()=>{window.__printed=[];window.print=()=>window.__printed.push('外枠');"
                       "document.querySelectorAll('iframe').forEach(f=>{f.contentWindow.print=()=>window.__printed.push(f.name)})}")
                pg.evaluate(spy)
                pg.click("#tab-material"); pg.wait_for_timeout(200)
                pg.click(".brand"); pg.keyboard.press("Control+p"); pg.wait_for_timeout(200)
                check("外枠で Ctrl+P → 見せている資材計算の画面を刷る",
                      pg.evaluate("()=>window.__printed") == ["cpt-material"], str(pg.evaluate("()=>window.__printed")))
                pg.click("#tab-pena"); pg.wait_for_timeout(200)
                f_p.click("#kensaNo"); pg.keyboard.press("Control+p"); pg.wait_for_timeout(200)
                check("ペナラベルの画面の中で Ctrl+P → ペナラベルの画面を刷る(外枠は刷らない)",
                      pg.evaluate("()=>window.__printed") == ["cpt-material", "cpt-pena"], str(pg.evaluate("()=>window.__printed")))
                # 画面の中の印刷ボタン(ペナラベルの「試し刷り」)は、その画面(iframe)の文書を刷る。
                # 位置合わせの画面は統合画面の中で開く(別のタブではない)
                f_p.goto(base + "/pena/labels/calibration"); pg.wait_for_timeout(800)
                f_p = pg.frame(name="cpt-pena")
                pg.evaluate(spy)
                f_p.click("button:has-text('試し刷り')"); pg.wait_for_timeout(200)
                check("ペナラベルの画面の中の「試し刷り」は、その画面だけを刷る",
                      pg.evaluate("()=>window.__printed") == ["cpt-pena"], str(pg.evaluate("()=>window.__printed")))
                f_p.focus("button:has-text('試し刷り')"); pg.keyboard.press("Control+p"); pg.wait_for_timeout(200)
                check("画面を移ったあとも Ctrl+P はその画面を刷る",
                      pg.evaluate("()=>window.__printed") == ["cpt-pena", "cpt-pena"], str(pg.evaluate("()=>window.__printed")))
                f_p.goto(base + "/pena/"); pg.wait_for_timeout(500)
                # 別のタブで開く印刷ページ: 読み込みの失敗・エラーが無く、心拍を送る
                for path, key in (("/pena/tare/print", "pena"), ("/pena/list/print", "pena"),
                                  ("/pena/labels/print?ob=1", "pena"),
                                  ("/material/report/checklist?t=" + token, "material")):
                    tab = ctx.new_page()
                    bad, perrs, beats = [], [], []
                    tab.on("response", lambda r, bad=bad: bad.append("%s %s" % (r.status, r.url)) if r.status >= 400 else None)
                    tab.on("console", lambda m, perrs=perrs: perrs.append(m.text) if m.type == "error" else None)
                    tab.on("request", lambda r, beats=beats: beats.append(r.post_data or "") if r.url.endswith("/api/alive") else None)
                    tab.add_init_script("window.print=function(){}")
                    res = tab.goto(base + path); tab.wait_for_timeout(1200)
                    check("印刷ページが開く: " + path.split("?")[0], res is not None and res.status == 200 and not bad and not perrs,
                          "; ".join(bad + perrs)[:120])
                    check("印刷ページが心拍を送る: " + path.split("?")[0],
                          any(('"client":"tab-%s-' % key) in b.replace(" ", "") for b in beats), "%d 回" % len(beats))
                    tab.close(run_before_unload=True)
                # 統合画面は**タブを閉じるのと同じ閉じ方で**閉じる(閉じた合図が届く)。ブラウザごと落とすと
                # 合図が出ず、入口はまだ画面が居るとみなして(75 秒)、下の停止で「画面で確認中」と断る。
                # 手元では間に合って通り、GitHub Actions では断られた(統合 1.2.69)
                pg.close(run_before_unload=True)
                time.sleep(0.8)
                br.close()

    print("■ 停止(--stop)")
    alive = {"client": "shell-x", "page": "shell-x", "state": "visible"}
    post("/api/alive", {**alive, "unsaved": ["ペナラベル: 新検番"], "fields": []})
    time.sleep(1.5)
    code, line = exe_shell.call(env, home, "--stop")
    check("保存していない入力があると 3 と理由1行", code == 3 and "新検番" in line and "\n" not in line, line)
    code, line = exe_shell.call(env, home, "--status")
    check("--status は busy", code == 0 and json.loads(line)["state"] == "busy", line[:80])
    post("/api/alive", {**alive, "unsaved": [], "fields": []})
    code, line = exe_shell.call(env, home, "--stop")
    try:
        proc.wait(timeout=15); gone = True
    except subprocess.TimeoutExpired:
        gone = False; proc.kill()
    check("止まる", code == 0 and gone, line)
    check("止めたあと --status は 1・--stop は 0", exe_shell.call(env, home, "--status")[0] == 1
          and exe_shell.call(env, home, "--stop")[0] == 0)
    logs = list((local / "logs" / "coilpacking").glob("coilpacking_*.log"))
    check("ログが1つのファイルに集まる", len(logs) == 1 and all(k in logs[0].read_text(encoding="utf-8") for k in ("meisai", "coil_tool", "packing_pena_label")), str([l.name for l in logs]))

    if not no_browser:
        try:
            from playwright.sync_api import sync_playwright
        except ImportError:
            sync_playwright = None
        if sync_playwright is not None:
            print("■ 自動終了: 外枠を閉じても、印刷の別タブが開いていれば終わらない")
            run2 = exe_shell.Running(env, home)
            proc2 = run2.proc
            ready = bool(run2.wait_for("ready"))
            base = run2.url.rstrip("/")
            check("もう一度起動できる", ready)
            if not ready:
                proc2.kill()
                sync_playwright = None
        if sync_playwright is not None:
            token2 = exe_shell.page_token(base)
            # 猶予(8秒)+見張りの刻み(2秒)を越えて待つ
            settle = 14
            with sync_playwright() as pw:
                exe = os.environ.get("PLAYWRIGHT_CHROMIUM", "/opt/pw-browsers/chromium")
                br = pw.chromium.launch(executable_path=exe if os.path.exists(exe) else None)
                ctx = br.new_context(viewport={"width": 1366, "height": 900})
                beats = []
                ctx.on("request", lambda r: beats.append((r.post_data or "").replace(" ", ""))
                       if r.url.endswith("/api/alive") else None)
                shell = ctx.new_page()
                shell.goto(base + "/?t=" + token2); shell.wait_for_timeout(2500)
                check("統合画面の中の画面は別タブの心拍を送らない(外枠が送る)",
                      not any('"client":"tab-' in b for b in beats) and any('"client":"shell-' in b for b in beats))
                ctx.add_init_script("window.print=function(){}")
                sheet = ctx.new_page()             # ペナラベルの印刷ビュー(ふだんは別タブで開く)
                sheet.goto(base + "/pena/tare/print"); sheet.wait_for_timeout(1500)
                paper = ctx.new_page()             # 資材計算のチェックリスト(同じく別タブ)
                paper.goto(base + "/material/report/checklist?t=" + token2); paper.wait_for_timeout(1500)
                check("別タブの印刷ページは心拍を送る",
                      any('"client":"tab-pena-' in b for b in beats) and any('"client":"tab-material-' in b for b in beats))
                shell.close(run_before_unload=True)
                time.sleep(settle)
                check("外枠を閉じても、印刷ページが開いていれば終わらない", proc2.poll() is None)
                st, _ = get("/api/health")
                check("印刷ページはまだサーバに届く", st == 200)
                sheet.close(run_before_unload=True)
                time.sleep(settle)
                check("ペナラベルの印刷ビューを閉じても、資材計算のが開いていれば終わらない", proc2.poll() is None)
                paper.close(run_before_unload=True)
                try:
                    proc2.wait(timeout=settle + 10); ended = True
                except subprocess.TimeoutExpired:
                    ended = False
                check("印刷ページを全部閉じたら自分で終わる", ended)
                br.close()
            if proc2.poll() is None:
                exe_shell.call(env, home, "--stop", "--force")
                try:
                    proc2.wait(timeout=15)
                except subprocess.TimeoutExpired:
                    proc2.kill()
            log_text = "".join(p.read_text(encoding="utf-8") for p in (local / "logs").rglob("*.log"))
            check("ログに「ほかに開いている画面がある」と残る", "ほかに" in log_text and "終了しません" in log_text)
            check("ログに閉じられたので終了したと残る", "誰も見ていないので終了します(画面が閉じられました)" in log_text)
            check("自動終了のあと --status は 1", exe_shell.call(env, home, "--status")[0] == 1)

    print("■ 版: 機能の版だけを上げて配っても、古いプロセスに合流せず入れ替わる")
    copy = home / "app_copy"
    # src-tauri\target(デスクトップ版の作りかけ。数 GB)は要らない。写すと試験の場所があふれる
    shutil.copytree(str(ROOT), str(copy), ignore=shutil.ignore_patterns(
        ".git", "__pycache__", ".pytest_cache", "配布設定", "export", "target", "node_modules"))
    env_copy = dict(env, COIL_PACKING_TOOLS_ROOT=str(copy))
    before = set(files_of(copy))

    def health_of(r):
        nonlocal base
        base = r.url.rstrip("/")
        return json.loads(get("/api/health")[1]) if r.url else {}

    old = exe_shell.Running(env_copy, home)
    old.wait_for("ready")
    h_old = health_of(old)
    check("写しが起動し、版の組を答える", "details=" in h_old.get("version_set", ""), h_old.get("version_set", ""))
    app_json = copy / "modules" / "packing_details" / "config" / "app.json"
    meta = json.loads(app_json.read_text(encoding="utf-8"))

    def set_version(text):
        meta["version"] = text
        app_json.write_text(json.dumps(meta, ensure_ascii=False, indent=2), encoding="utf-8")

    set_version("9.9.8")
    post("/api/alive", {**alive, "unsaved": ["ペナラベル: 新検番"], "fields": []})
    time.sleep(1.5)
    keep = exe_shell.Running(env_copy, home)
    keep.proc.wait(timeout=60)
    check("版が違っても、古い版に保存していない入力があれば止めずにそちらを使う", old.proc.poll() is None
          and keep.proc.returncode == 0 and keep.wait_for("ready", timeout=5).get("url") == old.url)
    post("/api/alive", {**alive, "leaving": True})
    time.sleep(1.5)
    set_version("9.9.9")
    new = exe_shell.Running(env_copy, home)
    got = new.wait_for("ready")
    h_new = health_of(new)
    check("統合ツールの版は同じでも、梱包明細の版が違えば入れ替わる",
          old.proc.poll() is not None and got.get("reused") is False and "details=9.9.9" in h_new.get("version_set", "")
          and h_new.get("version") == h_old.get("version"), h_new.get("version_set", ""))
    exe_shell.call(env_copy, home, "--stop", "--force")
    log_text = "".join(p.read_text(encoding="utf-8") for p in (local / "logs").rglob("*.log"))
    check("ログに何の版を入れ替えたかが残る", "を立て直します: 0" in log_text)

    print("■ 1.2.83 以前のブラウザ版(Python がポートで待ち受ける)が動いているとき")
    lock = local / "runtime" / "main.lock"
    with Legacy(home, lock, busy=True) as old_one:
        joined = exe_shell.Running(env, home)
        joined.proc.wait(timeout=60)
        check("前の版が取り込みの途中なら、止めずにその画面へ合流する(その URL で ready・reused)", joined.proc.returncode == 0
              and joined.wait_for("ready", timeout=5).get("reused") is True and joined.url == old_one.url, joined.url)
        code, line = exe_shell.call(env, home, "--stop")
        check("--stop も断る(3)", code == 3 and old_one.proc.poll() is None, line)
    with Legacy(home, lock) as old_one:
        new = exe_shell.Running(env, home)
        got = new.wait_for("ready")
        check("前の版が空いていれば、先に終わってもらってから起動する", got.get("reused") is False and old_one.ended() and not lock.exists(), got)
        code, line = exe_shell.call(env, home, "--stop", "--force")
        check("そのあと止まる", code == 0 and new.proc.wait(timeout=30) == 0, line)
    with Legacy(home, lock) as old_one:
        code, line = exe_shell.call(env, home, "--stop")
        check("--stop で前の版を止められる", code == 0 and old_one.ended() and not lock.exists(), line)
    check("ログに起動した版の一覧が残る", "版: コイル梱包ツール" in log_text and "梱包明細 9.9.9" in log_text)
    check("参照パスと手元の写しの見比べ(15 分おき)が始まる(統合 1.2.77)",
          "参照パスと手元の写しの見比べを 15 分おきに行います" in log_text)
    check("ログに3機能の手元の領域と手元DBが残る",
          all(("%s: 手元の領域" % k) in log_text for k in ("梱包明細", "ペナラベル", "資材計算")))
    made = sorted(set(files_of(copy)) - before)
    check("アプリのフォルダに何も書かない", not made, ", ".join(made[:3]))

    print("=" * 76)
    ng = [r for r in results if not r[1]]
    print("結果: %d 項目中 %d 件 NG" % (len(results), len(ng)))
    return 1 if ng else 0


if __name__ == "__main__":
    sys.exit(main())
