"""第1パスが読めないとき、すぐ第2パスへ移らない(統合 1.2.83・現場の指示)

現場の指摘: 「第1パスが読めない時、すぐ第2パスに行くことは問題」。
以前は第1パスを1回だけ見て、見つからなければ ── 届かない(ネットワークの一時的な切れ)も、上流が書き直して
いる一瞬も ── 「無い」とみなし、すぐ第2パスで取り込み・ロット引きをしていた。

いまの決まり:
- 第1パスは**3回見て**(間に待ちをはさむ)、フォルダに届いてファイルが無いときだけ「無い」とし、第2パスへ移る
- 3回ともフォルダに届かない … 取り込みは、前に第1パスから取り込んでいれば手元を前の中身のまま保つ。
  ロット引きは、前に写した第1パスの中身で引く(写しが無ければ第2パスで引き、そう知らせる)
- ファイルはあるが読めない … 3回読み直す。それでも読めなければ前に写した中身で引く
"""
from __future__ import annotations

import shutil
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from common import source_copy
from modules.packing_details.meisai import config, data_sync, lot_lookup, source_db, user_settings

from . import _db

COLS = _db.LOT_COLUMNS + ("検査番号",)


def _lot(path: Path, lot: str, kensa: str) -> None:
    _db.make_source(path, COLS, [_db.lot_row(lot, 検査番号=kensa)])


def _lots(conn) -> list[str]:
    return sorted(r[0] for r in conn.execute('SELECT "ロット番号" FROM "仕掛ロット"'))


class LocateTest(unittest.TestCase):
    """`source_db.locate`: 3回見てから決める。"""

    def setUp(self):
        self.dir = Path(tempfile.mkdtemp(prefix="locate_"))
        self.addCleanup(shutil.rmtree, self.dir, True)
        source_db.forget_located()
        self.addCleanup(source_db.forget_located)
        self.sleeps: list[float] = []
        for name, value in (("LOCATE_WAIT_SEC", 1.0), ("LOCATE_REMEMBER_SEC", 0)):
            p = mock.patch.object(source_db, name, value)
            p.start()
            self.addCleanup(p.stop)
        p = mock.patch.object(source_db.time, "sleep", self.sleeps.append)
        p.start()
        self.addCleanup(p.stop)

    def test_1回目に見えなくても2回目に見えれば第1パス(self):
        target = self.dir / "SIKALOT.sqlite3"
        target.write_bytes(b"")
        real = source_db.find
        calls = []

        def flaky(directory, *names):
            calls.append(names)
            return None if len(calls) == 1 else real(directory, *names)

        with mock.patch.object(source_db, "find", flaky):
            got = source_db.locate(self.dir, "SIKALOT.sqlite3")
        self.assertEqual(got.path, target)
        self.assertEqual(got.tries, 2)
        self.assertEqual(self.sleeps, [1.0])

    def test_届くが3回とも無ければ無い(self):
        with mock.patch.object(source_db, "find", wraps=source_db.find) as spy:
            got = source_db.locate(self.dir, "SIKALOT.sqlite3")
        self.assertTrue(got.absent)
        self.assertFalse(got.unreachable)
        self.assertEqual(spy.call_count, 3, "3回見る")
        self.assertEqual(self.sleeps, [1.0, 1.0], "間に待ちをはさむ")

    def test_3回とも届かなければ無いとは言わない(self):
        got = source_db.locate(self.dir / "届かない", "SIKALOT.sqlite3")
        self.assertTrue(got.unreachable)
        self.assertFalse(got.absent)
        self.assertEqual(got.tries, 3)

    def test_無いと決めた結果はしばらく覚え_捨てれば見直す(self):
        with mock.patch.object(source_db, "LOCATE_REMEMBER_SEC", 60):
            source_db.locate(self.dir, "SIKALOT.sqlite3")
            (self.dir / "SIKALOT.sqlite3").write_bytes(b"")
            self.assertIsNone(source_db.locate(self.dir, "SIKALOT.sqlite3").path, "覚えている間は待たない")
            source_db.forget_located()
            self.assertIsNotNone(source_db.locate(self.dir, "SIKALOT.sqlite3").path)


class _Dirs(unittest.TestCase):
    def setUp(self):
        _db.settings_file(self)
        source_db.forget_located()
        self.addCleanup(source_db.forget_located)
        root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, root, True)
        self.first, self.second = root / "first", root / "second"
        self.first.mkdir()
        self.second.mkdir()
        user_settings.save(config.KEY_LOT_DB_DIR, str(self.first))
        user_settings.save(config.KEY_LOT_DB_DIR2, str(self.second))
        user_settings.save(config.KEY_LOT_DB2_FILES["仕掛ロット"], "LOT2")
        _lot(self.first / "SIKALOT.sqlite3", "A000001", "FIRST01")
        _lot(self.second / "LOT2.sqlite3", "A000001", "SECOND1")

    def unreachable(self):
        self.first.rename(self.first.with_name("first_unreachable"))


