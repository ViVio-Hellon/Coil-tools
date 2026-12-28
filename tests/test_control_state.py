"""止めてよいかの判定(common/control_state.py)── 外枠の --stop / --status が使う(連携契約 v1 §6)"""
from __future__ import annotations

import unittest
from unittest import mock

from common import control_state as cs
from common import idle_exit, remote_stop, shell, stop_keep
from tests.test_app import TOKEN, _make_app


class DecideTest(unittest.TestCase):
    def setUp(self):
        cs.reset()
        self.addCleanup(cs.reset)
        for target, name, value in ((remote_stop, "stop_bat_refusal", None), (cs, "_busy", [])):
            patcher = mock.patch.object(target, name, return_value=value)
            patcher.start()
            self.addCleanup(patcher.stop)

    def test_何も無ければ止めてよい(self):
        self.assertEqual(cs.decide(False)[0], 0)

    def test_保存していない入力があれば3で名前を返す(self):
        cs.page("shell-1", hidden=False, labels=["ペナラベル: 新検番"])
        code, why = cs.decide(False)
        self.assertEqual(code, 3)
        self.assertIn("新検番", why)
        self.assertNotIn("\n", why)
        self.assertEqual(cs.decide(True)[0], 0, "強制なら止める")

    def test_処理中なら3(self):
        with mock.patch.object(cs, "_busy", return_value=["資材計算: 取り込み"]):
            self.assertEqual(cs.decide(False), (3, "処理中です: 資材計算: 取り込み"))
            self.assertEqual(cs.decide(True)[0], 0)

    def test_閉じた合図で忘れる(self):
        cs.page("shell-1", hidden=False, labels=["x"])
        cs.page("shell-1", leaving=True)
        self.assertEqual(cs.decide(False)[0], 0)
        self.assertFalse(cs.held())

    def test_閉じたあとに届いた裏の合図で生き返らない(self):
        """閉じるときは「閉じた」と「裏に回った」が両方出て、順番が入れ替わる(通し試験の 放置e で見つかった)。"""
        cs.page("shell-1", hidden=False, labels=["x"])
        cs.page("shell-1", leaving=True)
        cs.page("shell-1", hidden=True, labels=["x"])
        self.assertFalse(cs.held())
        cs.page("shell-1", hidden=False, labels=["x"])
        self.assertTrue(cs.held(), "戻るボタンなどで開き直された")

    def test_読み込みかけの部品を見ても落ちない(self):
        import types
        with mock.patch.dict("sys.modules", {"common.remote_stop": types.ModuleType("common.remote_stop")}):
            self.assertFalse(cs.admin_stop())

    def test_入力を消したら止めてよい_知らせの無い心拍では消えない(self):
        cs.page("shell-1", hidden=False, labels=["x"])
        cs.page("shell-1", hidden=True)
        self.assertEqual(cs.decide(False)[0], 3)
        cs.page("shell-1", hidden=False, labels=[])
        self.assertEqual(cs.decide(False)[0], 0)

    def test_途切れたら表3分_裏12時間で閉じたとみなす(self):
        self.assertEqual((idle_exit.IDLE_SEC, idle_exit.HIDDEN_SEC), (180, 43200))
        with mock.patch.object(cs.time, "monotonic") as clock:
            clock.return_value = 0.0
            cs.page("shell-1", hidden=False, labels=["表"])
            cs.page("shell-2", hidden=True, labels=["裏"])
            clock.return_value = 179.0
            self.assertEqual(cs.unsaved(), ["表", "裏"])
            clock.return_value = 181.0
            self.assertEqual(cs.unsaved(), ["裏"])
            clock.return_value = 43201.0
            self.assertEqual(cs.unsaved(), [])
            self.assertTrue(cs.held(), "閉じた合図が無いなら、自分からは終わらない")

    def test_スリープのあいだは数えない(self):
        with mock.patch.object(cs.time, "monotonic") as clock:
            clock.return_value = 0.0
            cs.page("shell-1", hidden=False, labels=["表"])
            self.assertFalse(cs.skip_sleep(1000.0, 0.0))
            self.assertTrue(cs.skip_sleep(9000.0, 170.0))
            clock.return_value = 300.0
            self.assertEqual(cs.unsaved(), ["表"])

    def test_窓の画面が黙ったら分からないので止めない(self):
        with mock.patch.object(shell, "kind", return_value="desktop"), \
                mock.patch.object(cs.time, "monotonic") as clock:
            clock.return_value = 0.0
            self.assertEqual(cs.decide(False)[0], 0, "まだ画面が出ていない")
            cs.page("shell-1", hidden=False, labels=[])
            clock.return_value = 200.0
            self.assertEqual(cs.decide(False), (3, cs.UNKNOWN_MESSAGE))
            self.assertEqual(cs.decide(True)[0], 0)

    def test_管理者以外停止モード中はふつうは3_強制は控えを残してから(self):
        with mock.patch.object(remote_stop, "stop_bat_refusal", return_value="停止モード中です"):
            self.assertEqual(cs.decide(False), (3, "停止モード中です"))
            with mock.patch.object(stop_keep, "save", return_value=(True, ["ペナラベル"])) as save:
                self.assertEqual(cs.decide(True)[0], 0)
                save.assert_called_once()
            with mock.patch.object(stop_keep, "save", return_value=(False, [])):
                code, why = cs.decide(True)
                self.assertEqual(code, 1, "控えを残せなければ止めない")
                self.assertIn("控え", why)

    def test_強制でもモード中でなければ控えは書かない(self):
        with mock.patch.object(stop_keep, "save") as save:
            cs.decide(True)
        save.assert_not_called()


