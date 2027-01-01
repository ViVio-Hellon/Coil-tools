"""Rust に切り替えた区切りの、持ち主の決め方(common/rust_link.py)。送り手が2つ・0 にならないこと。"""
from __future__ import annotations

import os
import unittest
from unittest import mock

from common import app_config, local_settings, rust_link


class Owner(unittest.TestCase):
    def setUp(self):
        self.told = []
        for p in (mock.patch.object(rust_link, "_tell", lambda ev, **kw: self.told.append((ev, kw))),
                  mock.patch.object(rust_link, "_facts_kept", None),
                  mock.patch.dict(os.environ, {"COIL_PACKING_TOOLS_RUST_PARTS": "統1,明1,明2,明3,明4,明5,ペ1,ペ3,ペ4,資2,資3,資4,統2,統3"}),
                  mock.patch.object(local_settings, "get", return_value=None),
                  mock.patch.object(app_config, "load", return_value={})):
            p.start()
            self.addCleanup(p.stop)

    def test_exeが答えられて_戻していないときだけRust(self):
        self.assertTrue(rust_link.owns("明2"))
        self.assertFalse(rust_link.owns("明9"))
        for back in (["明2"], ["all"], [" 明2 "]):
            with self.subTest(back), mock.patch.object(local_settings, "get", return_value=back):
                self.assertFalse(rust_link.owns("明2"))
            with self.subTest(back), mock.patch.object(app_config, "load", return_value={"python_features": back}):
                self.assertFalse(rust_link.owns("明2"))

    def test_古いexeや_Pythonだけで動くときはPython(self):
        with mock.patch.dict(os.environ):
            del os.environ["COIL_PACKING_TOOLS_RUST_PARTS"]
            self.assertFalse(rust_link.owns("明2"))
        with mock.patch.object(rust_link, "_tell", None):
            self.assertFalse(rust_link.owns("明2"))

    def test_起動のあとに設定が変わっても_持ち主は入れ替わらない(self):
        with mock.patch.object(rust_link, "_facts_kept", []), mock.patch.object(local_settings, "get", return_value=["明2"]):
            self.assertTrue(rust_link.owns("明2"))

    def test_履歴か取り込みを戻すと_作業も一緒に戻る(self):
        for back, mine in ((["明2"], False), (["明3"], False), (["明1"], True), (["明4"], False)):
            with self.subTest(back), mock.patch.object(local_settings, "get", return_value=back):
                self.assertEqual(rust_link.owns("明4"), mine)
        with mock.patch.object(local_settings, "get", return_value=["明4"]):
            self.assertTrue(rust_link.owns("明2") and rust_link.owns("明3"))

    def test_画面の持ち主は1つだけ(self):
        from modules import packing_details
        from modules.packing_details.meisai import screen
        with mock.patch.object(screen, "note_wake") as python:
            packing_details.on_wake(61.4)
            python.assert_not_called()
            self.assertEqual(self.told, [("kick", {"what": "details.wake:61"})])
            with mock.patch.object(local_settings, "get", return_value=["明4"]):
                packing_details.on_wake(5)
            python.assert_called_once_with(5)

    def test_履歴の送り手は1つだけ(self):
        from modules.packing_details.meisai import slip_history
        with mock.patch.object(slip_history, "_worker", None), mock.patch.object(slip_history.threading, "Thread") as thread:
            slip_history.start_background()
            slip_history.kick()
            thread.assert_not_called()
        self.assertEqual(self.told, [("kick", {"what": "details.history"})] * 2)

    def test_台帳を取り込むのはRustだけ(self):
        import threading

        from common import auto_refresh
        from modules import packing_details
        from modules.packing_details.meisai import data_sync, user_settings
        self.addCleanup(data_sync._boot_import.clear)
        with mock.patch.object(data_sync, "import_all") as python, mock.patch.object(user_settings, "auto_import_enabled", return_value=True):
            self.assertEqual(auto_refresh.refresh_details(), [])
            done = packing_details._start_auto_import(mock.Mock(), mock.Mock())
            python.assert_not_called()
        self.assertEqual([kw["what"] for _ev, kw in self.told], ["details.refresh", "details.boot_import"])
        # 終わりの知らせが来るまで、起動の画面は待つ
        self.assertIsInstance(done, threading.Event)
        self.assertTrue(data_sync.boot_importing() and not done.is_set())
        rust_link.ASKS["details.boot_import_done"]({})
        self.assertTrue(done.is_set() and not data_sync.boot_importing())


    def test_資材マスタの編集履歴の仕掛けを入れるのは1つだけ(self):
        from modules import packing_pena_label
        from modules.packing_pena_label import server
        from modules.packing_pena_label.app.config import load_config
        from modules.packing_pena_label.app.services import master_admin
        with mock.patch.object(master_admin, "can_edit", return_value=True), \
                mock.patch.object(master_admin, "install_triggers") as python:
            ctx = server.AppContext(load_config(), load_materials=False)
            self.addCleanup(ctx.close)
            python.assert_not_called()
            with mock.patch.object(server, "context", return_value=ctx), mock.patch.object(ctx, "load_materials"), \
                    mock.patch.object(local_settings, "get", return_value=["ペ3"]):         # 画面は Python・マスタ管理は Rust
                packing_pena_label.initialize(mock.Mock())
                self.assertEqual(self.told, [("kick", {"what": "pena.start"})])
                with mock.patch.object(local_settings, "get", return_value=["ペ1"]):
                    packing_pena_label.initialize(mock.Mock())
                    server.AppContext(load_config(), load_materials=False).close()
            self.assertEqual(len(self.told), 1)
            python.assert_called_once()

    def test_ペナラベルの画面が_Rust_なら_Python_は状態DBを開かない(self):
        from flask import Flask

        from modules import packing_pena_label
        from modules.packing_pena_label import server
        from modules.packing_pena_label.app.services import distribution
        with mock.patch.object(server, "Store") as store, mock.patch.object(distribution, "apply_on_start") as dist, \
                mock.patch.object(server, "_context", None), mock.patch.object(rust_link, "kick_and_wait", return_value=True) as boot:
            packing_pena_label.register(Flask("t"))
            packing_pena_label.initialize(mock.Mock())
            store.assert_not_called()
            dist.assert_not_called()
            boot.assert_called_once_with("pena.boot", packing_pena_label.BOOT_WAIT_SEC)
            self.assertIsNone(server.context())

    def test_ペナラベルは_書く人を2人にしないよう一緒に戻す(self):
        for back, together in ((["ペ1"], {"ペ1", "ペ3", "ペ4"}), (["ペ3"], {"ペ3", "ペ4"}), (["ペ4"], {"ペ3", "ペ4"})):
            with mock.patch.object(local_settings, "get", return_value=back):
                self.assertEqual(set(rust_link.kept()), together)

    def test_資材計算は_3つとも一緒に戻す(self):
        for back in ("資2", "資3", "資4"):
            with mock.patch.object(local_settings, "get", return_value=[back]):
                self.assertEqual(sorted(rust_link.kept()), sorted(["資2", "資3", "資4"]))
                self.assertFalse(rust_link.owns("資2") or rust_link.owns("資3") or rust_link.owns("資4"))

    def test_梱包資材マスタの見比べは1つだけ(self):
        from common import auto_refresh
        from modules.packing_material_calculation.coil_tool import data_sync
        with mock.patch.object(data_sync, "is_importing") as python:
            auto_refresh.refresh_material()
            python.assert_not_called()
        self.assertEqual([kw["what"] for _ev, kw in self.told], ["material.refresh"])

    def test_終わり方と管理者以外停止は_一緒に戻す(self):
        for back in ("統2", "統3"):
            with mock.patch.object(local_settings, "get", return_value=[back]):
                self.assertEqual(sorted(rust_link.kept()), ["統2", "統3"])

    def test_画面の生き死にとお願いを見張るのは1つだけ(self):
        import start_app
        from common import control_state, idle_exit
        srv = mock.Mock()
        with mock.patch.object(start_app, "run_initializers"), mock.patch.object(start_app, "_watch_remote_stop") as stop, \
                mock.patch.object(idle_exit, "install") as idle, mock.patch.object(control_state, "hand_over") as over:
            start_app._initialize(srv)
            idle.assert_not_called()
            stop.assert_not_called()
            over.assert_called_once()
            self.assertEqual([kw["what"] for ev, kw in self.told if ev == "kick"][:2], ["shell.watch", "shell.start"])
            self.told.clear()
            with mock.patch.object(local_settings, "get", return_value=["統2"]):
                start_app._initialize(srv)
            idle.assert_called_once()
            stop.assert_called_once()
            over.assert_called_once()
            self.assertFalse([kw for ev, kw in self.told if kw.get("what", "").startswith("shell.")])

    def test_様子を知らせるのは_渡したあとはPythonではない(self):
        from common import control_state
        said = []
        halt = control_state.start(lambda *a: said.append(a))
        control_state.hand_over()
        self.assertTrue(halt.is_set())

    def test_停止の控えから戻すのは_いま作業が無いときだけ(self):
        from modules.packing_material_calculation.app import session
        from modules.packing_material_calculation.coil_tool.models import CalcState
        empty, busy = CalcState(), CalcState()
        busy.LOT = "NAB123"
        for now, state, want in ((busy, {"LOT": "L2"}, "busy"), (empty, {"LOT": "L2", "知らない欄": 1}, "done"), (empty, {"LOT": "L2", "flags": 5}, "broken")):
            with self.subTest(want), mock.patch.object(session, "get", return_value=now), mock.patch.object(session, "keep") as keep:
                got = rust_link.ASKS["shell.put_material"]({"state": state})["done"]
                self.assertEqual((got, keep.called), (want, want == "done"))

    def test_Rustの処理が止まった記録に_何を送ったかが残る(self):
        from common import incidents
        with mock.patch.object(incidents, "record") as record:
            rust_link.ASKS["incident"]({"title": "統合画面 POST /x: だめ", "facts": {"要求": "POST /x", "送られた値": {"a": 1}}})
        self.assertEqual(record.call_args.kwargs["facts"]["送られた値"], {"a": 1})


if __name__ == "__main__":
    unittest.main()
