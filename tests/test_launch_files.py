r"""起動ファイル(.bat / .vbs)の作りを固定する

**Linux上で編集して、Windowsで実行する**という組み合わせなので、
文字コードと改行はここで機械的に押さえておかないと静かに壊れる。
壊れたことは現場で「ダブルクリックしても何も起きない」として現れ、
原因にたどり着くまでに時間がかかる。

【なぜ CP932 なのか】
- `.bat` は **cmd.exe がコンソールのコードページで解釈する**。
  日本語Windowsの既定は932なので、ファイルもCP932でなければならない。
- `.vbs` は **WSH がシステムANSIコードページで読む**。同じく932。
  (UTF-16LE+BOM でも読めるが、gitがバイナリ扱いにするので採らない)

【CP932 で特に危ないもの】
CP932の2バイト目は 0x40〜0x7E / 0x80〜0xFC。つまり `\`(0x5C)や
`@`(0x40)がそのまま2バイト目に現れる。コードページがずれた状態で
読まれると、`表`(0x95 5C)や`ソ`(0x83 5C)が「?\」のように化けて、
表示だけでなく**解釈まで変わる**。だから `chcp 932` を、
非ASCIIが出てくるより前に置く。
"""
from __future__ import annotations

import re
import sys
import unittest
from pathlib import Path

_ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(_ROOT))

# 人が押すのは3本だけ。**中身はどれも コイル梱包ツール.exe の呼び出しだけ**(連携契約 v1 §2):
#
#   Start.vbs … ブラウザ版の通常起動
#   start.bat … 診断起動(コンソールを開いたまま経過を出す)
#   stop.bat  … 停止(窓・ブラウザ版のどちらも)
#
# ランチャーが使う2本(連携契約 v1 §8)。人は押さない:
#
#   launcher_check.bat … 起動確認
#   launcher_stop.bat  … 終了。質問も一時停止もしない
#
# **入口を増やすほど、同じ不具合が別の経路に残る。**
PEOPLE_BATCH = ("start.bat", "stop.bat")
LAUNCHER_BATCH = ("launcher_check.bat", "launcher_stop.bat")
BATCH_FILES = PEOPLE_BATCH + LAUNCHER_BATCH
VBS_FILES = ("Start.vbs",)
LAUNCH_FILES = BATCH_FILES + VBS_FILES

# どのファイルにも必ず入っている語。CP932として読めることの確認に使う
# (UTF-8で保存されていると、CP932で読んだときに化けて一致しない)
MARKER = "コイル梱包ツール"

# バッチのコードページ指定。非ASCIIより前に無ければ意味がない
CHCP = "chcp 932"

# 2バイト目がバッチの特殊文字になるCP932の文字。
# コードページがずれると、この文字が特殊文字として解釈されうる
_TRAIL_META = {0x5C: "\\", 0x5E: "^", 0x7C: "|", 0x26: "&", 0x3C: "<",
               0x3E: ">", 0x25: "%", 0x22: '"', 0x28: "(", 0x29: ")",
               0x40: "@"}


def read_bytes(name: str) -> bytes:
    return (_ROOT / name).read_bytes()


def read_text(name: str) -> str:
    return read_bytes(name).decode("cp932")


def first_non_ascii(data: bytes) -> int:
    """最初の非ASCIIバイトの位置。全部ASCIIなら `len(data)`。"""
    for i, byte in enumerate(data):
        if byte > 0x7F:
            return i
    return len(data)


def _commands(text: str) -> list[str]:
    """実行される行だけ。注釈(`rem`)・空行・ラベルは外す。

    注釈で「`cd /d` は使わない」と書くことがあるので、
    文面の検査は実行される行に限る。
    """
    lines = []
    for line in text.splitlines():
        stripped = line.strip()
        if not stripped or stripped.startswith(":"):
            continue
        if stripped.lower().startswith("rem") or stripped.startswith("::"):
            continue
        lines.append(stripped)
    return lines


def risky_chars(data: bytes) -> list[tuple[str, str]]:
    """2バイト目がバッチの特殊文字になる文字を拾う。"""
    found, i = [], 0
    while i < len(data):
        lead = data[i]
        if (0x81 <= lead <= 0x9F) or (0xE0 <= lead <= 0xFC):
            if i + 1 < len(data) and data[i + 1] in _TRAIL_META:
                found.append((data[i:i + 2].decode("cp932", "replace"),
                              _TRAIL_META[data[i + 1]]))
            i += 2
        else:
            i += 1
    return found