class KeepTest(unittest.TestCase):
    """控えに、心拍で届いていた入力が入る。書けないことと、書くものが無いことを分ける。"""

    def setUp(self):
        cs.reset()
        self.addCleanup(cs.reset)
        for target, name, value in ((remote_stop, "screen_values", ([], [])), (stop_keep, "_material", None)):
            if hasattr(target, name):
                patcher = mock.patch.object(target, name, return_value=value)
                patcher.start()
                self.addCleanup(patcher.stop)

    def test_書くものが無ければ成功で空(self):
        with mock.patch.object(stop_keep, "_write") as write:
            self.assertEqual(stop_keep.save(), (True, []))
        write.assert_not_called()

    def test_心拍で届いた入力を書く_書けなければ失敗(self):
        cs.page("shell-1", hidden=False, labels=["ペナラベル: 新検番"],
                fields=[{"screen": "ペナラベル", "label": "新検番", "value": "W12"}])
        with mock.patch.object(stop_keep, "_write", return_value=True) as write:
            ok, saved = stop_keep.save()
            self.assertTrue(ok and saved)
            self.assertIn("W12", str(write.call_args.args[1]))
        with mock.patch.object(stop_keep, "_write", return_value=False):
            self.assertEqual(stop_keep.save(), (False, []))


class RouteTest(unittest.TestCase):
    def setUp(self):
        cs.reset()
        self.addCleanup(cs.reset)
        self.client = _make_app(self).test_client()
        self.head = {"X-Tool-Token": TOKEN}

    def test_合言葉が要る_答えるだけで止めない(self):
        self.assertEqual(self.client.post("/api/control/stop", json={}).status_code, 403)
        with mock.patch.object(remote_stop, "stop_bat_refusal", return_value=None):
            body = self.client.post("/api/control/stop", json={}, headers=self.head).get_json()
        self.assertEqual(body["code"], 0)
        self.assertTrue(cs.stopping())
        asked = self.client.get("/api/close-ask?page=shell-1", headers=self.head).get_json()
        self.assertTrue(asked["stopping"], "開いている画面が「終了しました」に替わる")

    def test_心拍に添えた入力が判定に届く(self):
        self.client.post("/api/alive", json={"client": "shell-1", "page": "shell-1", "state": "visible",
                                             "unsaved": ["資材計算: 計算"], "fields": []})
        with mock.patch.object(remote_stop, "stop_bat_refusal", return_value=None):
            body = self.client.post("/api/control/stop", json={}, headers=self.head).get_json()
        self.assertEqual(body["code"], 3)
        self.assertFalse(cs.stopping())

    def test_番号は外枠のもの(self):
        with mock.patch.dict("os.environ", {"COIL_PACKING_TOOLS_KIND": "browser",
                                            "COIL_PACKING_TOOLS_SHELL_PID": "4321"}):
            self.assertEqual(self.client.get("/api/health").get_json()["pid"], 4321)
            alive = self.client.post("/api/alive", json={"client": "s", "state": "visible"}).get_json()
            self.assertEqual(alive["pid"], 4321)
            self.assertIn("serverPid: 4321", self.client.get("/").get_data(as_text=True))


if __name__ == "__main__":
    unittest.main()
