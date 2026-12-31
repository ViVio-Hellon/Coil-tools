#!/usr/bin/env python3
"""配る形のフォルダを、人とランチャーが使うとおりに動かして確かめる(GitHub Actions の Windows)

    python tools/check_windows.py --trial <make_trial.py が作ったフォルダ>

【配る一式(機側ツール\\)】いまの Python 版ランチャーと同じ手順 = 起動ファイルを起こし、
launcher_check.bat が 0 を返すまでたずね、launcher_stop.bat で止める。
    1. コイル梱包ツール.exe   2. Start.vbs   3. stop.bat の戻り値(人のいない所では質問しない)   4. start.bat --check
【試しの一式】試しに起動.bat をダブルクリックと同じ形で起こし、写しだけを使うことを確かめる。

道には空白・かっこ・日本語を入れる。設定・データは使い捨てのフォルダに置く。
"""
from __future__ import annotations

import argparse
import ctypes
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path[:0] = [str(ROOT / "tools"), str(ROOT / "scripts")]
import exe_shell  # noqa: E402
from desktop_smoke import isolated_env  # noqa: E402

LIMIT = 90.0                          # いまのランチャーが起動失敗とみなすまで(秒)
URL = re.compile(r"http://(127\.0\.0\.1|localhost):(\d{2,5})/[^\s)」）]*")   # ランチャーの tool_entries と同じ
results: list = []


def check(label: str, ok, detail="") -> None:
    results.append(bool(ok))
    print(f"  {'OK' if ok else 'NG'}  {label}  {str(detail)[:200]}", flush=True)


def bat(path: Path, env: dict, *args, timeout: float = 90) -> tuple:
    """(終了コード, 最後の行)。出力はランチャーと同じく一時ファイルで受ける。"""
    line = " ".join(['"%s"' % path, *args])
    with tempfile.TemporaryFile() as out:
        proc = subprocess.Popen('cmd.exe /d /s /c "%s"' % line, env=env, cwd=str(path.parent),
                                stdin=subprocess.DEVNULL, stdout=out, stderr=subprocess.STDOUT)
        try:
            code = proc.wait(timeout=timeout)
        except subprocess.TimeoutExpired:
            subprocess.run(["taskkill", "/F", "/T", "/PID", str(proc.pid)], capture_output=True)
            code = "終わらない"
        out.seek(0)
        data = out.read()
    try:
        text = data.decode("utf-8")
    except UnicodeDecodeError:
        text = data.decode("cp932", "replace")
    lines = [x.strip() for x in text.splitlines() if x.strip()]
    return code, (lines[-1] if lines else ""), lines


def wait_ready(folder: Path, env: dict) -> tuple:
    began = time.monotonic()
    seen: list = []
    while time.monotonic() - began < LIMIT:
        code, line, _ = bat(folder / "launcher_check.bat", env, timeout=10)
        if code not in seen:
            seen.append(code)
        if code == 0:
            return True, time.monotonic() - began, line, seen
        time.sleep(0.5)
    return False, time.monotonic() - began, line, seen


def as_launcher(folder: Path, work: Path) -> None:
    env = isolated_env(work)
    for name in ("COIL_PACKING_TOOLS_ROOT",):
        env.pop(name)                                   # 配る形では、exe のある所が本体
    exe = folder / "コイル梱包ツール.exe"
    if ctypes.windll.kernel32.GetACP() != 932:
        # .vbs は PC の文字コード(日本語 Windows は 932)で読まれる。英語版の Windows では日本語の名前が
        # 化けるので、Start.vbs が次に探す英字の名前でも置く(日本語の名前での起動は実機で確かめる)
        shutil.copy2(exe, folder / "CoilPackingTools.exe")
        print("  (この PC は日本語 Windows ではないので、Start.vbs は CoilPackingTools.exe を起こす)")
    for label, command in (("コイル梱包ツール.exe", [str(exe)]),
                           ("Start.vbs", ["wscript.exe", str(folder / "Start.vbs")])):
        print(f"■ いまのランチャーの手順: {label}")
        code, line, _ = bat(folder / "launcher_check.bat", env)
        check("起動の前は 1(動いていない)", code == 1, (code, line))
        started = subprocess.Popen(command, env=env, cwd=str(folder))
        ok, sec, line, seen = wait_ready(folder, env)
        check("90秒以内に 0(使える)になる", ok, f"{sec:.1f}秒 {seen} {line}")
        if label == "Start.vbs":
            check("Start.vbs はすぐ戻る", started.poll() == 0, started.poll())
            url = URL.search(line[:80])                 # ランチャーは80字までを見る
            check("答えの行にいまの URL がある(ポートの決め打ちがいらない)", url, line)
            if started.poll() is None:
                started.kill()                          # 自分が起こした wscript(知らせの窓で止まっている)
        code, line, lines = bat(folder / "launcher_stop.bat", env)
        check("launcher_stop.bat は 0 と1行", code == 0 and len(lines) == 1, (code, lines))
        code, line, _ = bat(folder / "launcher_check.bat", env)
        check("止めたあとは 1", code == 1, (code, line))

    print("■ stop.bat・start.bat")
    busy = exe_shell.Running(dict(env, LAUNCHER_CONTRACT_TEST_BUSY="1", COIL_PACKING_TOOLS_TEST_EXE=str(exe)), folder)
    check("(準備)処理中の状態で起動", busy.wait_for("ready", timeout=LIMIT))
    code, line, lines = bat(folder / "stop.bat", env)
    check("stop.bat: 処理中は 3。キーを押せない所では質問しない",
          code == 3 and not any("強制終了" in x for x in lines), (code, lines))
    code, line, lines = bat(folder / "stop.bat", dict(env, STOP_NOPAUSE="1"), "--force")
    check("stop.bat --force は 0 で止まる", code == 0 and busy.proc.wait(timeout=20) is not None, (code, lines))
    code, line, lines = bat(folder / "start.bat", env, "--check")
    check("start.bat --check は 0", code == 0, lines[-3:])


