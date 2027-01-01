"""「試しに起動.bat」(tools/trial)── 写しだけを使い、元の設定・共有のファイルに触らない"""
from __future__ import annotations

import hashlib
import importlib.util
import json
import os
import shutil
import sys
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parent.parent
SRC = ROOT / "tools" / "trial"


def _digest(root: Path) -> dict:
    return {str(p.relative_to(root)): (hashlib.sha256(p.read_bytes()).hexdigest(), p.stat().st_mtime_ns)
            for p in root.rglob("*") if p.is_file()}


class TrialTest(unittest.TestCase):
    def setUp(self):
        self.base = Path(tempfile.mkdtemp(prefix="trial_"))
        self.addCleanup(shutil.rmtree, self.base, True)
        spec = importlib.util.spec_from_file_location("cpt_trial", SRC / "trial.py")
        self.t = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(self.t)
        self.t.TOP = self.base / "展開 先(1)"
        self.t.TOOL = ROOT
        self.t.TRIAL = self.t.TOP / "試し用データ"
        self.t.DONE = self.t.TRIAL / "写しました.txt"
        self.t.SAMPLE = self.base / "見本データ"
        for name in ("lot", "konpo", "master"):
            (self.t.SAMPLE / name).mkdir(parents=True)
            (self.t.SAMPLE / name / "見本.sqlite3").write_bytes(b"sample")

    def real_pc(self) -> Path:
        """設定と共有フォルダのある PC。"""
        real = self.base / "real"
        share = real / "share"
        for name, files in (("台帳", ("SIKALOT.sqlite3", "SIKAHIKI.sqlite3", "SIKAODR.sqlite3", "関係ない.xlsx")),
                            ("梱包課", ("LS4LOT.sqlite3",)),
                            ("マスタ", ("梱包資材マスタ.sqlite3", "梱包明細履歴.sqlite3"))):
            (share / name).mkdir(parents=True)
            for f in files:
                (share / name / f).write_bytes(b"real " + f.encode())
        conf = {"lot_db_dir": str(share / "台帳"), "konpo_db_dir": str(share / "梱包課"),
                "konpo_db_file": "LS4LOT", "shared_dir": str(share / "マスタ"),
                "record_dir": r"\\server\share\記録", "line_name": "LS4"}
        local = real / "local"
        (local / "PackingDetails" / "data").mkdir(parents=True)
        (local / "PackingDetails" / "data" / "user_config.json").write_text(json.dumps(conf), encoding="utf-8")
        (local / "CoilPackingTools" / "logs").mkdir(parents=True)
        (local / "CoilPackingTools" / "logs" / "a.log").write_text("x")
        (local / "CoilPackingTools" / "settings.json").write_text(
            json.dumps({"log_dir": r"\\server\logs", "theme": "dark"}), encoding="utf-8")
        return real

    def prepare(self, local: Path):
        # 試験の入れ物(tests/_env)が置く環境変数は、ふつうの PC には無い
        plain = {k: v for k, v in os.environ.items()
                 if not k.startswith(("COIL_", "PACKING_", "PPL_", "PACKAGING_"))}
        plain.update(LOCALAPPDATA=str(local), XDG_DATA_HOME=str(local))
        with mock.patch.dict(os.environ, plain, clear=True):
            self.t.prepare()

    def test_日本語を表示できないPCでも止まらない(self):
        """英語版の Windows(cp1252)では、知らせを書くところで止まっていた。"""
        tool = self.base / "x" / "中身"
        tool.mkdir(parents=True)
        shutil.copy2(SRC / "trial.py", tool)
        done = subprocess.run([sys.executable, str(tool / "trial.py")], capture_output=True,
                              env=dict({k: v for k, v in os.environ.items() if k != "COIL_PACKING_TOOLS_TEST_EXE"},
                                       PYTHONIOENCODING="cp1252"))
        self.assertEqual(done.returncode, 1)                  # exe が無い、と答えて終わる
        self.assertNotIn(b"Traceback", done.stderr)

    def test_日本語版のWindowsの文字コードで_知らせがそのまま出る(self):
        """日本語版(CP932)では、ファイルで受けた知らせも化けない(`?` に置き換わる字を使わない)。"""
        for name in ("trial.py", "試しに起動.bat"):
            raw = (SRC / name).read_bytes()
            text = raw.decode("cp932" if name.endswith(".bat") else "utf-8")
            said = "".join(line for line in text.splitlines(True) if "say(" in line or "echo" in line or name.endswith(".bat"))
            self.assertEqual(said, said.encode("cp932").decode("cp932"), name)
        tool = self.base / "y" / "中身"
        tool.mkdir(parents=True)
        shutil.copy2(SRC / "trial.py", tool)
        done = subprocess.run([sys.executable, str(tool / "trial.py")], capture_output=True,
                              env=dict({k: v for k, v in os.environ.items() if k != "COIL_PACKING_TOOLS_TEST_EXE"},
                                       PYTHONIOENCODING="cp932"))
        self.assertIn("が見つかりません。zip を全部展開してから起動してください。", done.stdout.decode("cp932"))

    def test_写しだけを作り_元は変えない(self):
        real = self.real_pc()
        before = _digest(real)
        self.prepare(real / "local")
        self.assertEqual(_digest(real), before)
        at = self.t.places()
        self.assertEqual((at["lot"] / "SIKALOT.sqlite3").read_bytes(), b"real SIKALOT.sqlite3")
        self.assertTrue((at["konpo"] / "LS4LOT.sqlite3").is_file())
        self.assertTrue((at["master"] / "梱包明細履歴.sqlite3").is_file())
        self.assertFalse((at["lot"] / "関係ない.xlsx").exists())
        copied = self.t.TRIAL / "手元の写し"
        self.assertFalse((copied / "CoilPackingTools" / "logs" / "a.log").exists())
        # 写しの設定に、共有や元の場所への道が残らない(残ると、試しの操作が共有へ書かれる)
        text = "".join(p.read_text(encoding="utf-8") for p in copied.rglob("*.json"))
        for word in ("server", str(real)):
            self.assertNotIn(word, text)
        conf = json.loads((copied / "PackingDetails" / "data" / "user_config.json").read_text(encoding="utf-8"))
        self.assertEqual(conf, {"konpo_db_file": "LS4LOT", "line_name": "LS4"})

    def test_何も無いPCでは見本データ(self):
        self.prepare(self.base / "empty")
        for folder in ("lot", "konpo", "master"):
            self.assertTrue((self.t.places()[folder] / "見本.sqlite3").is_file(), folder)

    def test_2回目は写し直さない(self):
        self.prepare(self.base / "empty")
        mark = self.t.TRIAL / "手元の写し" / "使った跡"
        mark.write_text("x")
        self.prepare(self.base / "empty")
        self.assertTrue(mark.exists())

    def test_渡す置き場所は全部_試し用データの中(self):
        env = self.t.trial_env()
        for name, value in env.items():
            if name.startswith(("COIL_", "PACKING_", "PPL_", "LOCALAPPDATA", "WEBVIEW2_USER")) \
                    and name not in ("COIL_PACKING_TOOLS_ROOT", "COIL_PACKING_TOOLS_PYTHON"):
                self.assertTrue(value.startswith(str(self.t.TRIAL)), f"{name}={value}")

    def test_batはCP932とCRLF(self):
        data = (SRC / "試しに起動.bat").read_bytes()
        text = data.decode("cp932")
        self.assertEqual(data.count(b"\n"), data.count(b"\r\n"))
        self.assertLess(data.find(b"chcp 932"), next(i for i, b in enumerate(data) if b > 0x7F))
        self.assertIn("trial.py", text)