# ==================================================================
# 文字コードと改行
# ==================================================================
class EncodingTests(unittest.TestCase):
    def test_全部そろっている(self) -> None:
        for name in LAUNCH_FILES:
            with self.subTest(name=name):
                self.assertTrue((_ROOT / name).exists(), f"{name} がありません")

    def test_起動ファイルはこれだけ(self) -> None:
        """入口が増えていないか。

        ダブルクリックできるファイルが並ぶほど、現場は「どれを押すか」を
        覚えることになる(基盤仕様書 2.1 が入口を絞れと言っている理由)。
        増やすときは、ここに足して意図を明示する。
        """
        found = {p.name for p in _ROOT.glob("*.bat")} | {p.name for p in _ROOT.glob("*.vbs")}
        self.assertEqual(found, set(LAUNCH_FILES))

    def test_CP932で読める(self) -> None:
        for name in LAUNCH_FILES:
            with self.subTest(name=name):
                try:
                    read_bytes(name).decode("cp932")
                except UnicodeDecodeError as exc:
                    self.fail(f"{name} はCP932ではありません: {exc}")

    def test_CP932として意味が通る(self) -> None:
        """UTF-8で保存し直されていないか。

        UTF-8のままだとCP932で読めてしまうことがあるが、中身は化ける。
        「読めるか」ではなく「正しい語になるか」で見る。
        """
        for name in LAUNCH_FILES:
            with self.subTest(name=name):
                self.assertIn(MARKER, read_text(name),
                              f"{name} がUTF-8等で保存されていませんか")

    def test_BOMを付けない(self) -> None:
        """cmd.exe は先頭のBOMをコマンドとして読もうとして失敗する。"""
        for name in LAUNCH_FILES:
            with self.subTest(name=name):
                data = read_bytes(name)
                self.assertNotEqual(data[:3], b"\xef\xbb\xbf", "UTF-8 BOM があります")
                self.assertNotIn(data[:2], (b"\xff\xfe", b"\xfe\xff"),
                                 "UTF-16 BOM があります")

    def test_改行はCRLF(self) -> None:
        """LFだけだと、`goto` のラベル解決などで挙動が変わることがある。"""
        for name in LAUNCH_FILES:
            with self.subTest(name=name):
                data = read_bytes(name)
                lone_lf = data.count(b"\n") - data.count(b"\r\n")
                self.assertEqual(lone_lf, 0, f"{name} に単独のLFがあります")
                lone_cr = data.count(b"\r") - data.count(b"\r\n")
                self.assertEqual(lone_cr, 0, f"{name} に単独のCRがあります")

    def test_gitが改行を変えない(self) -> None:
        """`.gitattributes` が無いと、`core.autocrlf` の設定次第で
        取り出したファイルがLFになる端末が出る。"""
        attrs = (_ROOT / ".gitattributes")
        self.assertTrue(attrs.exists(), ".gitattributes がありません")
        text = attrs.read_text(encoding="utf-8")
        for pattern in ("*.bat", "*.vbs"):
            with self.subTest(pattern=pattern):
                self.assertRegex(text, rf"{re.escape(pattern)}\s+text\s+eol=crlf")


