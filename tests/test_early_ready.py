"""前に取り込んだ写しがあれば、取り込みを待たずに画面を開く(統合 1.3.0)"""
from __future__ import annotations

import threading
import time
import types
import unittest
from unittest import mock

import start_app


def _module(event, copy):
    out = types.SimpleNamespace(LABEL="梱包明細", KEY="details", initialize=lambda report: event)
    if copy is not None:
        out.has_copy = copy
    return out


class EarlyReadyTest(unittest.TestCase):
    def run_with(self, *modules, limit=5):
        srv = mock.Mock()
        thread = start_app.run_initializers(srv, modules, limit_sec=limit)
        return srv, thread

    def test_写しがあれば待たない(self):
        done = threading.Event()
        srv, thread = self.run_with(_module(done, lambda: True))
        srv.mark_ready.assert_called_once_with(True)
        done.set()
        thread.join(3)
        srv.mark_ready.assert_called_once_with(True)

    def test_写しが無い機能が1つでもあれば待つ(self):
        first, second = threading.Event(), threading.Event()
        srv, thread = self.run_with(_module(first, lambda: True), _module(second, lambda: False))
        time.sleep(0.3)
        srv.mark_ready.assert_not_called()
        first.set(); second.set()
        thread.join(3)
        srv.mark_ready.assert_called_once_with(True)

    def test_写しを確かめられなければ待つ(self):
        def broken():
            raise OSError("読めない")
        done = threading.Event()
        srv, thread = self.run_with(_module(done, broken))
        srv.mark_ready.assert_not_called()
        done.set()
        thread.join(3)
        srv.mark_ready.assert_called_once_with(True)


if __name__ == "__main__":
    unittest.main()
