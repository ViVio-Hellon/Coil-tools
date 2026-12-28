"""起動時の取り込みが終わる前にロットを引くと、前の台帳で進むかを確かめる(統合 1.3.0)

取り込みを待たずに画面を開けるようにしたので、古い台帳のまま黙って引かせない。
"""
from __future__ import annotations

import unittest

from modules.packing_details.meisai import data_sync

from .test_web import HEADERS, _client, _post, _seed


class ImportingConfirmTest(unittest.TestCase):
    def setUp(self):
        self.client, self.conn = _client(self)
        _seed(self.conn, "L5160Z0")
        data_sync._boot_import.set()
        self.addCleanup(data_sync._boot_import.clear)

    def test_取り込み中は確かめ_はいなら引く(self):
        asked = _post(self.client, "/api/lot", {"lot_no": "L5160Z0"}).get_json()
        self.assertFalse(asked["ok"])
        self.assertEqual(asked["confirm"], "importing")
        self.assertIn("取り込んでいる途中です", asked["message"])
        went = _post(self.client, "/api/lot", {"lot_no": "L5160Z0", "importing_ok": True}).get_json()
        self.assertTrue(went["ok"], went)

    def test_尋ねただけでは_前のロットを閉じない(self):
        data_sync._boot_import.clear()
        _post(self.client, "/api/lot", {"lot_no": "L5160Z0"})
        data_sync._boot_import.set()
        asked = _post(self.client, "/api/lot", {"lot_no": "ZZZ9999", "confirm": True}).get_json()
        self.assertEqual(asked["confirm"], "importing")
        self.assertIn("L5160Z0", self.client.get("/meisai").get_data(as_text=True))

    def test_帯の日時を新しくする返事に_短い日時が入っている(self):
        """画面の `renderTopStamps` が読む形(無いと帯に undefined が出る)。"""
        for importing in (True, False):
            if not importing:
                data_sync._boot_import.clear()
            stamps = self.client.get("/api/import/check", headers=HEADERS).get_json()["stamps"]
            self.assertTrue(stamps)
            for stamp in stamps:
                self.assertTrue(stamp["as_of_short"], stamp)

    def test_終わっていれば尋ねない(self):
        data_sync._boot_import.clear()
        self.assertTrue(_post(self.client, "/api/lot", {"lot_no": "L5160Z0"}).get_json()["ok"])


if __name__ == "__main__":
    unittest.main()