class ImportTest(_Dirs):
    def setUp(self):
        super().setUp()
        self.conn = _db.case_db(self)

    def import_lot(self):
        return data_sync.import_all(self.conn, force=True, only=["仕掛ロット"])

    def test_一瞬見えなくても第2パスで取り込まない(self):
        real = source_db.find
        misses = {"SIKALOT.sqlite3": 1}

        def flaky(directory, *names):
            if misses.get(names[0], 0) > 0:
                misses[names[0]] -= 1
                return None
            return real(directory, *names)

        (self.second / "LOT2.sqlite3").unlink()
        _lot(self.second / "LOT2.sqlite3", "B000001", "SECOND2")
        with mock.patch.object(source_db, "find", flaky):
            self.import_lot()
        self.assertEqual(data_sync.find_sources()["仕掛ロット"], self.first / "SIKALOT.sqlite3")
        self.assertIn("A000001", _lots(self.conn), "第1パスから取り込む")

    def test_3回とも届かなければ前の中身のまま(self):
        self.import_lot()
        self.unreachable()
        result = self.import_lot()
        self.assertTrue(any("届かないので" in e for e in result.errors), result.errors)
        found, unreachable = data_sync.locate_sources()
        self.assertIn("仕掛ロット", unreachable)

    def test_届いて3回とも無ければ第2パスへ移る(self):
        self.import_lot()
        (self.first / "SIKALOT.sqlite3").unlink()
        with mock.patch.object(source_db, "find", wraps=source_db.find) as spy:
            result = self.import_lot()
        self.assertFalse(result.errors, result.errors)
        sikalot = [c for c in spy.call_args_list
                   if c.args[0] == self.first and c.args[1] == "SIKALOT.sqlite3"]
        self.assertGreaterEqual(len(sikalot), 3, "3回見てから移る")


class LotLookupTest(_Dirs):
    def setUp(self):
        super().setUp()
        lot_lookup.forget()
        self.addCleanup(lot_lookup.forget)
        source_copy.forget()
        self.addCleanup(source_copy.forget)

    def test_ふだんは第1パスで引く(self):
        r = lot_lookup.lookup("A000001")
        self.assertEqual(r["kensa"], "FIRST01")
        self.assertFalse([n for n in r["notes"] if "第1パス" in n], r["notes"])

    def test_届かなければ前に写した第1パスの中身で引く(self):
        self.assertEqual(lot_lookup.lookup("A000001")["kensa"], "FIRST01")   # 写しができる
        self.unreachable()
        r = lot_lookup.lookup("A000001")
        self.assertEqual(r["kensa"], "FIRST01", "第2パスへすぐ移らない")
        self.assertTrue(any("前に写した第1パスの中身" in n for n in r["notes"]), r["notes"])

    def test_届かず写しも無ければ第2パスで引いて知らせる(self):
        self.unreachable()
        r = lot_lookup.lookup("A000001")
        self.assertEqual(r["kensa"], "SECOND1")
        self.assertTrue(any("前の写しも無いため" in n for n in r["notes"]), r["notes"])

    def test_ファイルはあるが読めなければ3回読み直し_だめなら前の写しで引く(self):
        self.assertEqual(lot_lookup.lookup("A000001")["kensa"], "FIRST01")
        lot_lookup.forget()
        first = self.first / "SIKALOT.sqlite3"
        real = lot_lookup._rows_in
        tries = []

        def broken(path, lot):
            if Path(path) == first:
                tries.append(path)
                raise source_db.SourceError("ロックされています")
            return real(path, lot)

        with mock.patch.object(lot_lookup, "_rows_in", broken):
            r = lot_lookup.lookup("A000001")
        self.assertEqual(len(tries), 3)
        self.assertEqual(r["kensa"], "FIRST01")
        self.assertTrue(any("3回読めなかったため" in n for n in r["notes"]), r["notes"])

    def test_読み直して読めれば知らせない(self):
        first = self.first / "SIKALOT.sqlite3"
        real = lot_lookup._rows_in
        tries = []

        def once(path, lot):
            if Path(path) == first and not tries:
                tries.append(path)
                raise source_db.SourceError("ロックされています")
            return real(path, lot)

        with mock.patch.object(lot_lookup, "_rows_in", once):
            r = lot_lookup.lookup("A000001")
        self.assertEqual(r["kensa"], "FIRST01")
        self.assertFalse([n for n in r["notes"] if "読めなかった" in n or "第1パス" in n], r["notes"])


if __name__ == "__main__":
    unittest.main()