def ready_means_ready(exe: Path, work: Path, times: int = 3, desktop: bool = True) -> None:
    """`ready` のすぐあとの `--status` が、必ず 0(使える)を返すか。

    準備中から別の exe が状態をたずね続ける中で起動する(状態ファイルの書き換えと読み取りをぶつける)。
    """
    print("■ ready のあとの --status")
    for label, args in (("デスクトップ版", ("--launcher-protocol", "1")),
                        ("ブラウザ版", ("--browser", "--launcher-protocol", "1")))[0 if desktop else 1:]:
        env = dict(isolated_env(work), COIL_PACKING_TOOLS_TEST_EXE=str(exe))
        codes: list = []
        for _ in range(times):
            stop = threading.Event()

            def ask() -> None:
                while not stop.is_set():
                    exe_shell.call(env, exe.parent, "--status")

            askers = [threading.Thread(target=ask, daemon=True) for _ in range(2)]
            for t in askers:
                t.start()
            run = exe_shell.Running(env, exe.parent, args)
            ready = run.wait_for("ready", "error", timeout=LIMIT)
            for _ in range(5):
                codes.append(exe_shell.call(env, exe.parent, "--status")[0] if ready.get("event") == "ready" else ready)
            stop.set()
            for t in askers:
                t.join(20)
            exe_shell.call(env, exe.parent, "--stop", "--force")
            run.proc.wait(timeout=30)
        check(f"{label}: ready のあとはすぐ 0({times}回起動・5回ずつ)", codes == [0] * (5 * times), codes)


def digest(root: Path) -> dict:
    return {str(p): (hashlib.sha256(p.read_bytes()).hexdigest(), p.stat().st_mtime_ns)
            for p in root.rglob("*") if p.is_file()}


def console(path: Path, env: dict, work: Path, *args) -> dict:
    """新しい黒い窓で動かして、窓に出た文字を読む(`tools/console_text.py`)。"""
    out = work / "窓の文字.json"
    out.unlink(missing_ok=True)
    line = " ".join(['"%s"' % path, *args])
    subprocess.run([sys.executable, str(ROOT / "tools" / "console_text.py"), str(out), line], env=env,
                   cwd=str(path.parent), creationflags=subprocess.CREATE_NEW_CONSOLE, timeout=180)
    return json.loads(out.read_text(encoding="utf-8"))


def shown(seen: dict, text: str) -> bool:
    """窓にその文がそのまま出ているか。折り返し・空白・全角の2マスぶんの重なりは見ない。"""
    def flat(value: str) -> str:
        return re.sub(r"(.)\1+", r"\1", re.sub(r"\s", "", value))
    return flat(text) in flat("".join(seen["lines"]))


def in_japanese(run: Path, env: dict, work: Path) -> None:
    """日本語版の Windows と同じ文字コード(932)で、知らせが化けずに出るか。

    - ダブルクリックしたときの黒い窓: 窓のコードページを 932 にして、**窓に出た文字**を読む
    - 出力をファイルやパイプで受けたとき: 日本語版の Python は CP932 で書く。CP932 として読めて `?` が無い
    """
    print("■ 試しに起動.bat(日本語の表示)")
    seen = console(run, env, work)
    check("窓のコードページは 932", seen["codepage"] == 932, seen["codepage"])
    check("窓に、使う写しの場所が日本語で出る", shown(seen, "前に写したものを使います:"), seen["lines"])
    check("窓に、終わりの知らせが日本語で出る", shown(seen, "起動しました。この窓は閉じます。"), seen["lines"])
    bat(run, env, "--stop", "--force")
    # Python が無い PC の知らせは bat 自身が出す(窓のコードページで読まれる)
    bare = {k: v for k, v in env.items() if k.upper() != "PATH"}
    bare["PATH"] = str(Path(os.environ["SystemRoot"]) / "System32")
    seen = console(run, bare, work, "--status")
    check("Python が無いときの知らせも日本語で出る", seen["code"] == 1 and shown(seen, "[エラー] Python が見つかりません。"),
          seen)
    done = subprocess.run([sys.executable, str(run.parent / "中身" / "trial.py")], env=dict(env, PYTHONIOENCODING="cp932"),
                          capture_output=True, timeout=300)
    try:
        text = done.stdout.decode("cp932")
    except UnicodeDecodeError as exc:
        text = f"CP932 として読めません: {exc}"
    check("ファイルで受けた知らせも CP932 で読める", done.returncode == 0 and "起動しました。この窓は閉じます。" in text
          and "?" not in text, text)
    bat(run, env, "--stop", "--force")