# ==================================================================
# バッチファイル
# ==================================================================
class BatchTests(unittest.TestCase):
    def test_日本語より前にコードページを決める(self) -> None:
        """`chcp` が後ろにあると、そこまでの行が化けたまま解釈される。"""
        for name in BATCH_FILES:
            with self.subTest(name=name):
                data = read_bytes(name)
                position = data.find(CHCP.encode("ascii"))
                self.assertNotEqual(position, -1, f"{name} に {CHCP} がありません")
                self.assertLess(position, first_non_ascii(data),
                                f"{name} の {CHCP} が日本語より後ろにあります")

    def test_危ない文字があることを踏まえている(self) -> None:
        """`表` や `ソ` は2バイト目が `\\`。この試験は「危ない文字が
        入っていないこと」ではなく、**入っていても chcp で守れている**
        ことを確かめる(日本語を書くなとは言えないので)。"""
        for name in BATCH_FILES:
            with self.subTest(name=name):
                data = read_bytes(name)
                if not risky_chars(data):
                    continue
                self.assertLess(data.find(CHCP.encode("ascii")),
                                first_non_ascii(data))

    def test_現在地に頼らない(self) -> None:
        """アプリを共有フォルダに置く運用がある(UNC の道は現在地にできない)。exe は絶対の道で呼ぶ。"""
        for name in BATCH_FILES:
            with self.subTest(name=name):
                commands = _commands(read_text(name))
                self.assertIn('set "EXE=%~dp0コイル梱包ツール.exe"', commands)
                for line in commands:
                    self.assertNotRegex(line, r"^(cd|pushd|python|cscript)\b", "exe の呼び出しだけ")

    def test_括弧の中に括弧を書かない(self) -> None:
        """`if ( ... )` の中の `)` はブロックの終わりとして読まれる。

        日本語の全角括弧は無害だが、半角を混ぜると途中で切れる。
        """
        for name in BATCH_FILES:
            with self.subTest(name=name):
                depth = 0
                for lineno, line in enumerate(read_text(name).splitlines(), 1):
                    stripped = line.strip()
                    if stripped.lower().startswith("rem"):
                        continue
                    if depth > 0 and stripped.lower().startswith("echo "):
                        body = stripped[5:]
                        self.assertNotIn("(", body, f"{name}:{lineno}")
                        self.assertNotIn(")", body, f"{name}:{lineno}")
                        continue
                    depth += line.count("(") - line.count(")")
                    depth = max(depth, 0)

    def test_失敗したら理由を読ませてから閉じる(self) -> None:
        """`pause` が無いと、窓が一瞬で消えて何も読めない。"""
        for name in PEOPLE_BATCH:
            with self.subTest(name=name):
                self.assertIn("pause", read_text(name))

    def test_stop_batはランチャー189の決まりに合わせる(self) -> None:
        """業務ツール統合ランチャー 1.8.9「更新のため全 PC で止める」(統合 1.2.64)。

        /nopause か STOP_NOPAUSE=1 で質問も一時停止も飛ばす。exe の終了コードをそのまま返す。
        """
        commands = _commands(read_text("stop.bat"))
        self.assertIn('if "%STOP_NOPAUSE%"=="1" set "NOPAUSE=1"', commands)
        self.assertIn('for %%A in (%*) do if /i "%%~A"=="/nopause" set "NOPAUSE=1"', commands)
        self.assertIn("endlocal & exit /b %CODE%", commands)
        pauses = [c for c in commands if c.endswith("pause") and "nopause" not in c.lower()]
        self.assertEqual(pauses, [], "一時停止はどれも NOPAUSE で飛ばせる")

    def test_stop_batは3のときだけ人に聞いてから強制する(self) -> None:
        """現場の決め(第1段の照合 8): 理由を見せて Y/N。既定は N。押せない状態なら聞かずに 3。"""
        commands = _commands(read_text("stop.bat"))
        at = [commands.index(c) for c in (
            'start "" /b /wait "%EXE%" --stop %*',
            'if not "%CODE%"=="3" goto :failed',
            'if "%NOPAUSE%"=="1" goto :end',
            'start "" /b /wait "%EXE%" --can-ask',
            'if errorlevel 1 goto :end',
            'set "ANSWER="',
            'if /i not "%ANSWER%"=="Y" goto :end',
            'start "" /b /wait "%EXE%" --stop --force')]
        self.assertEqual(at, sorted(at), "この順番でなければ、聞かずに強制してしまう")

    def test_ランチャー用の2本は呼んで返すだけ(self) -> None:
        """連携契約 v1 §8。質問・一時停止で止まると、ランチャーが時間切れになる。"""
        for name, call in (("launcher_check.bat", "--status --text"), ("launcher_stop.bat", "--stop %*")):
            with self.subTest(name=name):
                commands = _commands(read_text(name))
                self.assertEqual(commands[-2:], [f'start "" /b /wait "%EXE%" {call}', "exit /b %errorlevel%"])
                text = "\n".join(commands).lower()
                for word in ("pause", "set /p", "choice", "timeout"):
                    self.assertNotIn(word, text)