class PackageTest(unittest.TestCase):
    """現場へ渡す一式(tools/make_trial.py)と、その確かめ(tools/check_trial.py)"""

    def test_欠けや違いがあれば見つける(self):
        base = Path(tempfile.mkdtemp(prefix="trial_pack_"))
        self.addCleanup(shutil.rmtree, base, True)
        (base / "x.exe").write_bytes(b"MZ" + b"x" * 1_000_000)
        made = subprocess.run([sys.executable, str(ROOT / "tools" / "make_trial.py"), "--exe", str(base / "x.exe"), "--out", str(base / "一式")],
                              capture_output=True, env={**os.environ, "PYTHONIOENCODING": "utf-8"})
        self.assertEqual(made.returncode, 0, made.stderr.decode("utf-8", "replace"))
        spec = importlib.util.spec_from_file_location("cpt_check_trial", ROOT / "tools" / "check_trial.py")
        check = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(check)
        top = base / "一式"
        self.assertEqual(check.problems(top), [])
        guide = (top / "手順.md").read_text(encoding="utf-8-sig")
        self.assertNotIn("{版}", guide)
        gone = top / "機側ツール" / "bridge.py"
        kept = gone.read_bytes()
        gone.unlink()
        self.assertEqual(len(check.problems(top)), 2, "一覧との突き合わせと、配るものとの突き合わせの両方で分かる")
        gone.write_bytes(kept + b"#")
        self.assertEqual(check.problems(top), ["中身が違います: 機側ツール/bridge.py"])
        gone.write_bytes(kept)
        (top / "余計.txt").write_text("x")
        self.assertEqual(len(check.problems(top)), 1)

    def test_手順の戻し方は_全部の区切りを_そのまま貼れる形で書く(self):
        import re
        from common import rust_link
        text = (SRC / "手順.md").read_text(encoding="utf-8")
        rows = re.findall(r"^\| [^|]+ \| `(\"python_features\": \[[^`]*\],)` \|$", text, re.M)
        parts = re.search(r"pub const PARTS: &\[&str\] = &\[([^\]]*)\]", (ROOT / "src-tauri/core/src/features/mod.rs").read_text(encoding="utf-8"))[1]
        parts = set(re.findall(r'"([^"]+)"', parts))
        back = set()
        for row in rows:
            names = json.loads("{" + row + ' "theme": "auto"}')["python_features"]
            self.assertTrue(set(names) <= parts | {"all"}, row)
            with mock.patch("common.local_settings.get", return_value=names):
                back |= set(rust_link.kept())
        self.assertEqual(back - {"all"}, parts)


if __name__ == "__main__":
    unittest.main()