def as_trial(top: Path, work: Path) -> None:
    """ふだんの設定がある PC で、試しに起動.bat を動かす。"""
    print("■ 試しに起動.bat")
    usual = work / "ふだんの LOCALAPPDATA"
    share = work / "共有"
    (share / "台帳").mkdir(parents=True)
    for item in (top / "中身" / "見本データ" / "lot").iterdir():
        shutil.copy2(item, share / "台帳")
    conf = usual / "PackingDetails" / "data" / "user_config.json"
    conf.parent.mkdir(parents=True)
    conf.write_text(json.dumps({"lot_db_dir": str(share / "台帳")}, ensure_ascii=False), encoding="utf-8")
    before = {**digest(usual), **digest(share)}
    env = {k: v for k, v in os.environ.items() if not k.startswith(("COIL_", "PACKING_", "PPL_"))}
    env.update(LOCALAPPDATA=str(usual), COIL_PACKING_TOOLS_QUIET="1")
    run = top / "試しに起動.bat"
    code, line, lines = bat(run, env, timeout=300)
    check("ダブルクリックと同じ形で起動でき、窓を残さず終わる(0)", code == 0, lines)
    began = time.monotonic()
    while bat(run, env, "--status", "--text")[0] != 0 and time.monotonic() - began < LIMIT:
        time.sleep(1)
    code, line, _ = bat(run, env, "--status", "--text")
    check("窓が使えるようになる", code == 0 and "デスクトップ" in line, (f"{time.monotonic() - began:.0f}秒", line))
    code, line, _ = bat(run, env, "--stop", "--force")
    check("止まる", code == 0, line)

    code, line, lines = bat(run, env, "--browser", timeout=300)
    began = time.monotonic()
    while bat(run, env, "--status", "--text")[0] != 0 and time.monotonic() - began < LIMIT:
        time.sleep(1)
    code, line, _ = bat(run, env, "--status", "--text")
    url = URL.search(line)
    check("ブラウザ版でも試せる", code == 0 and url, line)
    if url:
        base = url.group(0).rstrip("/")
        token = exe_shell.page_token(base)

        def post(path: str, body: dict) -> dict:
            request = urllib.request.Request(
                base + path, data=json.dumps(body).encode(),
                headers={"Content-Type": "application/json", "X-Tool-Token": token, "X-Tool-Screen": "trial"})
            try:
                with urllib.request.build_opener(urllib.request.ProxyHandler({})).open(request, timeout=60) as res:
                    return json.loads(res.read().decode("utf-8"))
            except urllib.error.HTTPError as exc:
                return {"HTTP": exc.code, "body": exc.read().decode("utf-8")[:150]}
        for _ in range(5):          # 自分で開いたブラウザの画面も名乗るので、「引き継ぐ」を押したのと同じ形で移してもらう
            post("/details/api/screen/take-over", {})
            post("/details/api/screen/claim", {"screen": "trial"})
            got = post("/details/api/lot", {"lot_no": "L5160Z0", "importing_ok": True})
            if got.get("HTTP") != 409:
                break
            time.sleep(1)
        check("写した台帳でロットが引ける", "L5160Z0" in json.dumps(got, ensure_ascii=False) and got.get("ok", True)
              and "HTTP" not in got, str(got)[:150])
    code, line, _ = bat(run, env, "--stop", "--force")
    check("ブラウザ版も止まる", code == 0, line)
    in_japanese(run, env, work)
    check("ふだんの設定・データと共有は1バイトも変わらない", {**digest(usual), **digest(share)} == before,
          sorted(set(digest(usual)) - set(before))[:3])


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--trial", required=True)
    args = ap.parse_args()
    work = Path(tempfile.mkdtemp(prefix="cpt-win-"))
    top = work / "業務 ツール(試し)"
    shutil.copytree(args.trial, top)
    as_launcher(top / "機側ツール", work / "launcher")
    ready_means_ready(top / "機側ツール" / "コイル梱包ツール.exe", work / "ready")
    as_trial(top, work)
    print(f"結果: {len(results)} 項目中 {results.count(False)} 件 NG")
    return 1 if False in results else 0


if __name__ == "__main__":
    sys.exit(main())