# ==================================================================
# VBScript
# ==================================================================
class VbsTests(unittest.TestCase):
    def test_Option_Explicitがある(self) -> None:
        """綴り間違いを実行時に見つけられるようにする。"""
        for name in VBS_FILES:
            with self.subTest(name=name):
                self.assertIn("Option Explicit", read_text(name))

    def test_宣言した変数を全部使う(self) -> None:
        """使わない `Dim` は、直し忘れの跡であることが多い。"""
        for name in VBS_FILES:
            with self.subTest(name=name):
                text = read_text(name)
                declared = re.search(r"^Dim (.+)$", text, re.MULTILINE)
                self.assertIsNotNone(declared)
                for var in (v.strip() for v in declared.group(1).split(",")):
                    uses = len(re.findall(rf"\b{re.escape(var)}\b", text))
                    self.assertGreater(uses, 1, f"{name}: {var} が使われていません")

    def test_本体の有無を確かめる(self) -> None:
        """このファイルだけをデスクトップにコピーする使い方が実際にあるので、そこで気づけるようにする。"""
        text = read_text("Start.vbs")
        self.assertIn("FileExists", text)
        self.assertIn("コイル梱包ツール.exe", text)

    def test_ブラウザ版のexeを呼ぶだけ(self) -> None:
        code = "\n".join(l for l in read_text("Start.vbs").splitlines() if not l.lstrip().startswith("'"))
        self.assertEqual(code.count("shell.Run"), 1)
        self.assertIn('" --browser", 1, False', code)
        self.assertNotIn("python", code.lower())

    def test_絶対パスで渡す(self) -> None:
        """共有フォルダから実行されると、作業フォルダ頼みでは見つからない。"""
        for name in VBS_FILES:
            with self.subTest(name=name):
                text = read_text(name)
                self.assertIn("BuildPath", text)
                self.assertIn("Chr(34)", text, "空白を含むパスを引用していません")

    def test_失敗したら止まる(self) -> None:
        for name in VBS_FILES:
            with self.subTest(name=name):
                text = read_text(name)
                self.assertEqual(text.count("WScript.Quit 1"),
                                 text.count("MsgBox "),
                                 f"{name}: 知らせたのに続行している箇所があります")

    def test_引数を受けない(self) -> None:
        """ランチャーは `WScript.Arguments` があると「--no-browser」を勧め、ツールごとに登録が変わる。"""
        self.assertNotIn("WScript.Arguments", read_text("Start.vbs"))

    def test_通常起動はモードを指定しない(self) -> None:
        """**どのモードで開くかは端末が決める**(`アクセス権限` マスタ)。

        ここで `--mode` を渡すと、権限とショートカットという2つの
        出どころができる。資材の端末で現場のほうを押したときに、
        「発注一覧が出ない」を権限の問題として調べることになる。
        """
        text = read_text("Start.vbs")
        self.assertNotIn("--mode", text)
        self.assertNotIn("--role", text)


# ==================================================================
# pythonw で動かしたとき
# ==================================================================
class NoConsoleTests(unittest.TestCase):
    """`pythonw.exe` では `sys.stdout` / `sys.stderr` が `None` になる。

    `pythonw start_app.py` で直に起こしたとき(外枠を通さない開発・調べ物)の話。
    """

    def test_コンソールが無ければ画面用ハンドラを付けない(self) -> None:
        """`StreamHandler()` は `stream = None` を抱え、1行ごとに
        `None.write` で例外を起こす(`logging` が握りつぶすので
        表には出ない)。選定は実データ1件で数千行のDEBUGを出す。
        """
        import logging
        from common import logging_utils

        original = sys.stderr
        sys.stderr = None
        try:
            self.assertFalse(logging_utils._has_console())
        finally:
            sys.stderr = original

        # 実際のハンドラ構成でも確かめる
        logger = logging.getLogger("meisai")
        for handler in logger.handlers:
            if isinstance(handler, logging.StreamHandler) and not isinstance(
                    handler, logging.FileHandler):
                self.assertIsNotNone(handler.stream,
                                     "書き先の無いハンドラが付いています")

    def test_コンソールがあれば判定は真(self) -> None:
        from common import logging_utils
        self.assertTrue(logging_utils._has_console())


if __name__ == "__main__":
    unittest.main()
