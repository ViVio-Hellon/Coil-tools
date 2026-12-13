"""統合アプリの試験

まず `_env` を読んで、3機能の手元DB・設定・ログを使い捨ての場所へ向ける。
"""
from . import _env  # noqa: F401

# 第1パスを3回見る間の待ち・「無い」を覚える時間は、試験では0(統合 1.2.83。待ちの試験は自分で戻す)
from common import source_db as _source_db  # noqa: E402
_source_db.LOCATE_WAIT_SEC = 0
_source_db.LOCATE_REMEMBER_SEC = 0
