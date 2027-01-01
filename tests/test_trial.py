"""現場で試す一式(tools/make_trial.py)と「試しに起動.bat」── 写しだけを使い、元の設定・共有のファイルに触らない

exe(Linux では coil-headless)を本当に起こして確かめる。先に exe を作っておく
"""
from __future__ import annotations

import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "tools"))
import check_trial  # noqa: E402
import exe_shell  # noqa: E402


def _digest(root: Path) -> dict:
    return {str(p.relative_to(root)): (hashlib.sha256(p.read_bytes()).hexdigest(), p.stat().st_mtime_ns)
            for p in root.rglob("*") if p.is_file()}


class TrialTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.base = Path(tempfile.mkdtemp(prefix="trial_"))
        cls.addClassCleanup(shutil.rmtree, cls.base, True)
        exe = exe_shell.find()
        cls.made = cls.base / "展開 先(1)"
        subprocess.run([sys.executable, str(ROOT / "tools" / "make_trial.py"), "--exe", exe, "--out", str(cls.made)],
                       check=True, stdout=subprocess.DEVNULL, env={**os.environ, "PYTHONIOENCODING": "utf-8"})

    def setUp(self):
        self.top = self.made
        self.trial = self.top / "試し用データ"
        shutil.rmtree(self.trial, True)
        self.addCleanup(shutil.rmtree, self.trial, True)

    def run_trial(self, local: Path) -> list:
        """「試しに起動.bat」がすること。起こしたものは必ず止める"""
        plain = {k: v for k, v in os.environ.items() if not k.startswith(("COIL_", "PACKING_", "PPL_", "PACKAGING_"))}
        plain.update(LOCALAPPDATA=str(local), XDG_DATA_HOME=str(local), COIL_PACKING_TOOLS_ROOT=str(self.top / "機側ツール"), COIL_PACKING_TOOLS_QUIET="1")
        call = lambda *a: subprocess.run([exe_shell.find(), "--trial", *a], env=plain, capture_output=True, timeout=120)  # noqa: E731
        try:
            # ランチャーからの起こし方 = ブラウザは開かない(開いた Edge が試し用データの中に自分のファイルを置き、片付けられなくなる)
            done = call("--browser", "--launcher-protocol", "1")
            self.assertEqual(done.returncode, 0, done.stdout.decode("utf-8"))
            return done.stdout.decode("utf-8").splitlines()
        finally:
            end = time.monotonic() + 90
            while (code := call("--status").returncode) != 0 and time.monotonic() < end:
                time.sleep(0.3)
            # ふだんの方の状態・停止は、試しの方と別(取り違えると、仕事中の方を止めてしまう)
            usual = subprocess.run([exe_shell.find(), "--status"], env=plain, capture_output=True, timeout=120).returncode
            stopped = call("--stop", "--force").returncode
            self.assertEqual((code, usual, stopped, call("--status").returncode), (0, 1, 0, 1), "試しの方が使える・ふだんの方は動いていない・止まる・止まったあと")

    def real_pc(self) -> Path:
        """設定と共有フォルダのある PC。"""
        real = self.base / "real"
        shutil.rmtree(real, True)
        share, local = real / "share", real / "local"
        for name, files in (("台帳", ("SIKALOT.sqlite3", "SIKAHIKI.sqlite3", "SIKAODR.sqlite3", "関係ない.xlsx")),
                            ("梱包課", ("LS4LOT.sqlite3",)), ("マスタ", ("梱包資材マスタ.sqlite3", "梱包明細履歴.sqlite3"))):
            (share / name).mkdir(parents=True)
            for f in files:
                (share / name / f).write_bytes(b"real " + f.encode())
        conf = {"lot_db_dir": str(share / "台帳"), "konpo_db_dir": str(share / "梱包課"), "konpo_db_file": "LS4LOT",
                "shared_dir": str(share / "マスタ"), "record_dir": r"\\server\share\記録", "line_name": "LS4"}
        (local / "PackingDetails" / "data").mkdir(parents=True)
        (local / "PackingDetails" / "data" / "user_config.json").write_text(json.dumps(conf), encoding="utf-8")
        (local / "CoilPackingTools" / "logs").mkdir(parents=True)
        (local / "CoilPackingTools" / "logs" / "前の記録.log").write_text("x")
        (local / "CoilPackingTools" / "settings.json").write_text(json.dumps({"log_dir": r"\\server\logs", "theme": "dark"}), encoding="utf-8")
        return real

    def test_写しだけを作り_元は変えない(self):
        real = self.real_pc()
        before = _digest(real)
        said = self.run_trial(real / "local")
        self.assertEqual(said[-1], "起動しました。この窓は閉じます。")
        self.assertEqual(_digest(real), before)
        share = self.trial / "共有の写し"
        self.assertEqual((share / "台帳" / "SIKALOT.sqlite3").read_bytes(), b"real SIKALOT.sqlite3")
        self.assertTrue((share / "梱包課共有" / "LS4LOT.sqlite3").is_file())
        self.assertTrue((share / "梱包資材マスタ" / "梱包明細履歴.sqlite3").is_file())
        self.assertFalse((share / "台帳" / "関係ない.xlsx").exists())
        copied = self.trial / "手元の写し"
        self.assertFalse((copied / "CoilPackingTools" / "logs" / "前の記録.log").exists())
        # 写しの設定に、共有や元の場所への道が残らない(残ると、試しの操作が共有へ書かれる)
        text = "".join(p.read_text(encoding="utf-8", errors="replace") for p in copied.rglob("*.json"))
        for word in ("server", str(real)):
            self.assertNotIn(word, text)
        conf = json.loads((copied / "PackingDetails" / "data" / "user_config.json").read_text(encoding="utf-8"))
        self.assertEqual(conf, {"konpo_db_file": "LS4LOT", "line_name": "LS4"})

    def test_何も無いPCでは見本データ_2回目は写し直さない(self):
        empty = self.base / "empty"
        self.run_trial(empty)
        for folder in ("台帳", "梱包課共有", "梱包資材マスタ"):
            self.assertTrue(any((self.trial / "共有の写し" / folder).iterdir()), folder)
        mark = self.trial / "手元の写し" / "使った跡"
        mark.write_text("x")
        self.assertTrue(self.run_trial(empty)[0].startswith("前に写したものを使います: "))
        self.assertTrue(mark.exists())

    def test_batはCP932とCRLF(self):
        data = (ROOT / "tools" / "trial" / "試しに起動.bat").read_bytes()
        text = data.decode("cp932")
        self.assertEqual(data.count(b"\n"), data.count(b"\r\n"))
        self.assertLess(data.find(b"chcp 932"), next(i for i, b in enumerate(data) if b > 0x7F))
        self.assertIn("--trial", text)
        self.assertNotIn("python", text.lower())

    def test_欠けや違いがあれば見つける(self):
        base = self.base / "写し"
        shutil.copytree(self.made, base)
        exe_only = [x for x in check_trial.problems(base) if "実行ファイルではありません" not in x]
        self.assertEqual(exe_only, [])
        self.assertNotIn("{版}", (base / "手順.md").read_text(encoding="utf-8-sig"))
        gone = base / "機側ツール" / "config" / "places.json"
        kept = gone.read_bytes()
        gone.unlink()
        more = lambda: [x for x in check_trial.problems(base) if "実行ファイルではありません" not in x]  # noqa: E731
        self.assertEqual(len(more()), 2, "一覧との突き合わせと、配るものとの突き合わせの両方で分かる")
        gone.write_bytes(kept + b" ")
        self.assertEqual(more(), ["中身が違います: 機側ツール/config/places.json"])
        gone.write_bytes(kept)
        (base / "機側ツール" / "bridge.py").write_text("x")
        self.assertEqual(len(more()), 2, "一覧に無い物・Python の部品")


if __name__ == "__main__":
    unittest.main()
