"""操作説明書(統合 1.2.0。現場の依頼: 各ツールの操作説明書を GUI の写真入りの HTML で作り、
ツール上で開けるように。各ツールの版を表示する)

- 目次と4冊(はじめに・統合画面 / 梱包明細 / ペナラベル / 資材計算)が HTML のまま開く(ダウンロードにしない)
- どの冊にも、いま動いている版が出る(統合ツールと、そのツール)
画面に出る中身(目次と4冊・版・古い写真の断り)は tools/rust_routes.py が前の版と並べて比べる。
パスワードの値はこの版のどこにも無いので、字面の確かめも要らない。

- 説明書が使う写真はすべて `static/manual/img` にあり、控え(`shots.json`)の大きさと合う。
  使っていない写真は置かない
- 写真を撮った版と、いま動いているそのツールの版が違えば「写真は○○の画面」と断る
- 統合画面の上の帯に「説明書」(いま見ているタブの説明書をダイアログで開く・別の窓で開く)
- 梱包明細の見出しの「説明書」(移植元の文字だけの詳しい説明書)はそのまま。写真入りの説明書から案内する
"""
from __future__ import annotations

import json
import re
import struct
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TEMPLATES = ROOT / "templates" / "manual"
IMG = ROOT / "static" / "manual" / "img"
META = json.loads((IMG.parent / "shots.json").read_text(encoding="utf-8"))


def png_size(path: Path) -> tuple:
    """PNG の幅と高さ(IHDR)。Pillow を使わない(現場の PC には無い)。"""
    head = path.read_bytes()[:24]
    assert head[:8] == b"\x89PNG\r\n\x1a\n", path
    return struct.unpack(">II", head[16:24])


def referenced_images() -> dict:
    """説明書のテンプレートが `m.fig("名前", …)` で使う写真 → 使っている冊。"""
    found: dict = {}
    for path in TEMPLATES.glob("*.html"):
        for name in re.findall(r'm\.fig\("([^"]+)"', path.read_text(encoding="utf-8")):
            found.setdefault(name, []).append(path.name)
    return found


class ManualPhotosTest(unittest.TestCase):
    def test_used_photos_exist_and_match_the_record(self):
        meta = META
        images = meta.get("images") or {}
        for name, books in referenced_images().items():
            with self.subTest(name=name, books=books):
                path = IMG / f"{name}.png"
                self.assertTrue(path.is_file(), f"{name}.png が無い")
                self.assertIn(name, images, "shots.json に控えが無い")
                self.assertEqual(png_size(path), (images[name]["w"], images[name]["h"]),
                                 "控えの大きさと違う(撮り直したら shots.json も書き直す)")

    def test_no_unused_photos(self):
        used = set(referenced_images())
        on_disk = {p.stem for p in IMG.glob("*.png")}
        self.assertEqual(on_disk - used, set(), "説明書で使っていない写真がある")
        self.assertEqual(set((META.get("images") or {})) - used, set())

    def test_record_says_when_and_which_versions(self):
        meta = META
        self.assertRegex(meta.get("taken", ""), r"^\d{4}-\d{2}-\d{2}$")
        self.assertEqual(set(meta.get("versions") or {}), {"app", "details", "pena", "material"})


if __name__ == "__main__":
    unittest.main()
