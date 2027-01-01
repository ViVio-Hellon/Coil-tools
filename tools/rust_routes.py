# -*- coding: utf-8 -*-
"""この版(Python なし)が、前の版(既定ブランチの Python の処理)と同じ答えを返すか(docs/Rust移行台帳.md)

    python tools/rust_routes.py --before <既定ブランチの木>            前の版とこの版を同時に起こし、同じ要求を順に送って全部比べる
    python tools/rust_routes.py --before <既定ブランチの木> --only 明1  その区切りだけ

前の版の木には、その版の coil-headless(または exe)を作っておく(src-tauri/target の下)。
比べるのは、番号・見出し・本文の全部の文字と、書き出したファイルの中身・共有と手元のDB の中身・ログの行。
1回ごとに変わるもの(合言葉・時刻・試験のフォルダ・ポート)だけを印に置き換える。
「2台」の試験は、前の版とこの版が混ざって動く現場(1台ずつ入れ替える)の形になる。
共有フォルダ・この PC の設定には触らない(使い捨てのフォルダだけ)。
"""
from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import sqlite3
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parent.parent
sys.path[:0] = [str(ROOT / "tools"), str(ROOT / "scripts")]
import exe_shell  # noqa: E402
from desktop_smoke import isolated_env  # noqa: E402

APP_SCREEN = "b1"
GOLDEN = ROOT / "tools" / "golden_routes"
#: 前の版の木。main が決める
BEFORE = ROOT
SCREEN = "くらべる画面".encode().hex()
def TODAY() -> str:
    return time.strftime("%Y-%m-%d") + r" \d\d:\d\d(:\d\d)?"


#: 1枚ごとの番号(uuid4)
IDS = r"(?<![0-9a-f])[0-9a-f]{12}4[0-9a-f]{3}[89ab][0-9a-f]{15}(?![0-9a-f])"
#: 比べる見出し(日付やサーバの名前は比べない)
HEADERS = ("content-type", "cache-control", "pragma", "expires", "x-content-type-options", "x-frame-options",
           "referrer-policy", "location", "content-disposition")


# ------------------------------------------------------------------ 作り物
def master_db(folder: Path) -> None:
    folder.mkdir(parents=True)
    conn = sqlite3.connect(folder / "梱包資材マスタ.sqlite3")
    conn.executescript("""
        PRAGMA journal_mode=DELETE;
        CREATE TABLE "PalletMaster" ("ID" INTEGER, "名前" TEXT);
        INSERT INTO PalletMaster VALUES (1, 'P-1'), (2, 'P-2');
        CREATE TABLE "梱包明細打ち出し" ("ID" INTEGER, "設定文字列" TEXT);
        INSERT INTO "梱包明細打ち出し" VALUES (1, 'NLM.NAGOYA.QA');
        CREATE TABLE 品 (コード TEXT, 副番 TEXT, 数 INTEGER, 比 REAL, 絵 BLOB, "引用""と,点" TEXT);
        INSERT INTO 品 VALUES ('A-1', '1-10', 3, 0.1, x'000102', '改行' || char(10) || 'あり'),
            ('B_2', '012', NULL, 1e16, NULL, '"引用"'), ('C%3', '=SUM(A1)', -5, 1e999, x'', 'a,b'),
            ('😀𠮷', '１－２', 0, 2.0, NULL, '<b>&''\\'), ('', ' ', 9007199254740993, -0.0, NULL, '');
        CREATE TABLE 幅 (コード TEXT, 巾上限 TEXT);
        INSERT INTO 幅 VALUES ('A','1350'), ('B','800'), ('C',''), ('D','1000'), ('E','900'), ('F',NULL), ('G','+7'),
            ('H','1,000'), ('I','1.2.3'), ('J','-12'), ('K','1C0118'), ('L','800');
        CREATE TABLE 鍵 (k TEXT PRIMARY KEY, v TEXT, "a, b" INTEGER) WITHOUT ROWID;
        INSERT INTO 鍵 VALUES ('b','2',1), ('a','1',2);
        CREATE TABLE 多い (n INTEGER, 名前 TEXT);
        WITH RECURSIVE c(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM c WHERE i<1250)
            INSERT INTO 多い SELECT i, '名前' || i FROM c;
        CREATE TABLE "空 の/表" (a TEXT);
    """)
    conn.execute("INSERT INTO 品(コード, 副番) VALUES (CAST(? AS TEXT), CAST(? AS TEXT))",
                 ("松板".encode("cp932"), b"\xff\xfe\x81"))
    conn.commit()
    conn.close()


# ------------------------------------------------------------------ 送るもの
def patient(fn, *args, **kw):
    """Windows では、裏でまだ読んでいる(調べている)間は断られるので、少し待って繰り返す"""
    end = time.monotonic() + 15
    while True:
        try:
            return fn(*args, **kw)
        except PermissionError:
            if time.monotonic() > end:
                raise
            time.sleep(0.1)


def move(old: Path, new: Path) -> None:
    patient(os.replace, old, new)


class Step:
    def __init__(self, part, method, path, body=None, headers=None, live=False, ours=True, before=None):
        self.part, self.method, self.path, self.body = part, method, urllib.parse.quote(path, safe="/?&=%+:;,@"), body
        self.headers = headers or {}
        self.live = live            # 版や文書が変わるたびに変わる → 見本にせず、並べて比べるだけ
        self.ours = ours            # Rust が答えるはずか
        self.before = before        # 送る前に作り物を変える

    @property
    def name(self) -> str:
        plain = {k: v for k, v in self.headers.items()}
        return " ".join(str(x) for x in (self.method, urllib.parse.unquote(self.path), self.body or "", plain or "") if x)


def get(part, path, **kw):
    query = kw.pop("query", None)
    return Step(part, "GET", urllib.parse.quote(path) + ("?" + urllib.parse.urlencode(query) if query else ""), **kw)


def post(part, path, body, **kw):
    return Step(part, "POST", path, body, **kw)


NO = {"X-Tool-Token": "", "X-Tool-Screen": SCREEN}
BAD = {"X-Tool-Token": "違う".encode().hex()}
OTHER = {"X-Tool-Screen": "other"}
CROSS = {"Sec-Fetch-Site": "cross-site"}


def steps() -> list:
    browse, export = "/details/api/master/browse", "/details/api/master/export"
    out = [Step("準備", "POST", "/details/api/screen/claim", {"screen": SCREEN})]
    # ---- 統1 画面の色・説明書
    out += [get("統1", "/api/theme"), post("統1", "/api/theme", {"theme": "purple"}), post("統1", "/api/theme", {}),
            post("統1", "/api/theme", {"theme": None}), post("統1", "/api/theme", {"theme": 1.0}),
            post("統1", "/api/theme", {"theme": "dark"}, headers=NO), post("統1", "/api/theme", {"theme": "dark"}, headers=BAD),
            post("統1", "/api/theme", {"theme": "dark"}, headers=CROSS), post("統1", "/api/theme", {"theme": "dark"}),
            get("統1", "/api/theme")]
    books = ["/manual/", "/manual/shell", "/manual/details", "/manual/pena", "/manual/material"]
    out += [get("統1", p, live=True) for p in books]
    out += [post("統1", "/api/theme", {"theme": "light"}), get("統1", "/manual/", query={"embed": 1}, live=True)]
    out += [post("統1", "/api/theme", {"theme": "auto"})]
    out += [get("統1", p, query={"embed": 1}, live=True) for p in books]
    out += [get("統1", "/manual/無い"), get("統1", "/manual/", query={"pane": 1}, live=True)]
    # ---- 明1 文書・マスタを見る
    out += [get("明1", "/details/docs", live=True), get("明1", "/details/docs/説明書", live=True),
            get("明1", "/details/docs/変更履歴", live=True), get("明1", "/details/docs/<無い>&'\"")]
    for table in ("", "PalletMaster", "品", "幅", "鍵", "多い", "空 の/表", "消えた表"):
        out.append(get("明1", browse, query={"source": "master", "table": table}))
    for q in ("松", "25", "_", "%", "b_", "\\", "'", "無い", " 1 ", "NULL", "名前12"):
        for table in ("品", "多い"):
            out.append(get("明1", browse, query={"source": "master", "table": table, "q": q}))
    for table, sort in (("幅", "巾上限"), ("幅", "コード"), ("品", "数"), ("品", "比"), ("品", "絵"), ("品", '引用"と,点'), ("鍵", "k"),
                        ("鍵", "a, b"), ("多い", "名前"), ("品", "無い列"), ("品", "数; DROP TABLE 品"), ("品", 'rowid"--'), ("品", "__行")):
        for d in ("asc", "desc", "DESC"):
            out.append(get("明1", browse, query={"table": table, "sort": sort, "sort_dir": d}))
    out += [get("明1", browse, query={"source": "無い名前"}), get("明1", browse, headers=NO), get("明1", browse, headers=BAD),
            get("明1", browse, headers=OTHER), get("明1", browse, headers=CROSS), get("明1", browse, query={"t": "x"}, headers=NO)]
    for body in ({"source": "master", "table": "品"}, {"table": "幅", "sort": "巾上限", "sort_dir": "desc"},
                 {"table": "鍵"}, {"table": "鍵", "sort": "a, b"}, {"table": "多い", "q": "名前12", "sort": "n", "sort_dir": "desc"},
                 {"table": "空 の/表"}, {"table": "品", "q": "無い"}, {"table": "無い"}, {}, {"source": "master", "table": None},
                 {"table": "品", "q": " % "}):
        out.append(post("明1", export, body))
    out += [post("明1", export, {"table": "品"}, headers=h) for h in (NO, OTHER, CROSS)]

    # 置き場所を変えた・見つからない・壊れている
    def setting(world, value):
        path = world / "details" / "user_config.json"
        path.parent.mkdir(exist_ok=True)
        path.write_text(json.dumps({"shared_dir": value}, ensure_ascii=False), encoding="utf-8")

    def to(value):
        return lambda world: setting(world, value.replace("<W>", str(world)))

    out += [get("明1", browse, before=to("<W>/無い所")), post("明1", export, {"table": "品"}),
            get("明1", browse, before=to(' "<W>/details/share/" ')), get("明1", browse, before=to("<W>/details/./x/../share"), live=True),
            get("明1", browse, before=to("相対の/無い所")), get("明1", browse, before=to("  ")),
            get("明1", browse, before=lambda w: (w / "空のフォルダ").mkdir() or setting(w, str(w / "空のフォルダ"))),
            post("明1", export, {"table": "品"})]

    def broken(world):
        (world / "壊れた").mkdir()
        (world / "壊れた" / "梱包資材マスタ.db").write_bytes(b"not a database" * 9)
        setting(world, str(world / "壊れた"))

    out += [get("明1", browse, before=broken), post("明1", export, {"table": "品"}),
            get("明1", browse, before=lambda w: (w / "details" / "user_config.json").write_text("{壊れ", encoding="utf-8"))]
    return out + history_steps(setting) + import_steps() + work_steps() + setting_steps(setting) + pena_steps() + pena_screen_steps() + pena_setting_steps() + material_steps() + shell_steps()


# ------------------------------------------------------------------ 明2 履歴・記録
HEAD = ("送信ID", "ロット番号", "No", "出力日時", "本数", "重量合計", "用途名", "製造材質", "製造板厚", "製造板幅", "受注番号",
        "手入力サイズ", "手入力ロット番号", "右上の文字", "状態", "作り直し日時", "紙面を開いた回数", "最後に紙面を開いた日時",
        "出力PC", "ログインID", "版", "更新日時", "モード")


def slip(sid, lot, no, at, coils, **more):
    """手元の履歴1枚。coils は (副番, 丈, 条, 重量)"""
    return dict({"送信ID": sid, "ロット番号": lot, "No": no, "出力日時": at, "本数": len(coils), "重量合計": sum(c[3] for c in coils),
                 "用途名": "缶", "製造材質": "A5052", "製造板厚": 0.25, "製造板幅": 1234.5, "受注番号": "0123,4-5", "出力PC": "PC-1",
                 "ログインID": "u", "版": "0.0.1", "更新日時": at, "状態": "有効", "作り直し日時": "", "手入力サイズ": "",
                 "手入力ロット番号": "", "右上の文字": "", "紙面を開いた回数": 0, "最後に紙面を開いた日時": "", "モード": ""}, **more), coils


def add_slips(world, *slips) -> None:
    """手元DB(持ち主は Python)へ、出力したのと同じ形で入れる"""
    conn = sqlite3.connect(world / "details" / "packing_details.db", timeout=30)
    with conn:
        for head, coils in slips:
            conn.execute(f"INSERT INTO 明細履歴 ({','.join(HEAD)}) VALUES ({','.join('?' * len(HEAD))})", [head[c] for c in HEAD])
            conn.executemany("INSERT INTO 明細履歴_副番 (送信ID,順,ロット番号,副番,丈,条,重量) VALUES (?,?,?,?,?,?,?)",
                             [(head["送信ID"], i, head["ロット番号"], *c) for i, c in enumerate(coils, 1)])
    conn.close()


def touch(world, sql, *params) -> None:
    conn = sqlite3.connect(world / "details" / "packing_details.db", timeout=30)
    with conn:
        conn.execute(sql, params)
    conn.close()


def sixteen():
    return [(f"{j}-{i}", j, i, 100.0 * j) for j in (1, 2) for i in range(1, 9)]


def history_steps(setting) -> list:
    top = "/details/api/history/"
    find, page = top + "search", "/details/report/history"
    days = {"from": "2026-01-01", "to": "2026-12-31"}
    away = lambda w: setting(w, str(w / "無い所"))                       # noqa: E731
    home = lambda w: setting(w, "")                                      # noqa: E731

    def first(world):
        home(world)
        add_slips(world,
                  slip("a1", "L5160Z0", 1, "2026-03-04 10:00:00", [("1-10", 1, 10, 250.0), ("2-8", 2, 8, 248.0)], 右上の文字="記録<の>文字"),
                  slip("a2", "L5160Z0", 2, "2026-03-04 11:00:00", [("1-1", 1, 1, 2502.5), ("読めない", 0, 0, 0.0)], 状態="作り直し",
                       作り直し日時="2026-03-05 08:00:00", 手入力サイズ="0.25 x <100>", 手入力ロット番号="=1+1"),
                  slip("a3", "L51_0Z0", 1, "2026-03-05 09:00:00", sixteen(), 状態="取り消し", 出力PC="0123", モード="テストモード"),
                  slip("a4", "K100%", 3, "2026-04-01 23:59:59", [("3-1", 3, 1, 33.35)], 出力PC="1-2"),
                  slip("old", "OLD", 1, "2020-01-01 00:00:00", [("1-1", 1, 1, 1.0)]))

    out = [post("明2", top + "send", {}, before=first, live=True), get("明2", top + "status", live=True)]
    for more in ({}, {"lot": "l51"}, {"lot": "L51_"}, {"lot": "K100%"}, {"fuban": " 1-1 "}, {"fuban": "1-10", "lot": "L5160Z0"},
                 {"lot": "無い"}, {"from": "2026-03-04", "to": "2026-03-04"}, {"from": "2027-01-01"}, {"to": "x"}, {"from": ""},
                 {"from": "2026-3-4"}, {"from": "2026-02-30"}, {"from": None}, {"from": " 2020-01-01 "}):
        out.append(post("明2", find, {**days, **more}))
    for ids in ("a1", "a2", "a3", "a4", "a1,a2,a3,a4", "a4, a1 ,a4", "", " , ", "無い", "a1,無い", ",".join(f"x{i}" for i in range(21))):
        out.append(get("明2", page, query={"ids": ids}))
    for more in ({}, {"lot": "L5160Z0"}, {"fuban": "1-1"}, {"lot": "無い"}, {"from": "2027-01-01"}, {"to": "x"}):
        out.append(post("明2", top + "export", {**days, **more}))
    for path, kw in ((top + "status", {}), (page, {"query": {"ids": "a1"}}), ("/details/report/records", {})):
        out += [get("明2", path, headers=h, live=h is OTHER, **kw) for h in (NO, BAD, OTHER, CROSS)]
    out += [post("明2", top + n, days, headers=h) for n in ("send", "search", "export") for h in (NO, OTHER, CROSS)]
    out += [get("明2", "/details/report/records", live=True)]
    # 同じ物を2回送る・送ったあとに変わる
    again = lambda w: touch(w, "UPDATE 明細履歴 SET 要送信=1, 変更回数=変更回数+1, 手入力サイズ='直し', 状態='作り直し' WHERE 送信ID IN ('a1','a4')")  # noqa: E731
    out += [post("明2", top + "send", {}, before=again, live=True), post("明2", find, days), get("明2", page, query={"ids": "a1,a4"})]
    # 共有が切れる → この PC の分から → 戻ったら送る
    late = lambda w: (away(w), add_slips(w, slip("b1", "M1", 1, "2026-05-01 08:00:00", [("1-1", 1, 1, 10.0)])))                  # noqa: E731
    out += [post("明2", top + "send", {}, before=late, live=True), get("明2", top + "status", live=True), post("明2", find, days),
            get("明2", page, query={"ids": "b1"}), get("明2", page, query={"ids": "無い"}), post("明2", top + "export", days),
            get("明2", "/details/api/master/browse", query={"source": "history"}),
            post("明2", "/details/api/master/export", {"source": "history", "table": "明細履歴"})]
    out += [get("明2", page, query={"ids": "a1,b1"}, before=home), post("明2", top + "send", {}, live=True), post("明2", find, days)]
    for table in ("", "明細履歴_副番", "整理記録", "無い"):
        out.append(get("明2", "/details/api/master/browse", query={"source": "history", "table": table, "q": "" if table else "L51"}, live=True))
    out += [post("明2", "/details/api/master/export", {"source": "history", "table": t}, live=True) for t in ("明細履歴", "明細履歴_副番", "無い")]

    # 共有の表の形が足りない・別物(手で作った表)
    def table_of(name, sql):
        def make(world):
            (world / name).mkdir()
            conn = sqlite3.connect(world / name / "梱包明細履歴.sqlite3")
            conn.executescript(sql)
            conn.close()
            setting(world, str(world / name))
        return make
    out += [post("明2", find, days, before=table_of("足りない", "CREATE TABLE 明細履歴 (送信ID TEXT, ロット番号 TEXT NOT NULL, No INTEGER NOT NULL, "
                                                "出力日時 TEXT NOT NULL); INSERT INTO 明細履歴 VALUES ('z','Z',1,'2026-06-01 00:00:00')")),
            post("明2", find, days, before=table_of("足せない", "CREATE TABLE 明細履歴 (送信ID TEXT, x)")),
            get("明2", "/details/api/master/browse", query={"source": "history"}),
            post("明2", find, days, before=table_of("重なる", "CREATE TABLE 明細履歴_副番 (送信ID TEXT, 順 INTEGER, ロット番号 TEXT, 副番 TEXT);"
                                                "INSERT INTO 明細履歴_副番 VALUES ('a',1,'L','1-1'),('a',1,'L','1-1')")),
            post("明2", find, days, before=lambda w: ((w / "別物").mkdir(), (w / "別物" / "梱包明細履歴.sqlite3").write_bytes(b"x" * 99),
                                                     setting(w, str(w / "別物")))),
            post("明2", find, days, before=home)]

    # 記録の画面: 編集履歴・形の違う記録・テストモード
    def records(world):
        folder = next((world / "xdg-data").rglob("records"), None) or next((world / "localappdata").rglob("records"))
        for name in list(folder.glob("*.csv")):
            name.unlink()
        import datetime
        month = datetime.date.today().strftime("%Y-%m")
        rows = [{"at": "2026-01-02 03:04:05", "kind": "出力", "lot": "L<1>", "no": 1, "coils": ["1-1", "1-2"], "weights": [250, 2.5], "historyId": "h",
                 "version": {"app": "1", "details": "2"}, "who": {"pc": "P&C", "line": "ﾗｲﾝ", "user": "u", "mode": "テストモード"}},
                {"at": "2026-01-02 03:04:06", "kind": "全クリア", "lot": "L1", "nos": [1, 2], "cancelled": 0, "slips": [], "who": {}},
                {"at": "2026-01-02 03:04:07", "kind": "設定", "what": "項目", "value": "", "no": "", "nos": []},
                {"at": "2026-01-02 03:04:08", "kind": "設定", "what": "項目", "value": True, "qa": "'\"", "slips": ["a-No1", "b-No2"]}]
        (folder / f"梱包明細記録_{month}.jsonl").write_text("".join(json.dumps(r, ensure_ascii=False) + "\n" for r in rows) + "{壊れ\n",
                                                        encoding="utf-8")
        conn = sqlite3.connect(world / "details" / "share" / "梱包資材マスタ.sqlite3")
        with conn:
            conn.execute("CREATE TABLE 資材マスタ編集履歴 (日時 TEXT, PC TEXT, ライン TEXT, 利用者 TEXT, 表 TEXT, 行 TEXT, 行の名前 TEXT, "
                         "操作 TEXT, 列 TEXT, 前 TEXT, 後 TEXT, モード TEXT)")
            conn.executemany("INSERT INTO 資材マスタ編集履歴 VALUES (?,?,?,?,?,?,?,?,?,?,?,?)", [
                ("2026-01-01 00:00:00", "P1", "", "u", "表", "1", "", "変更", "列", "<前>", None, ""),
                ("2026-01-02 00:00:00", "P2", "L", "", "表", "2", "名", "変更", "列", "", "後", "テストモード")])
        conn.close()
        (world / "details" / "user_config.json").write_text(json.dumps({"test_mode": True}), encoding="utf-8")
    out += [get("明2", "/details/report/records", before=records, live=True), get("明2", page, query={"ids": "a1"})]
    return out


# ------------------------------------------------------------------ 明3 取り込み
LOT = ("ﾛｯﾄ番号", "用途ｺｰﾄﾞ", "用途名", "製造材質", "製造調質", "製造板厚", "製造板幅", "ｵｰﾀﾞｰ板厚", "ｵｰﾀﾞｰ板幅", "ｵｰﾀﾞｰ板丈",
       "設計_設備ｺｰｽ", "実績_設備ｺｰｽ")
HIKI = ("ﾛｯﾄ番号", "引当番号", "受注番号")
ODR = ("受注番号", "包装仕様NO", "取引先名称", "納入先名称")
LS4 = ("ﾛｯﾄ番号", "当工程設計_設備名", "当工程設計_横割数", "当工程設計_縦割数", "当工程設計_枚本数", "製造板厚", "製造板幅", "製造板丈")
BOX = ("ﾛｯﾄ番号", "BOX設計_横割数", "BOX設計_縦割数", "BOX実績_作業開始_日付") + LOT[1:]
#: 取り込み元の更新時刻(目印に入るので、2つの世界で同じにする)
MTIME = 1_780_000_000


def source(path, columns, rows, *, typed=True, created=None, table="仕掛", mtime=MTIME, cp932=False) -> None:
    """取り込み元を本物と同じ形(全列 TEXT。LS4LOT は型の宣言なし)で作り直す。"""
    path.parent.mkdir(parents=True, exist_ok=True)
    path.unlink(missing_ok=True)
    conn = sqlite3.connect(path)
    conn.execute(f'CREATE TABLE "{table}" ({", ".join(chr(34) + c + chr(34) + (" TEXT" if typed else "") for c in columns)})')
    mark = "CAST(? AS TEXT)" if cp932 else "?"
    conn.executemany(f'INSERT INTO "{table}" VALUES ({", ".join([mark] * len(columns))})',
                     [[v.encode("cp932") if cp932 and v is not None else v for v in row] for row in rows])
    if created is not None:
        conn.execute('CREATE TABLE "_更新情報" ("項目" TEXT, "値" TEXT)')
        conn.executemany('INSERT INTO "_更新情報" VALUES (?, ?)', [("RNE", "x"), (" 作成日時 ", created)])
    conn.commit()
    conn.close()
    os.utime(path, (mtime, mtime))


def lot(no, name="缶", thick="1.985", **more) -> list:
    row = dict(zip(LOT, (no, "R192", name, "52S", "H34", thick, "104.0", "2.0", "104.0", "0.0", "HOT LS4", "HOT")))
    row.update(more)
    return [row[c] for c in LOT]


def box(no, yoko, tate, start, name="実績") -> list:
    return [no, yoko, tate, start, *lot(no, name)[1:]]


def import_steps() -> list:
    top = "/details/api/import"
    out = []

    def places(world, **keys):
        path = world / "details" / "user_config.json"
        now = {"lot_db_dir": str(world / "台帳"), "konpo_db_dir": str(world / "梱包課"), **keys}
        path.write_text(json.dumps({k: v for k, v in now.items() if v is not None}, ensure_ascii=False), encoding="utf-8")

    def take(before, body=None, **kw):
        out.append(post("明3", top, body or {}, before=before, **kw))

    def look(before=None, **kw):
        out.append(get("明3", top + "/check", before=before, **kw))

    # 何も無い・一部だけ・全部
    out.append(get("明3", top + "/progress", live=True))
    look(lambda w: places(w))
    take(None, {"force": True})
    take(None, {"force": True, "only": "lot"})
    take(None, {"only": "konpo"})
    take(None, {"only": "x"})
    take(None, {"only": ["lot"]})
    take(lambda w: places(w, lot_db_dir_2=str(w / "第2"), lot_db2_file_lot="別名.db", konpo_db_file="実績_LS4"), {"force": 1, "only": ""})

    def first(world):
        places(world)
        source(world / "台帳" / "SIKALOT.sqlite3", LOT, [
            lot("AAA0001"), lot(" AAA0002 ", "ﾌﾞﾘｷ　", "0.8mm"), lot("", "鍵なし"), lot(None, "鍵なし"), lot("  "), lot("AAA0001", "同じロット"),
            lot("AAA0003", None, "1,234"), lot("AAA0004", "x", "１２"), lot("AAA0005", "x", "1E-05"), lot("AAA0006", "x", " 1 2 . 5 "),
            lot("AAA0007", "x", "1D2"), lot("AAA0008", "x", "abc"), lot("AAA0009", "x", ""), lot("AAA0010", "x", "-.5")], created="2026-09-14T09:00:26")
    take(first, {"force": True})
    look()

    def rest(world):
        source(world / "台帳" / "SIKAHIKI.sqlite3", HIKI, [("AAA0001", "0012345678901234567", "J-1"), ("AAA0001", "2", "J-2"), ("", "3", "J")], created="")
        source(world / "台帳" / "SIKAODR.db", ODR, [("J-1", "仕様1", "松板", "①②"), (" J-2", None, "ﾊﾝｶｸ", "")], created="2026-09-14 08:00", cp932=False)
        source(world / "梱包課" / "LS4LOT.sqlite3", LS4, [
            ("AAA0001", "LS4", 12, "2", "24", "1.985", "104", "0"), ("AAA0002", "LS4", "2.7", "3.0", "2.9", "", None, "x"),
            ("AAA0003", "LS4", "", None, "abc", 1.5, 2, 3), ("AAA0004", "LS4", "1.5本", "4枚", " 7 ", "0", "0", "0"),
            ("AAA0005", "LS4", "it's", '"', "-3", "0", "0", "0")], typed=False)
    look(rest)
    take(None)
    take(None)                                                     # 変わっていない
    look()
    look(headers=NO)
    look(headers=OTHER)
    look(headers=CROSS)
    take(None, headers=NO)
    take(None, headers=OTHER)
    out.append(get("明3", top + "/progress", live=True))
    # 元が変わった・同じ大きさで古い時刻・WAL
    changed = lambda w: source(w / "台帳" / "SIKALOT.sqlite3", LOT, [lot("AAA0001", "新しい"), lot("BBB0001")], mtime=MTIME - 5)   # noqa: E731
    look(changed)
    take(None, {"only": "konpo"})
    take(None, {"only": "lot"})
    look()
    # 読めない・空・列が足りない・鍵が無い
    lotdb, ls4db = "台帳/SIKALOT.sqlite3", "梱包課/LS4LOT.sqlite3"

    def broken(world):
        (world / lotdb).write_bytes(b"x" * 5000)
        os.utime(world / lotdb, (MTIME, MTIME))
    take(broken)
    look()
    take(lambda w: source(w / lotdb, LOT, [], mtime=MTIME + 1))
    look()
    take(lambda w: source(w / lotdb, LOT[:4] + LOT[5:], [lot("CCC0001")[:4] + lot("CCC0001")[5:]], mtime=MTIME + 2))
    take(lambda w: source(w / lotdb, LOT[1:], [lot("CCC0002")[1:]], mtime=MTIME + 3))
    take(lambda w: source(w / lotdb, LOT, [lot("CCC0003")], table="別の表", mtime=MTIME + 4))
    take(lambda w: source(w / lotdb, LOT, [lot("CCC0004", "日本語の用途"), lot("CCC0005", "①～―")], mtime=MTIME + 5, cp932=True))

    # 第2パス: 無いロットだけ足す・名前を変える・同じファイルは2度読まない
    def second(world):
        places(world, lot_db_dir_2=str(world / "第2"), lot_db2_file_lot="別名.db", lot_db2_file_ls4="実績_LS4")
        source(world / "第2" / "別名.db", LOT, [lot("CCC0004", "第2のほう"), lot("DDD0001"), lot("DDD0001"), lot("DDD0002")], created="2026-01-01")
        source(world / "第2" / "SIKAODR.sqlite3", ODR, [("J-1", "上書きしない", "", ""), ("J-9", "仕様9", "", "")])
        source(world / "第2" / "実績_LS4.sqlite3", BOX, [
            box("AAA0001", "9", "9", "2026-10-21 00:01:56"), box("eee0001", "6", "2", "2026/09/01 08:00:00", "古い"),
            box("eee0001", "7", "3", "2026-09-02 08:00:00", "新しい"), box("eee0002", "2.5", "3", "読めない"), box("", "1", "1", "2026-10-01"),
            box("eee0003", "4", "1", None)], table="実績")
    look(second)
    take(None)
    look()
    take(None)
    take(None, {"force": True})
    take(lambda w: source(w / "第2" / "別名.db", LOT[1:], [lot("x")[1:]]))
    take(lambda w: (w / "第2" / "実績_LS4.sqlite3").write_bytes(b"SQLite format 3\0" + b"x" * 200))
    take(lambda w: source(w / "第2" / "実績_LS4.sqlite3", BOX[:2] + BOX[3:], [], table="実績"), {"force": True})
    take(lambda w: places(w, lot_db_dir_2=str(w / "台帳")), {"force": True})
    # 第1パスを実績の形式の名前にする・空・列なし
    named = lambda w: (places(w, konpo_db_file="実績_LS4.sqlite3"),                                            # noqa: E731
                       source(w / "梱包課" / "実績_LS4.sqlite3", BOX, [box("FFF0001", "5", "4", "2026-08-01"), box("fff0002", "5", "4", "2026-08-01")]))
    take(named)
    look()
    take(None)
    take(lambda w: source(w / "梱包課" / "実績_LS4.sqlite3", BOX, [], mtime=MTIME + 9))
    take(lambda w: source(w / "梱包課" / "実績_LS4.sqlite3", BOX[:1], [("a",)], mtime=MTIME + 10))
    # 第1パスに届かなくなった → 第2パスで入れ替えない。届くが無い → 第2パスへ移る
    out.append(post("明3", top, {}, before=lambda w: (
        places(w, lot_db_dir_2=str(w / "第2")), (w / "台帳").rename(w / "切れた"),
        source(w / "第2" / "SIKAODR.sqlite3", ODR, [("J-1", "入れ替えない", "", "")], mtime=MTIME + 11))))
    look()
    out.append(post("明3", top, {"force": True}, before=lambda w: ((w / "切れた").rename(w / "台帳"), (w / "台帳" / "SIKAODR.db").unlink())))
    # 開いているロットがあるとき
    opened = lambda w: (places(w), source(w / lotdb, LOT, [lot("GGG0001")], mtime=MTIME + 20))                 # noqa: E731
    take(opened)
    out.append(Step("準備", "POST", "/details/api/lot", {"lot_no": "GGG0001", "lot": "GGG0001"}))
    take(None, {"force": True})
    return out


# ------------------------------------------------------------------ 明4 作業と明細表
def lots(world) -> None:
    """手元の台帳(取り込んだあとの形)。WORK001 は丈2・前工程8、WORK002 は LS4 に無い、WORK003 は縦割21、WORK004 は実績だけにある"""
    conn = sqlite3.connect(world / "details" / "packing_details.db", timeout=30)
    row = "(ロット番号, 用途コード, 用途名, 製造材質, 製造調質, 製造板厚, 製造板幅, オーダー板厚, オーダー板幅, オーダー板丈, 設計_設備コース, 実績_設備コース)"
    with conn:
        for table, no, name, width in (("仕掛ロット", "WORK001", "<缶>&'\"", 104.25), ("仕掛ロット", "WORK002", "箔", 1250.0),
                                       ("仕掛ロット", "WORK003", "板", 33.35), ("仕掛ロット_実績", "WORK004", "実績", 0.05)):
            conn.execute(f"INSERT INTO {table} {row} VALUES (?, 'R1', ?, '5052', 'H34', 1.9855, ?, 2.0005, 104.05, 0, 'HOT', 'LS4')", (no, name, width))
        conn.execute(f"INSERT INTO 仕掛ロット {row} VALUES ('WORK005', '', '丈あり', '', '', 1, 1, 1, 1, 5, '', '')")
        conn.executemany("INSERT INTO 仕掛当工程 (ロット番号, 当工程設計_縦割数, 当工程設計_横割数) VALUES (?, ?, ?)",
                         [("WORK001", 2, 4), ("WORK003", 21, 1), ("WORK004", 3, 1)])
        conn.executemany("INSERT INTO 仕掛引当 (ロット番号, 受注番号) VALUES (?, ?)",
                         [("WORK001", "Z-9"), ("WORK001", "A-1"), ("WORK001", "Z-9"), ("WORK001", "")])
        conn.execute("INSERT INTO 仕掛受注 (受注番号, 包装仕様NO, 取引先名称, 納入先名称) VALUES ('A-1', '仕様1', '松', '①</script>')")
    conn.close()


def work_steps() -> list:
    api, rep = "/details/api/", "/details/report/"
    out = []

    def do(path, body=None, **kw):
        out.append(post("明4", api + path, {} if body is None else body, **kw))

    def view(path, **kw):
        out.append(get("明4", path, **kw))

    def ship(*keys, **more):
        """積んで出す"""
        do("stack-max", {"value": len(keys)})
        for k in keys:
            do("stack", {"key": k})
        do("output", more)
        do("output", {"confirm": True, **more})

    def slips():
        """いまある紙の身元を聞く(番号は起こすたびに違うので、あとから道を作る)"""
        view(rep + "slip-check", query={"slips": "1:x,2,999, 3:,x:y,"}, live=True)
        view(rep + "qa-mark", query={"slips": "1:x"}, live=True)
    # 画面の持ち主
    view(api + "screen/state")
    do("screen/claim", {"screen": "2枚目"})
    do("screen/claim", {})
    do("screen/claim", {"screen": "2枚目"}, headers=NO)
    do("screen/release", {"screen": "2枚目"})
    do("screen/take-over")
    view(api + "screen/state")
    do("lot", {"lot_no": "WORK001"})                                # 誰も持っていない
    view("/details/api/settings", headers=OTHER)                    # Python に残る道も、持ち主でなければ断る
    do("screen/claim", {"screen": SCREEN})
    do("screen/claim", {"screen": SCREEN})
    out.append(get("明5", "/details/api/settings", live=True))
    for body in ({"screen": SCREEN, "state": "hidden", "reason": "hidden"}, {"screen": "2枚目"}, {"screen": SCREEN, "state": "visible"}, {}):
        do("alive", body, live=True)
    view("/details/meisai", before=lots, live=True)
    do("clear-lot")
    # ロットを開く前
    for name in ("zen-kotei", "jou-su", "weights", "strands", "reverse", "stack-max", "stack", "unstack", "discard", "output", "edit-output",
                 "edit-cancel", "clear-all"):
        do(name)
    for headers in (NO, OTHER, CROSS):
        do("lot", {"lot_no": "WORK001"}, headers=headers)
    # 開く
    for no in ("", "WORK00", "WORK0011", None, 1234567, "WORK005", " work002 ", "WORK003", "WORK004", "work001"):
        do("lot", {"lot_no": no})
    view("/details/meisai", live=True)
    do("stack", {"key": "1-1"}, headers={"X-Screen-Lot": "WORK009"})
    do("reverse", headers={"X-Screen-Lot": ""})
    do("reverse", headers={"X-Screen-Lot": " work001 "})
    # 数と条番号
    do("strands")
    do("strands", {"weights": [100, ""]})
    for w in (["100"], ["１００", "２５０．０"], [100.5, 1], ["2.5e3", 1], ["1_0", 1], [0, 1], [" 7 ", "8."], "12", None, [None, 1], [True, 1]):
        do("weights", {"weights": w})
    for v in ("", "abc", "-1", "1.5", "０", None, 0, 7):
        do("zen-kotei", {"value": v})
    for v in ("", "0", "21", "x", 3, "2"):
        do("jou-su", {"value": v})
    do("strands")
    do("strands", {"weights": ["250", "２６０"]})
    do("zen-kotei", {"value": 8})
    do("strands")
    do("reverse")
    do("reverse")
    # 積む
    do("stack", {"key": "1-1"})
    for v in ("", "0", "9", "x", 16, "3"):
        do("stack-max", {"value": v})
    for k in ("1-1", "1-1", "1-9", "x", "", " 2-4 ", "1-", None):
        do("stack", {"key": k})
    do("stack-max", {"value": 1})
    do("output")
    for n in (3, 9, 0, "x", None, "1", 2.9, True):
        do("unstack", {"slot_no": n})
    for k in ("2-1", "2-1", "2-1", "9-9"):
        do("discard", {"key": k})
    do("stack", {"key": "2-1"})
    for name, body in (("zen-kotei", {"value": 9}), ("jou-su", {"value": 1}), ("strands", {}), ("weights", {"weights": [1, 2]}),
                       ("weights", {"weights": [250, 260]})):
        do("stack", {"key": "1-1"})
        do(name, body)
    do("stack-max", {"value": 2})
    # 出す
    do("output", {"weights": ["250", ""]})
    do("output", {"weights": ["251", "260"]})
    ship("1-1", "2-4", weights=["250", "260"])
    do("strands")
    ship("1-2")
    ship("1-3", "1-4")
    # 紙面
    paper = {"t": "合い/言葉&"}
    for path, query in (("WORK001/1", None), ("work001/2", paper), ("WORK001/9", None), ("WORK001", None), ("WORK001", {"nos": "3,1,1, 2 ,"}),
                        ("WORK001", {"nos": "1,9"}), ("WORK001", {"nos": "1,x"}), ("無い<b>/1", None), ("WORK001/x", None)):
        view(rep + path, query=query, live=True, ours=path != "WORK001/x")
    for headers in (NO, OTHER, CROSS):
        view(rep + "WORK001/1", headers=headers, live=True)
    view(rep + "qa-mark")
    slips()
    for edits in ({"<行1>.size": "0.25 x <100>", "<行1>.lotno": "A\tB\nC"}, {"<行1>.size": "あ" * 21}, {"<行1>.lotno": "い" * 20, "<行3>.size": None},
                  {"<行1>.x": "1"}, {"x.size": "1"}, {"99999.size": "1", "<行1>.size": "書かない"}, {}, None, [1], {"<行2>.size": 12.5}):
        out.append(post("明4", rep + "WORK001/edits", {"edits": edits}))
    out.append(post("明4", rep + "WORK002/edits", {"edits": {"<行1>.size": "別のロット"}}))
    out.append(post("明4", rep + "WORK001/edits", {"edits": {}}, headers=NO))
    do("printed", {"lot": "", "nos": [1, "2", True, 3.0]})
    # 出力済みの修正
    for n in ("", None, 9, "x"):
        do("edit-output", {"no": n})
    do("stack", {"key": "2-2"})
    do("edit-output", {"no": 1})
    do("unstack", {"slot_no": 1})
    do("edit-output", {"no": "1"})
    for name, body in (("lot", {"lot_no": "WORK002"}), ("clear-lot", {}), ("zen-kotei", {"value": 1}), ("jou-su", {"value": 1}), ("strands", {}),
                       ("edit-output", {"no": 2}), ("unstack", {"slot_no": 1}), ("discard", {"key": "1-1"}), ("stack", {"key": "1-2"}),
                       ("output", {}), ("stack", {"key": "2-3"}), ("output", {}), ("edit-cancel", {}), ("edit-cancel", {}),
                       ("edit-output", {"no": 1}), ("unstack", {"slot_no": 2}), ("stack", {"key": "2-3"}), ("output", {"weights": [250, 260]}),
                       ("output", {"confirm": True}), ("stack-max", {"value": 1}), ("stack", {"key": "2-4"})):
        do(name, body)
    slips()
    view(rep + "WORK001/1", live=True)
    # 副番の重なり(前のロットの控えが残っていた)
    out.append(post("明4", api + "unstack", {"slot_no": 1},
                    before=lambda w: touch(w, "INSERT OR IGNORE INTO 副番履歴 (副番キー, 登録日時) VALUES ('WORK001-2-4', 'x')")))
    ship("2-4")
    # 途中経過から戻す・台帳と違う・切り替え
    do("lot", {"lot_no": "WORK001"}, before=lambda w: touch(w, "UPDATE 仕掛当工程 SET 当工程設計_横割数 = 5 WHERE ロット番号 = 'WORK001'"))
    do("strands")
    do("printed", {})
    do("lot", {"lot_no": "WORK001"}, before=lambda w: touch(w, "UPDATE 明細スナップショット SET 使用済 = '1-1,x', 廃棄 = '1-1,2-2,9-9', 重量 = '250,a'"))
    do("output")
    do("lot", {"lot_no": "WORK001"}, before=lambda w: touch(w, "UPDATE 明細スナップショット SET 条数 = '1'"))
    do("lot", {"lot_no": "WORK002"}, before=lambda w: touch(w, "UPDATE 明細出力状態 SET 印刷済 = 0"))
    do("lot", {"lot_no": "WORK002", "confirm": True})
    for name, body in (("zen-kotei", {"value": 4}), ("jou-su", {"value": 1}), ("strands", {"weights": [33]})):
        do(name, body)
    ship("1-1")
    do("lot", {"lot_no": "無い無い無い無", "confirm": 1})
    do("lot", {"lot_no": "WORK001"})
    do("strands", {"weights": [10, 20]})
    ship("1-1", "2-1")
    do("clear-all")
    do("clear-all", {"confirm": True})
    slips()
    # 書けない(ほかのプログラムが掴んでいる)
    held = {}

    def hold(world):
        held[world] = sqlite3.connect(world / "details" / "packing_details.db", timeout=30)
        held[world].execute("BEGIN IMMEDIATE")

    do("printed", {}, before=hold)
    do("lot", {"lot_no": "WORK004"}, before=lambda w: held.pop(w).close())
    do("clear-lot")
    return out


# ------------------------------------------------------------------ 明5 設定・右上の文字・管理者パスワード・配布設定・作業の記録を書く
#: 試験だけの合言葉(現場のものではない)
PW = "試験の既定"


def setting_steps(setting) -> list:
    api, out = "/details/api/settings", []

    def do(path, body=None, **kw):                                  # うまくいく形。置き場所・PC名が入るので、並べて比べるだけ
        out.append(post("明5", api + path, {} if body is None else body, **{"live": True, **kw}))

    def refuse(path, body=None, **kw):                              # 断る形。見本に置く
        do(path, body, **{"live": False, **kw})

    def look():
        out.extend(get("明5", api + p, live=True) for p in ("", "/share", "/lot2"))

    def sql(world, text, name="梱包資材マスタ.sqlite3"):
        conn = sqlite3.connect(world / "details" / "share" / name, timeout=30)
        with conn:
            conn.executescript(text)
        conn.close()

    control = lambda w: w / "details" / "share" / "梱包明細打ち出し.json"          # noqa: E731

    def start(world):
        """取り込み元の4つを置く(無いと、無いと言い切るまで1回6秒待つ)。SIKALOT2 は列が足りない"""
        setting(world, "")
        for folder, names in (("lot", ("SIKALOT", "SIKAHIKI", "SIKAODR", "LS4LOT")), ("konpo", ("LS4LOT", "べつ", "SIKALOT2"))):
            (world / folder).mkdir(exist_ok=True)
            for name in names:
                if not (world / folder / f"{name}.sqlite3").exists():
                    conn = sqlite3.connect(world / folder / f"{name}.sqlite3")
                    conn.execute("CREATE TABLE 仕掛 (ﾛｯﾄ番号 TEXT)")
                    conn.close()
    # 起動のとき無かったという覚えを捨てさせる(覚えの残り時間は、並べた2つで違う)
    out.append(post("明5", "/details/api/import", {"force": True}, live=True, before=start))
    look()
    for headers in (NO, BAD, OTHER, CROSS):
        out.append(get("明5", api, headers=headers))
        refuse("", {"key": "lot_db_dir", "value": "x"}, headers=headers)
    out.append(get("明5", api + "/無い", ours=False))
    # 置き場所
    for body in ({}, {"key": "admin_password", "value": "x"}, {"key": "shared_dir"}, {"key": None}, {"key": "lot_db_dir", "value": '""'},
                 {"key": "konpo_db_dir", "value": "x", "file": "a/b:c.db"}, {"key": "konpo_db_dir", "value": "x", "file": 12.5}):
        refuse("", body, live="file" in body and body["file"] == 12.5)
    for value in (" 相対/場所 ", '"<W>/lot"', "<W>/lot/../lot", ""):
        do("", {"key": "lot_db_dir", "value": value})
    for body in ({"value": "<W>/konpo", "file": " べつ.sqlite3 "}, {"value": "<W>/konpo"}, {"value": "", "file": None}, {"value": "<W>/lot", "file": ""}):
        do("", {"key": "konpo_db_dir", **body})
    for value in ("<W>/出力", "相対の出力", "<W>/details/user_config.json", "<W>/details/user_config.json/下", ""):
        do("", {"key": "export_dir", "value": value})
    look()
    for body in ({}, {"dir": "<W>/konpo", "files": {"仕掛ロット": "SIKALOT2"}}, {"dir": "<W>/lot", "files": []}, {"dir": "二つ目", "files": {"仕掛引当": None}},
                 {"dir": "../外"}, {"dir": "~/家"}, {"dir": "", "files": {"仕掛当工程": "x.db"}}):
        do("/lot2", body)
    for body in ({"files": [1]}, {"dir": '"', "files": {}}, {"dir": "x", "files": {"仕掛受注": "a|b?"}}):
        refuse("/lot2", body)
    # 右上の文字: 合言葉 → 値の順に見る
    for body in ({}, {"value": "", "password": "違う"}, {"value": "", "password": PW}, {"value": "\t\n\u200b", "password": PW},
                 {"value": None, "password": PW}, {"value": "あ" * 21, "password": PW}, {"reset": True}):
        refuse("/qa-mark", body)
    for body in ({"value": "あ" * 20}, {"value": " QA\t2\r\nB\u200b "}, {"value": "QA 2 B"}, {"value": 12.0}, {"value": "それは'引用\"<b>"}, {"reset": 1}, {"reset": True}):
        do("/qa-mark", {**body, "password": PW})
    out.append(get("明5", "/details/report/qa-mark", live=True))
    # 管理者パスワード
    new, other = "あたらしい言葉", "もう1つの言葉"
    for body in ({}, {"current": "違う", "new": new, "confirm": new}, {"current": PW, "new": "abc", "confirm": "abc"},
                 {"current": PW, "new": new, "confirm": "ちがう"}, {"current": PW, "new": PW, "confirm": PW}, {"reset": True, "current": "違う"}):
        refuse("/admin-password", body)
    do("/admin-password", {"current": PW, "new": new, "confirm": new})
    refuse("/admin-password", {"current": PW, "new": new, "confirm": new})          # 同じ物を2回送った
    refuse("/admin-password", {"current": new, "new": new, "confirm": new})
    refuse("/qa-mark", {"value": "x", "password": PW})
    do("/qa-mark", {"value": "QA-3", "password": new})
    do("/qa-mark", {"value": "QA-3", "password": new})                              # 同じ物を2回送った
    out.append(get("明5", api + "/share", live=True))
    # 共有のほうが変わる・おかしい
    row = "UPDATE 梱包明細打ち出し SET 設定文字列 = {} WHERE ID = 1"
    for change in ("DELETE FROM 梱包明細打ち出し", "INSERT INTO 梱包明細打ち出し VALUES ('1', 'A'), (1.0, 'B'), (2, 'C')", row.format("NULL"),
                   row.format("'" + "長" * 30 + "'"), "ALTER TABLE 梱包明細打ち出し RENAME TO しまった"):
        out.append(get("明5", api + "/share", live=True, before=lambda w, change=change: sql(w, change)))
        do("/qa-mark", {"value": "QA-4", "password": new})
    do("/qa-mark", {"value": "QA-5", "password": new}, before=lambda w: sql(w, "ALTER TABLE しまった RENAME TO 梱包明細打ち出し"))
    # ほかの端末が書いている・途中で切れる・読めない
    lock = lambda w: control(w).with_name(control(w).name + ".lock")                # noqa: E731
    refuse("/qa-mark", {"value": "待つ", "password": new}, before=lambda w: lock(w).write_text("ほかの PC", encoding="utf-8"))
    do("/qa-mark", {"value": "QA-6", "password": new}, before=lambda w: os.utime(lock(w), (time.time() - 99,) * 2))
    held = {}

    def hold(world):
        held[world] = sqlite3.connect(world / "details" / "share" / "梱包資材マスタ.sqlite3", timeout=30)
        held[world].execute("BEGIN IMMEDIATE")
    do("/qa-mark", {"value": "書けない", "password": new}, before=hold)
    do("/qa-mark", {"value": "QA-7", "password": new}, before=lambda w: held.pop(w).close())
    hidden = lambda w: w / "details" / "しまった控え"                                 # noqa: E731
    do("/qa-mark", {"value": "控えが無い", "password": new}, before=lambda w: move(control(w), hidden(w)))

    def mirrored(world):
        """控えをマスタに合わせる仕事は裏で続く。終わる前に次の手を打つと、どちらが後に書くかで結果が変わる"""
        end = time.monotonic() + 15
        while time.monotonic() < end:
            try:
                if not lock(world).exists() and json.loads(control(world).read_text(encoding="utf-8")).get("qa_mark") == "QA-7":
                    return
            except (OSError, ValueError):
                pass
            time.sleep(0.05)
        raise RuntimeError("控えがマスタに合わない")
    out.append(get("明5", api + "/share", live=True, before=lambda w: (mirrored(w), patient(control(w).write_text, "{壊れ", encoding="utf-8"))))
    do("/qa-mark", {"value": "控えが壊れ", "password": new})
    refuse("/admin-password", {"reset": True, "current": PW}, live=True)
    out.append(get("明5", api + "/share", live=True, before=lambda w: move(hidden(w), control(w))))
    share, gone = (lambda w: w / "details" / "share"), (lambda w: w / "details" / "切れた")   # noqa: E731
    out.append(get("明5", api + "/share", live=True, before=lambda w: move(share(w), gone(w))))
    out.append(get("明5", "/details/report/qa-mark", live=True))
    # 親のフォルダはあるので「まだ作っていないだけ」と見る。下の「無い/所」は届かない
    for body in ({"value": "x"}, {"which": "history"}, {"which": "無い", "password": PW}, {"value": '"', "password": new}):
        refuse("/shared-dir", body)
    do("/shared-dir", {"value": "<W>/無い/所", "password": PW}, before=lambda w: move(gone(w), share(w)))
    do("/shared-dir", {"value": "<W>/無い/所", "password": new})
    out.append(get("明5", api + "/share", live=True))
    do("/qa-mark", {"value": "届かない", "password": new})
    do("/qa-mark", {"value": "届かない", "password": PW})
    do("/admin-password", {"current": PW, "new": other, "confirm": other})
    do("/shared-dir", {"value": "", "password": PW})
    do("/shared-dir", {"value": "", "password": new})
    # 履歴・控えを別の所に
    do("/shared-dir", {"which": "history", "value": "<W>/べつ", "password": new}, before=lambda w: (w / "べつ").mkdir())
    do("/shared-dir", {"which": "history", "value": "<W>/無い/履歴", "password": new})
    do("/shared-dir", {"which": "history", "value": "", "password": new})
    do("/shared-dir", {"which": "json", "value": "<W>/無い/控え", "password": new})
    do("/shared-dir", {"which": "json", "value": "<W>/べつ", "password": new})
    do("/shared-dir", {"which": "json", "value": "", "password": new})
    do("/qa-mark", {"value": "べつの控え", "password": PW})
    do("/shared-dir", {"which": "json", "value": "", "password": PW})
    do("/shared-dir", {"which": "", "value": "<W>/details/share", "password": new})
    # 作業の記録
    for value in ("第1ライン", " a\tb ", "", None, 7):
        do("/line-name", {"value": value})
    refuse("/line-name", {"value": "長" * 41})
    do("/line-name", {"value": "試験ライン"})
    for value in ("", "xml", None):
        refuse("/record-format", {"value": value})
    for value in ("both", " BOTH ", "jsonl", "csv"):                                # 記録の画面は秒の順に並べる。秒をまたがせてそろえる
        do("/record-format", {"value": value}, before=lambda w: time.sleep(1.1))
    refuse("/record-dir", {"value": "x"})
    refuse("/record-dir", {"value": '"', "password": new})
    for value in ("<W>/記録", "アプリの中", "<W>/details/user_config.json", "<W>/記録"):
        do("/record-dir", {"value": value, "password": new})
    refuse("/test-mode", {"enabled": True})
    for on in (True, True, "true", 1, True, False):
        do("/test-mode", {"enabled": on, "password": new})
    do("/record-format", {"value": "both"})
    for on in (0, "no", None, True):
        refuse("/auto-import", {"enabled": on})
    do("/qa-mark", {"value": "QA-8", "password": new})
    # 配布設定
    everything = ["lot_db_dir", "shared_dir", "record_dir", "record_format", "auto_import_on_start", "export_dir"]
    for body in ({}, {"items": "x"}, {"items": [1]}, {"items": everything}, {"items": [], "password": new}, {"items": ["admin_password", "x"], "password": new}):
        refuse("/distribution/export", body)
    do("/distribution/export", {"items": ["lot_db_dir_2"], "password": new})
    refuse("/distribution/reapply", {"password": new})
    refuse("/distribution/reapply", {})
    refuse("/distribution/remove", {})
    do("/distribution/export", {"items": everything, "password": new})
    do("/distribution/export", {"items": everything, "password": new})              # 同じ物を2回送った
    out.append(get("明5", api, live=True))
    do("/record-format", {"value": "csv"})
    do("/distribution/reapply", {"password": new})

    def edit(world, change):
        path = world / "details" / "dist" / "設定.json"
        data = json.loads(path.read_text(encoding="utf-8"))
        change(data)
        path.write_text(json.dumps(data, ensure_ascii=False), encoding="utf-8")
    for change in (lambda d: d["settings"].update(record_format="xml", record_dir=" ", auto_import_on_start="する", lot_db2_file_lot="a:b", 知らない=1),
                   lambda d: d.update(format=2), lambda d: d.update(format=1, settings=[1]), lambda d: d.update(settings={"lot_db_dir": 1})):
        do("/distribution/reapply", {"password": new}, before=lambda w, change=change: edit(w, change))
        out.append(get("明5", api, live=True))
    out += held_open("明5", api + "/distribution/remove", {"password": new}, ("details", "dist"))
    if os.name == "nt":
        do("/distribution/export", {"items": everything, "password": new}, live=True)
    do("/distribution/remove", {"password": new})
    do("/distribution/remove", {"password": new})
    # 既定に戻す
    do("/admin-password", {"reset": True, "current": new})
    do("/qa-mark", {"reset": True, "password": PW})
    look()
    out.append(get("明5", "/details/report/records", live=True))
    # この PC の設定が壊れている・読めない
    own = lambda w: w / "details" / "user_config.json"                              # noqa: E731
    do("/line-name", {"value": "壊れのあと"}, before=lambda w: own(w).write_text("{壊れ", encoding="utf-8"))
    do("/line-name", {"value": "書けない"}, before=lambda w: (own(w).unlink(), own(w).mkdir()))
    out.append(get("明5", api, live=True))
    do("/line-name", {"value": "戻った"}, before=lambda w: own(w).rmdir())
    return out


# ------------------------------------------------------------------ ペ1 マスタ管理(ペナラベル)
def pena_db(world, name="master.sqlite3") -> Path:
    path = world / "pena" / name
    path.parent.mkdir(parents=True, exist_ok=True)
    conn = sqlite3.connect(path)
    conn.executescript("""
        CREATE TABLE "資材重量" ("管理番号" INTEGER, "梱包資材名" TEXT, "単位質量" TEXT, "係数" REAL, "更新日時" TEXT);
        INSERT INTO "資材重量" VALUES (1, 'テスラピン', '0.5', 1.0, '前'), (2, 'ﾎﾞｰﾄﾞ<&>''"', '10', 1.05, NULL), (3, 'a_b%', '9', NULL, '');
        CREATE TABLE "ラベル台紙一覧" ("管理番号" INTEGER, "シート名" TEXT, "型番" TEXT, "他" TEXT);
        INSERT INTO "ラベル台紙一覧" VALUES (1, '1.0mm×73mm 　丈1', 'K-1', 'x');
        CREATE TABLE "ペナラベル追加サイズ" ("管理番号" INTEGER, "サイズ名" TEXT, "巾" REAL, "型番" TEXT, "記号" TEXT, "備考" TEXT, "登録日時" TEXT, "削除日時" TEXT);
        INSERT INTO "ペナラベル追加サイズ" VALUES (90, '1.2mm×45.0mm', 45, 'EX', 'x', '', '前', NULL);
        CREATE TABLE "班員" (名前 TEXT);
    """)
    conn.close()
    return path


def pena_steps() -> list:
    top, out = "/pena/api/master/", []

    def do(path, body=None, **kw):
        out.append(post("ペ1", top + path, {} if body is None else body, **kw))

    def write(path, table, row, values=None, **kw):
        more = {} if values is None else {"values": values}
        if path == "save" and table == "資材重量":
            # 「更新日時」の履歴は、前の保存と秒が違うときだけ残る。速さで変わらないよう、いつも次の秒にする
            kw.setdefault("before", lambda w: time.sleep(1.02 - time.time() % 1))
        do(path, {"table": table, "rowId": row, "password": PW, "screenId": "pa", **more}, **kw)
    out += [Step("準備", "POST", "/pena/api/screen/claim", {"screenId": "pa"}), get("ペ1", top + "tables"), get("ペ1", top + "tables/"),
            get("ペ1", top + "rows", query={"table": "資材重量"}), get("ペ1", top + "save"), get("ペ1", top + "無い")]
    for path in ("tables", "rows", "save", "delete"):
        for headers in (NO, BAD, CROSS):
            do(path, {"table": "資材重量"}, headers=headers)
        out.append(get("ペ1", top + path, headers=CROSS))
        do(path, [1])
        do(path, "x")
        do(path, {"table": "資材重量", "x": "あ" * 180000})
    do("tables", {"table": 1}, headers={"Content-Type": "text/plain"})
    for table in ("資材重量", "ラベル台紙一覧", "ペナラベル追加サイズ", "班員", "", None, 5, " 資材重量 "):
        for more in ({}, {"keyword": "1", "sort": "管理番号", "sortDir": "desc"}, {"keyword": " _ ", "sort": "無い", "sortDir": 0}):
            do("rows", {"table": table, **more})
    for body in ({}, {"password": "違う"}, {"password": PW + "x", "table": "資材重量", "rowId": 1}, {"password": 1}, {"password": None}):
        do("save", body)
        do("delete", body)
    for screen in ("ほか", " pa ", "", None, 0):                     # 使用権が無い画面の書き込み
        do("save", {"screenId": screen, "password": "違う"})
        do("rows", {"screenId": screen, "table": "資材重量"})
    for row in ("x", [1], {"a": 1}, "1.5", " 1 ", 1.9, True, 99, 0, -1):
        write("save", "資材重量", row, {"単位質量": f"{row}"})
        write("delete", "班員", row)
    for row in (None, "", "new"):
        write("save", "資材重量", row, {"梱包資材名": f"足した{row}", "単位質量": 1.5})
        write("delete", "資材重量", row)
    for values in ({}, None, [], "x", {"無い列": 1}, {"単位質量": None}, {"係数": "x"}, {"単位質量": ["a"]}, {"__行": 1}):
        write("save", "資材重量", 2, values)
    write("save", "ラベル台紙一覧", 1, {"シート名": "新<名>", "型番": "K-2"})
    write("save", "ラベル台紙一覧", 1, {"他": "y"})
    write("save", "ラベル台紙一覧", None, {"型番": "K"})
    write("delete", "ラベル台紙一覧", 1)
    write("save", "ペナラベル追加サイズ", 1, {"型番": "EX2", "記号": "y"})
    for _ in range(2):                                              # 同じ物を2回送る
        write("save", "資材重量", 3, {"単位質量": "7.7", "更新日時": "同じ"})
        write("delete", "ペナラベル追加サイズ", 1)
        write("delete", "資材重量", 2)
    for table in ("資材重量", "ラベル台紙一覧", "ペナラベル追加サイズ"):
        do("rows", {"table": table})

    # 共有が切れる・別物になる・戻る(同じ場所のまま)
    here, off = (lambda w: w / "pena" / "master.sqlite3"), (lambda w: w / "pena" / "よけた.sqlite3")
    out.append(post("ペ1", top + "tables", {}, before=lambda w: move(here(w), off(w))))
    do("rows", {"table": "資材重量"})
    write("save", "資材重量", 1, {"単位質量": "8"})
    write("delete", "資材重量", 1)
    out.append(post("ペ1", top + "tables", {}, before=lambda w: here(w).write_bytes(b"not a database" * 99)))
    do("rows", {"table": "資材重量"})
    write("save", "資材重量", 1, {"単位質量": "8"})
    out.append(post("ペ1", top + "rows", {"table": "資材重量"}, before=lambda w: (move(here(w), w / "pena" / "壊れた.sqlite3"), move(off(w), here(w)))))
    write("save", "資材重量", 1, {"単位質量": "8"})
    # 直した値で、計算が動く
    out.append(post("ペ1", "/pena/api/materials", {}, live=True))
    return out


# ------------------------------------------------------------------ ペ3・ペ4 ペナラベルの画面・計算・設定
def pena_full(world) -> None:
    """資材マスタに、計算に要る資材を全部入れる(ペ1 の試験で直したあとの形から)。コイル外径を引く仕掛ファイルも置く"""
    text = (ROOT / "modules" / "packing_pena_label" / "data" / "資材重量.csv").read_text(encoding="utf-8-sig")
    conn = sqlite3.connect(world / "pena" / "master.sqlite3", timeout=30)
    with conn:
        conn.execute("DELETE FROM 資材重量")
        for r in (line.split(",") for line in text.split("\n")[1:] if line.strip()):
            conn.execute("INSERT INTO 資材重量 (管理番号, 梱包資材名, 単位質量, 係数) VALUES (?, ?, ?, ?)", (int(r[0]), *(c.strip() for c in r[1:4])))
        conn.execute("INSERT INTO ラベル台紙一覧 (管理番号, シート名, 型番) SELECT 1, '1.0mm×73mm 　丈1', 'K-1' WHERE NOT EXISTS (SELECT 1 FROM ラベル台紙一覧)")
    conn.close()


def pena_screen_steps() -> list:
    """画面の全部と、ボタンの口の全部。置き場所や時刻が多いので見本は置かず、並べて全部の文字を比べる"""
    top, out = "/pena/api/", []

    def do(path, body=None, **kw):
        out.append(post("ペ3", top + path, {} if body is None else body, live=True, **kw))

    def view(path, **query):
        out.append(get("ペ3", "/pena/" + path, query=query, live=True))

    def cur(**more):
        return {"current": {"selectedOb": 0, "selectedCb": 0, "namedCb": False, "tip": "TIP1000", "kensaNo": "N6X0945", "weight1": "1000", "weight2": "980.5",
                            "coilH": {"1": "4", "2": "12", "3": "", "4": "20"}, **more}}

    def look():
        for path in ("", "tare", "list", "labels", "breakdown", "all-size", "print-log"):
            view(path)

    # 画面の持ち主(合言葉は要らない。同じ所からかは見る)
    for name in ("claim", "ping", "state", "release"):
        for headers in (NO, BAD, CROSS):
            do("screen/" + name, {"screenId": ""}, headers=headers)
    do("screen/claim", {"screenId": "pa"})
    do("screen/claim", {"screenId": "pb"})
    do("state", {"screenId": "pb"})
    do("select-size", {"screenId": "pb", "obIdx": 1})
    do("screen/ping", {"screenId": "pb"})
    do("screen/claim", {"screenId": "pb", "force": True})
    do("select-size", {"screenId": "pa", "obIdx": 1})
    do("screen/release", {"screenId": "pb"})
    for body in ({"screenId": "pa", "visibility": "hidden"}, {"screenId": "pa", "visible": False}, {"screenId": "pa"}, {"screenId": None}, {"screenId": 5}):
        do("screen/claim", body)
        do("screen/ping", body)
        do("screen/visibility", {**body, "reason": "x" * 50})
        do("screen/state", body)
        do("screen/release", body)
    # 断り方
    for path in ("health", "state", "無い", "materials/", "progress"):
        out.append(get("ペ3", top + path, live=True))
        for headers in (NO, CROSS):
            out.append(get("ペ3", top + path, live=True, headers=headers))
    for path in ("state", "無い", "health"):
        do(path, [1])
        do(path, "x")
    out += [post("ペ3", p, b, live=True) for p in ("/pena/", "/pena/tare", "/pena/無い") for b in ({}, [1])]
    out += [Step("ペ3", "HEAD", p, live=True) for p in ("/pena/", "/pena/無い", "/pena/api/health", "/pena/api/state")]
    # 何も選ばないうちの画面
    out.append(post("ペ3", top + "reload-materials", {}, live=True, before=pena_full))
    look()
    for path in ("無い", "tare/", "favicon.ico", "static/無い.css", "fonts/無い.ttf", "fonts/x.txt", "fonts/../app/config.py", "diag", "settings", "labels/calibration",
                 "tare/print", "list/print", "labels/print", "labels/sheet", "all-size/print"):
        view(path)
    for path in ("", "tare", "list", "labels", "breakdown", "all-size", "print-log", "diag", "settings"):
        view(path, pane=1)
    # サイズを選ぶ → 計算 → ラベル → 印刷
    for ob in (1, 2, 5, 13, 99, 0, "x", None):
        do("select-size", {**cur(), "obIdx": ob})
    for bad in ({"selectedOb": "x"}, {"selectedCb": "1.5"}, {"selectedOb": " ２ "}):
        do("calc-tare", cur(**bad))
    for cb in (1, 3, 6, 9, 0, "3", "三"):
        do("select-checkbox", {**cur(), "cbIdx": cb})
    do("select-checkbox", {**cur(), "named": True})
    for more in ({}, {"tip": ""}, {"tip": "TIP820"}, {"weight1": ""}, {"weight1": "１０００"}, {"kensaNo": ""}, {"kensaNo": "ｎ6x0945"}, {"coilH": {}}, {"coilH": None}, {"selectedOb": 1},
                 {"selectedOb": 2, "weight2": ""}, {"selectedCb": 3}, {"selectedCb": 1, "tip": "TIP950"}, {"namedCb": True}):
        for path in ("apply-weight", "calc-tare", "calc-list", "print-targets"):
            do(path, cur(**more))
    do("select-size", {**cur(selectedOb=1), "obIdx": 1})
    for path in ("apply-weight", "calc-tare", "calc-list"):
        do(path, cur(selectedOb=1))
    for no in ("N6X0945", "h670129", "", "無い", None, 5):
        do("lot-lookup", {**cur(selectedOb=1), "lotNo": no})
    for n in ("", "4", "0", "-1", "x", 12.5, None, "１２"):
        do("quick-height", {**cur(selectedOb=1), "coilCount": n})
    do("state")
    do("progress")
    do("health")
    do("materials")
    look()
    for coil in ("4", "12", "0", "x", "", "99999999999999999999", "４"):
        view("breakdown", coil=coil)
    for ob in ("1", "1,2, 5", "x", "99", "", "13,1"):
        view("labels", ob=ob)
        view("labels/sheet", ob=ob)
        view("labels/print", ob=ob)
        view("labels/print", ob=ob, guides=1)
    view("tare/print")
    view("list/print")
    for path, search in (("/labels/print", "?ob=1,2&guides=1"), ("/tare/print", ""), ("/list/print", "ob=x"), ("/pena/labels/print", "?ob=5"), ("/無い", ""), ("", None), (None, "?a=b")):
        do("print-log", {"path": path, "search": search})
        do("print-log", {"path": path, "search": search, "screenId": "pa"})
    view("print-log")
    # 資材が直された → 計算し直しの印
    out.append(post("ペ3", top + "reload-materials", {}, live=True, before=lambda w: pena_sql(w, "UPDATE 資材重量 SET 単位質量 = '0.7' WHERE 管理番号 IN (1, 2)")))
    look()
    do("print-targets", cur(selectedOb=1))
    # 全サイズ
    for combo in ("", "2.0×100", " 1.0mm×73mm ", "無い", None):
        do("all-size/prepare", {"comboText": combo})
        do("all-size/print-targets", {"comboText": combo})
        for three in (None, True, False):
            do("all-size/submit", {"comboText": combo, "kensaNo": "N6X0945", "threeDigit": three, "w1": "100", "w2": "", "w4": "5", "w5": "x"})
        view("all-size")
        view("all-size/print", combo=combo or "")
    do("all-size/submit", {"comboText": "2.0×100", "threeDigit": True})
    do("clear", cur())
    look()
    # 共有が切れる・戻る
    here, off = (lambda w: w / "pena" / "master.sqlite3"), (lambda w: w / "pena" / "よけた.sqlite3")
    out.append(post("ペ3", top + "reload-materials", {}, live=True, before=lambda w: move(here(w), off(w))))
    for path in ("calc-tare", "calc-list", "apply-weight", "materials"):
        do(path, cur(selectedOb=1))
    view("")
    view("diag")
    view("settings")
    out.append(post("ペ3", top + "reload-materials", {}, live=True, before=lambda w: move(off(w), here(w))))
    do("calc-tare", cur(selectedOb=1))
    do("calc-tare", cur(selectedOb="x"), before=no_incidents)       # 止まった処理の記録に、機能・要求が残る
    out.append(get("統2", "/api/log/incidents", live=True))
    return out


def pena_sql(world, sql) -> None:
    conn = sqlite3.connect(world / "pena" / "master.sqlite3", timeout=30)
    with conn:
        conn.execute(sql)
    conn.close()


def pena_setting_steps() -> list:
    top, out = "/pena/api/", []

    def do(path, body=None, **kw):
        out.append(post("ペ4", top + path, {} if body is None else body, live=True, **kw))

    def save(values, **kw):
        do("settings/save", {"values": values, "password": PW, "screenId": "pa"}, **kw)

    def look():
        do("screen/claim", {"screenId": "pa"})              # 本物の画面は数秒おきに知らせる。20秒で外れるので、遅い計算機で片方だけ外れて見えないように
        # 印刷履歴 → 診断: 状態DB は使わないと数秒で閉じる。診断の直前に使い、閉じる境目で見ないようにする
        for path in ("settings", "print-log", "diag", "", "labels/calibration", "list", "all-size"):
            out.append(get("ペ4", "/pena/" + path, live=True))
        do("settings/distribution/state")
    do("screen/claim", {"screenId": "pa"})
    do("settings/save", {"screenId": "pb", "values": {"line_name": "x"}})
    look()
    for given in ("", None, "違う", PW, 5):
        do("settings/check-password", {"password": given})
        do("settings/reset", {"password": given})
        do("settings/save", {"values": {"line_name": "L"}, "password": given})
    for values in ({"line_name": " L1 "}, {"line_name": "L1"}, {"line_name": ""}, {}, None, [1], {"無い": 1}, {"port": 1}, {"test_mode": True}, {"test_mode": "x"}, {"test_mode": False},
                   {"record_format": "both"}, {"record_format": "無い"}, {"record_dir": "<W>/ペナ記録"}, {"record_dir": "相対"}, {"record_dir": ""}, {"record_dir": "<W>/無い/所"},
                   {"barcode_mode": "font"}, {"barcode_mode": "svg"}, {"barcode_mode": "?"}, {"barcode_font_family": "A'B\"<c>"}, {"barcode_font_family": None},
                   {"label_offset_x_mm": "1.5", "label_offset_y_mm": -2}, {"label_offset_x_mm": "x"}, {"label_offset_x_mm": 999}, {"label_scale_pct": "101.5"}, {"label_scale_pct": 0},
                   {"access_timeout_sec": "30"}, {"access_timeout_sec": "3.5"}, {"access_timeout_sec": -1}, {"material_refresh_sec": 0}, {"db_idle_close_sec": 5}, {"db_busy_timeout_ms": 4000},
                   {"prefer_access": False}, {"material_csv_file": "<W>/pena/無い.csv"}, {"material_db_file": "<W>/pena/master.sqlite3"}, {"label_stock_id": "a4-1x2"},
                   {"label_stock_file": "<W>/無い.json"}, {"kataban_csv_file": "<W>/pena/型番.csv"}, {"size_master_file": "<W>/無い.json"}, {"size_master_file": ""}, {"aim_ref_path": "<W>/pena"},
                   {"debug_print_path": "<W>/pena"}):
        save(values)
    look()
    for key in ("record_dir", "material_db_file", "material_csv_file", "kataban_csv_file", "size_master_file", "aim_ref_path", "label_stock_file", "line_name", "無い", "", None):
        for value in ("", "<W>/pena", "<W>/pena/master.sqlite3", "<W>/無い/所", '"<W>/pena"', None, 5):
            do("settings/check-path", {"key": key, "value": value})
    for key, path in (("kataban_csv_file", "<W>/pena/型番.csv"), ("kataban_csv_file", "<W>/pena/型番.csv"), ("material_csv_file", "<W>/pena/見本.csv"), ("material_csv_file", ""),
                      ("material_csv_file", "<W>/pena"), ("無い", "<W>/x.csv"), (None, None)):
        do("settings/csv-sample", {"key": key, "path": path})
        do("settings/csv-sample", {"key": key, "path": path, "password": PW})
    for values in ({}, None, {"material_db_file": "<W>/pena/master.sqlite3"}, {"material_db_file": "<W>/無い.sqlite3"}, {"material_csv_file": "<W>/pena/見本.csv", "material_db_file": ""}):
        do("settings/test-master", {"values": values})
        do("settings/test-master", {"values": values, "password": PW})
    # 出すサイズ・足すサイズ
    for sizes in ([1, 2, 5], ["1", "2"], [], None, "x", [99], [1, "x"], {"1": True}):
        do("settings/visible-sizes", {"sizes": sizes})
        do("settings/visible-sizes", {"sizes": sizes, "password": PW, "screenId": "pa"})
        out.append(get("ペ4", "/pena/", live=True))
    for t, w, k, s, n in (("1.2", "45.5", "KX", "x", "備考"), ("1.2", "45.5", "KX", "x", ""), ("0.8", "53.5", "K<Y>", "", ""), ("", "1", "", "", ""), ("x", "1", "K", "", ""), (1.5, 80, "K", "s", None),
                          ("1.0", "73", "K", "", ""), ("9999", "1", "K", "", ""), ("1", "2", "あ" * 60, "い" * 60, "う" * 300)):
        body = {"thickness": t, "width": w, "kataban": k, "symbol": s, "note": n}
        do("settings/size-add", body)
        do("settings/size-add", {**body, "password": PW, "screenId": "pa"})
    look()
    # 共有が切れているあいだ・ほかのプログラムが掴んでいるあいだに足す → 断る。戻ったら足せる
    here, off, held = (lambda w: w / "pena" / "master.sqlite3"), (lambda w: w / "pena" / "よけた.sqlite3"), {}
    more = {"thickness": "1.7", "width": "61.5", "kataban": "KCUT", "password": PW, "screenId": "pa"}
    out.append(post("ペ4", top + "settings/size-add", more, live=True, before=lambda w: move(here(w), off(w))))

    def hold(world):
        move(off(world), here(world))
        held[world] = sqlite3.connect(here(world), timeout=30)
        held[world].execute("BEGIN IMMEDIATE")
    out.append(post("ペ4", top + "settings/size-add", more, live=True, before=hold))
    out.append(post("ペ4", top + "settings/size-add", more, live=True, before=lambda w: held.pop(w).close()))
    do("select-size", {"current": {"selectedOb": 0, "tip": "TIP1000"}, "obIdx": 91})
    out.append(get("ペ4", "/pena/labels", query={"ob": "91,92"}, live=True))
    # 印刷位置の補正
    for body in ({}, {"mode": "nudge", "dx": 0.5}, {"mode": "nudge", "dx": "x"}, {"mode": "nudge", "dy": -99}, {"mode": "nudge", "dscale": 0.5}, {"mode": "measure", "spanX": "180", "spanY": 250},
                 {"mode": "measure", "spanX": 1}, {"mode": "measure", "crossX": "10.5", "crossY": 11}, {"spanX": "179.5", "spanY": "250.5", "crossX": 9, "crossY": 12}, {"mode": "無い"}, {"mode": "reset"}):
        do("label/align", body)
        do("label/align", {**body, "password": PW, "screenId": "pa"})
        out.append(get("ペ4", "/pena/labels/calibration", live=True))
        out.append(get("ペ4", "/pena/labels/print", query={"ob": 1, "guides": 1}, live=True))
    # 配布設定
    for body in ({}, {"password": "違う"}, {"password": PW}, {"password": PW, "items": []}, {"password": PW, "items": ["line_name", "無い"]}, {"password": PW, "items": ["material_db_file", "record_format"]}):
        for name in ("export", "reapply", "remove"):
            do("settings/distribution/" + name, body)
        do("settings/distribution/export", {**body, "items": ["material_db_file", "test_mode"]})
        look()
    for body in ({}, {"password": "違う"}, {"password": PW, "out": "相対/場所"}, {"password": PW, "out": "<アプリ>/dist"}):
        do("settings/distribution/build", body)
    do("settings/distribution/export", {"password": PW, "items": ["material_db_file", "record_format"]})
    out += held_open("ペ4", top + "settings/distribution/remove", {"password": PW}, ("pena", "dist"))
    # 記録の保存先の途中がファイル(作れない)。作業は止めず、理由だけを出す
    save({"record_dir": "<W>/pena/master.sqlite3/下"})
    do("label/align", {"mode": "nudge", "dx": 0.5, "password": PW, "screenId": "pa"})
    look()
    save({"line_name": "消える"})
    do("settings/reset", {"password": PW, "screenId": "pa"})
    look()
    do("shutdown", {}, headers=NO)
    return out


# ------------------------------------------------------------------ 資2・資3・資4 資材計算
#: 資材計算の取り込み元(照合データの規則・受注と、作り物の名簿)。中身は1回だけ組む
MADE: dict = {}
STAFF = [("1", "試一", "A班", "甲", "しいち", "機側"), ("2", "試二", "A班", "乙", "しに", "機側"), ("3", "試三", "B班", "丙", "しさん", "機側"), ("4", "試四", "B班", "丁", "しよん", "事務"),
         ("5", "", "", "", "", "機側"), ("6", "試一", "B班", "戊", "しいち", "機側")]


#: 実績の形式(LS4LOT 以外の名前)で、外径と検入数に要る列
BOX_COIL = ("ﾛｯﾄ番号", "BOX実績_作業開始_日付", "BOX実績_ｺｲﾙ内径", "BOX実績_ｺｲﾙ肉厚", "BOX実績_枚本数")


def material_tables() -> dict:
    """表の名前 → (取り込み元の列, 行)"""
    if not MADE:
        sys.path += [str(BEFORE), str(BEFORE / "tools")]        # 作り物の行は、前の版の部品から
        with mock.patch.dict(os.environ):       # この部品は置き場所の環境変数を書き換える。試験の世界へ漏らさない
            import rust_golden
        from modules.packing_material_calculation.coil_tool import import_specs
        conn = rust_golden.material_db()
        for name, spec in {**import_specs.MASTER_IMPORT_SPECS, **import_specs.LOT_IMPORT_SPECS}.items():
            rows = conn.execute(f"SELECT {', '.join(chr(34) + c[0] + chr(34) for c in spec)} FROM {name} ORDER BY rowid").fetchall()
            MADE[name] = ([c[1] for c in spec], STAFF if name == "班員名簿" else [tuple(r) for r in rows])
        conn.close()
    return MADE


def material_master(path, *, without=(), change=None, mtime=MTIME) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.unlink(missing_ok=True)
    conn = sqlite3.connect(path)
    for name in ("包装仕様", "パレット", "リプラサイズ", "班員名簿"):
        columns, rows = material_tables()[name]
        if name in without:
            continue
        kind = lambda c: "REAL" if name in ("パレット", "リプラサイズ") and c not in ("種類", "新記号", "長さ") else "TEXT"        # noqa: E731
        conn.execute(f'CREATE TABLE "{name}" ("ID" INTEGER PRIMARY KEY, {", ".join(f"{chr(34)}{c}{chr(34)} {kind(c)}" for c in columns)})')
        conn.executemany(f'INSERT INTO "{name}" VALUES (NULL, {", ".join("?" * len(columns))})', rows)
    for sql in change or ():
        conn.execute(sql)
    conn.commit()
    conn.close()
    os.utime(path, (mtime, mtime))


def material_lots(folder, *, hiki=None, odr=None, mtime=MTIME) -> None:
    for name, file, rows in (("仕掛引当", "SIKAHIKI", hiki), ("仕掛受注", "SIKAODR", odr)):
        columns, given = material_tables()[name]
        source(folder / f"{file}.sqlite3", columns, given if rows is None else rows, mtime=mtime)


def material_start(world) -> None:
    material_master(world / "material" / "master" / "梱包資材マスタ.sqlite3")
    material_lots(world / "material" / "lot")


MASTER_FILE = Path("material") / "master" / "梱包資材マスタ.sqlite3"
LOT_FOLDER = Path("material") / "lot"


def material_sql(world, sql, *params, path=MASTER_FILE) -> None:
    conn = sqlite3.connect(world / path, timeout=30)
    with conn:
        conn.execute(sql, params)
    conn.close()


def material_steps() -> list:
    api, out = "/material/api/", []

    def do(path, body=None, part="資2", **kw):
        out.append(post(part, api + path, {} if body is None else body, **kw))

    def see(path, part="資2", **kw):
        out.append(get(part, api + path, **kw))

    def pages(**kw):
        for name in ("calc", "checklist", "order", "settings"):
            out.append(get("資2", "/material/" + name, live=True, **kw))
            kw = {}
    lots, orders = material_tables()["仕掛引当"][1], material_tables()["仕掛受注"][1]
    want = {"LOT": lots[0][0]}

    # 画面の受付(合言葉は要らない)
    for body in ({}, {"screen": ""}, {"screen": APP_SCREEN}, {"screen": APP_SCREEN}, {"screen": "other"}, {"screen": "other", "takeover": True}, {"screen": APP_SCREEN, "takeover": 1}):
        do("screen/claim", body, live=True)
    see("screen", live=True)
    see("screen", query={"screen": APP_SCREEN}, live=True)
    see("screen", query={"screen": "other"}, live=True)
    for headers in ({"X-App-Screen": "other"}, {"X-App-Screen": ""}, NO, BAD, CROSS):
        do("calc/lot", want, headers=headers, live=True)
        see("calc", headers=headers, live=True)
        see("settings", headers=headers, live=True, part="資4")
        out.append(get("資3", "/material/report/checklist", headers=headers, live=True))
    do("screen/release", {"screen": "other"}, live=True)
    for body in ({"screen": APP_SCREEN}, {"screen": APP_SCREEN, "hidden": True}, {"screen": APP_SCREEN, "hidden": False}, {"screen": "other"}, {}):
        out.append(post("資2", api + "alive", body, live=True))
    out += [get("資2", p, live=True, ours=p == "/material/") for p in ("/material/", "/material/無い", api + "無い", "/material/calc/")]
    out += [Step("資2", "GET", api + p, live=True, ours=False) for p in ("calc/lot", "checklist/add")]
    pages()

    # 計算: 名簿に無い・形の違う入力から
    see("calc")
    for body in ({}, {"LOT": ""}, {"LOT": "無いロット"}, {"LOT": 5}, {"LOT": None}, {"LOT": f"　{want['LOT'].lower()} "}, want):
        do("calc/lot", body)
    for body in ({}, {"受注番号": ""}, {"受注番号": "無い"}, {"受注番号": f" {lots[0][1]} "}):
        do("calc/order", body)
    do("calc/run")
    for body in ({"検入数": "x"}, {"検入数": "2.5"}, {"検入数": "0"}, {"検入数": "-3"}, {"検入数": " 12 "}, {"検入数": 12}, {"外径": "980"}, {"外径": "980.000"}, {"外径": "１００"}, {"外径": ""},
                 {"外径": "900.5", "積数": "3"}, {"積数": "2.5"}, {"積数": "x"}, {"積数": ""}, {"検入数": "1e2"}, {"検入数": None}, {"検入数": True}, {}):
        do("calc/input", body)
    do("calc/weight")
    do("calc/clear")
    do("calc/weight")
    do("calc/run")
    do("calc/restack")
    do("calc/burr", {"上本数": "1", "下本数": "2"})
    # 全部の受注を、いくつかの検入数・外径・積数で
    for n, (lot_no, order_no, *_) in enumerate(lots):
        order = next(o for o in orders if o[0] == order_no) if any(o[0] == order_no for o in orders) else None
        do("calc/lot", {"LOT": lot_no})
        do("calc/order", {"受注番号": order_no})
        do("calc/run")
        for count, outer in (("1", ""), ("7", "950"), ("24", str(order[13] if order else 900)), ("61", "1100.25"), ("3", "2500"))[: 5 if n % 3 == 0 else 3]:
            do("calc/input", {"検入数": count, "外径": outer} if outer else {"検入数": count})
            do("calc/run")
            do("calc/weight")
            for stack in ("2", "5")[: 1 + n % 2]:
                do("calc/input", {"積数": stack})
                do("calc/restack")
            do("calc/burr", {"上本数": "1", "下本数": "2"})
            do("calc/burr/transfer", {"上本数": 2, "下本数": "2"})
        do("calc/input", {"検入数": "8"})                         # 計算の結果が消える

    # チェックリスト
    def add(body=None, **kw):
        do("checklist/add", body, part="資3", live=True, **kw)

    def one(n, count="24", outer="980"):
        do("calc/lot", {"LOT": lots[n][0]})
        do("calc/order", {"受注番号": lots[n][1]})
        do("calc/input", {"検入数": count, "外径": outer})
        do("calc/run")
    see("checklist", part="資3")
    add()
    one(3)
    add()                                                          # 担当者が決まっていない
    do("order/build", part="資3")
    for body in ({"worker": "無い人"}, {"worker": "試四"}, {"line": "無い"}, {"worker": "試一"}, {"line": "LS4"}, {"auto_import": False}, {"auto_import": 1}, {}, {"無い": 1}, {"line": None}, {"worker": None}, {"worker": "試二"}):
        do("settings", body, part="資4", live=True)
    for body in ({"行番号": "x"}, {"行番号": 0}, {"行番号": 16}, {"行番号": "3"}, {"行番号": None, "サイズ確定": True}, {}, {"行番号": 3, "サイズ確定": "1"}):
        add(body)
    for n in range(4, 20):
        one(n, "13" if n % 2 else "48", "1010" if n % 3 else "860")
        add({"サイズ確定": n % 4 == 0})
    see("checklist", part="資3", live=True)
    pages()
    report = lambda name, **kw: out.append(get("資3", f"/material/report/{name}", live=True, **kw))        # noqa: E731
    report("checklist")
    report("order")
    see("order", part="資3", live=True)
    do("order/commit", part="資3", live=True)
    for body in ({}, {"LOTで分ける": True}, {"確認済み": True}, {"LOTで分ける": False}, {"確認済み": 1, "LOTで分ける": "x"}):
        do("order/build", body, part="資3", live=True)
        report("order")
    do("order/commit", part="資3", live=True)
    do("order/commit", part="資3", live=True)
    see("order", part="資3", live=True)
    see("order/history", part="資3", live=True)
    for body in ({}, {"確認済み": True}):                           # 2週間以内の重なり
        do("order/build", body, part="資3", live=True)
    for body in ({}, {"行番号": "x"}, {"行番号": 3}, {"行番号": "5"}, {"行番号": 99}):
        do("checklist/clear-row", body, part="資3", live=True)
    report("order")
    do("order/build", part="資3", live=True)
    out.append(get("資3", "/material/report/order", live=True, before=lambda w: material_sql(w, "DELETE FROM 発注チェックリスト WHERE 行番号 = 1", path=Path("material") / "coil_tool.db")))
    see("order", part="資3", live=True)
    do("order/build", part="資3", live=True)
    out.append(post("資3", api + "order/commit", {}, live=True, before=lambda w: material_sql(w, "DELETE FROM 発注チェックリスト WHERE 行番号 = 2", path=Path("material") / "coil_tool.db")))
    add()
    do("checklist/clear", part="資3", live=True)
    see("checklist", part="資3")
    do("order/build", part="資3", live=True)
    report("checklist")
    pages()

    # 取り込み元が変わる: 小さい表はその場で取り込み直す・台帳は知らせるだけ・計算のあとに変わったら積まない
    one(3)
    see("ribbon", part="資4", live=True, before=lambda w: material_master(w / MASTER_FILE, change=["UPDATE 包装仕様 SET 緩衝材 = ''", "UPDATE 班員名簿 SET 担当ライン = '機側' WHERE ID = 4"], mtime=MTIME + 1))
    add()
    do("calc/run", live=True)
    add()
    out.append(post("資2", api + "calc/run", {}, live=True, before=lambda w: material_lots(w / LOT_FOLDER, hiki=lots[:20], odr=[o for o in orders if o[0] != lots[3][1]], mtime=MTIME + 2)))
    see("ribbon", part="資4", live=True)
    pages()
    do("ribbon/import-lot", part="資4", live=True)
    do("calc/run", live=True)                                      # 受注が無くなった
    do("calc/order", {"受注番号": lots[3][1]}, live=True)
    see("ribbon", part="資4", live=True)
    do("calc/lot", {"LOT": lots[25][0]}, live=True)
    out.append(post("資4", api + "ribbon/import-lot", {}, live=True, before=lambda w: material_lots(w / LOT_FOLDER, odr=[(o[0], *o[1:3], 3.5, *o[4:]) for o in orders], mtime=MTIME + 3)))
    one(5)
    out.append(post("資2", api + "calc/run", {}, live=True, before=lambda w: (material_lots(w / LOT_FOLDER, mtime=MTIME + 4), time.sleep(0.1))))
    do("ribbon/import-lot", part="資4", live=True)
    do("calc/run", live=True)

    # 設定: 見る・確かめる・置き場所
    def put(path, body=None, **kw):
        do("settings" + path, body, part="資4", live=True, **kw)
    see("settings", part="資4", live=True)
    path_keys = ("master_db_dir", "lot_db_dir", "lot_db_dir_2", "lot_db2_file_hiki", "lot_db2_file_odr", "konpo_db_dir", "konpo_db_file", "lot_db2_file_ls4")
    put("/probe")
    for value in ("", "<W>/material/master", "<W>/material/lot", "<W>/無い", "<W>/material/master/梱包資材マスタ.sqlite3", "SIKAHIKI", "a/b", "名前?.db", "LS4LOT", "実績_LS4", "data", "<W>/local", None, 5):
        put("/probe", {k: value for k in path_keys})
    put("/probe", {"lot_db_dir_2": "<W>/material/lot", "lot_db2_file_hiki": "SIKAHIKI", "lot_db2_file_odr": "SIKAHIKI.sqlite3", "lot_db2_file_ls4": "SIKAODR"})
    for path, body in (("", {"master_db_dir": "x"}), ("/group", {"group": "master"}), ("/group", {"group": "無い"}), ("/group", {}), ("/group/reset", {"group": "lot"}), ("/group/reset", {}), ("/reset", {"key": "lot_db_dir"}),
                       ("/reset", {"key": "line"}), ("/distribution/export", {"items": []}), ("/distribution/reapply", {}), ("/distribution/remove", {}), ("/group", {"group": "lot", "values": [1]})):
        put(path, body)                                            # 認証の前

    # マスタ管理の認証
    def master(path, body=None, **kw):
        do("master/" + path, body, part="資4", live=True, **kw)

    def browse(**query):
        see("master/browse", part="資4", live=True, query=query)
    see("master/auth/state", part="資4", live=True)
    browse(table="包装仕様")
    master("row/save", {"table": "包装仕様", "key": 1, "values": {"緩衝材": "HB"}})
    for body in ({}, {"password": "違う"}, {"password": PW}, {"close": True}, {"password": PW}):
        master("auth", body)
    browse()
    for table in ("包装仕様", "パレット", "リプラサイズ", "班員名簿", "パレット種類_外径条件", "無い表"):
        browse(table=table)
        browse(table=table, q="1", sort="ID", sort_dir="desc")
        browse(table=table, sort="種類", sort_dir="asc")
    browse(table="包装仕様", q="1C1%")
    browse(table="包装仕様", q="ｲｽﾞ", sort="無い列")
    spec, pallet, sizes, cond = "包装仕様", "パレット", "リプラサイズ", "パレット種類_外径条件"
    for body in ({"table": spec, "key": 1, "values": {"緩衝材": "HB", "包装仕様NO": "1C0113"}}, {"table": spec, "key": 1, "values": {}}, {"table": spec, "key": 9999, "values": {"緩衝材": "HB"}},
                 {"table": spec, "key": 1, "values": {"包装仕様NO": ""}}, {"table": spec, "key": 1, "values": {"無い列": "x"}}, {"table": pallet, "key": 2, "values": {"巾下限": "x"}},
                 {"table": pallet, "key": 2, "values": {"巾下限": "1,234.5", "巾上限": " 9 "}}, {"table": pallet, "key": "2", "values": {"巾下限": ""}}, {"table": "無い", "key": 1, "values": {"a": 1}},
                 {"table": spec, "values": {"緩衝材": "HB"}}, {"table": "班員名簿", "key": 1, "values": {"苗字": "x"}}, {"table": spec, "key": 3, "values": {"緩衝材": "同じ"}, "q": "1C01", "sort": "包装仕様NO", "sort_dir": "desc"},
                 {"table": spec, "key": 2, "values": {"梱包単位_重量": "abc", "下本数": 3, "緩衝材": None}}):
        master("row/save", body)
    for body in ({"table": spec, "values": {"包装仕様NO": "9Z0001", "パレット": "スカシ"}}, {"table": spec, "values": {"包装仕様NO": "9Z0001"}}, {"table": spec, "values": {}}, {"table": spec},
                 {"table": sizes, "values": {"リプラ長さ": "1234", "長さ": "1234"}}, {"table": sizes, "values": {"リプラ長さ": ""}}, {"table": pallet, "values": {"種類": "スカシ", "巾下限": 1, "巾上限": 2, "丈下限": 3, "丈上限": 4, "新記号": "Z", "Ｗ": 5}},
                 {"table": "無い", "values": {"a": "1"}}, {"table": cond, "values": {"包装仕様No": "x"}}):
        master("row/add", body)
    for body in ({"table": sizes, "key": 9}, {"table": sizes, "key": 9}, {"table": sizes}, {"table": "無い", "key": 1}, {"table": spec, "key": "x"}):
        master("row/delete", body)
    for table in (spec, "無い", cond, cond):
        master("table/create", {"table": table})
    browse(table=cond)
    for body in ({"包装仕様No": "1C1103", "順番": "1", "外径_以上": "", "外径_以下": "900", "パレット種類": "スカシ"}, {"包装仕様No": "1C1103", "順番": "1.5", "パレット種類": "スカシ"},
                 {"包装仕様No": "1C1103", "順番": "2", "外径_以上": "900", "外径_以下": "800", "パレット種類": "スカシ"}, {"包装仕様No": "1C1103", "順番": "9", "パレット種類": "無い種類"}, {"包装仕様No": "", "順番": "9"}):
        master("row/add", {"table": cond, "values": body})
        master("row/save", {"table": cond, "key": 1, "values": body})
    pages()
    for n in (3, 5, 14):
        one(n)
    see("ribbon", part="資4", live=True)
    # 取り込み元を開けない・表が足りない・無い
    here, off = (lambda w: w / MASTER_FILE), (lambda w: w / "material" / "よけた.sqlite3")
    out.append(get("資4", api + "master/browse", query={"table": sizes}, live=True, before=lambda w: move(here(w), off(w))))
    master("row/save", {"table": spec, "key": 1, "values": {"緩衝材": "HB"}})
    master("table/create", {"table": cond})
    do("calc/run", live=True)
    pages(before=lambda w: material_master(here(w), without=("班員名簿", "パレット"), mtime=MTIME + 7))
    browse(table=pallet)
    master("row/add", {"table": pallet, "values": {"種類": "x"}})
    put("/import")
    put("/group", {"group": "master"}, before=lambda w: (here(w).write_bytes(b"x" * 5000), os.utime(here(w), (MTIME + 8, MTIME + 8))))
    out.append(post("資4", api + "settings/group", {"group": "master", "values": {"master_db_dir": ""}}, live=True, before=lambda w: (here(w).unlink(), move(off(w), here(w)))))

    # 置き場所を変える・第2パス・実績の形式
    def second(world):
        material_lots(world / "第2資材", hiki=[("X0000X1", lots[0][1], "2026-01-02"), (lots[0][0], "上書きしない", "")], odr=[("X-1", *orders[0][1:]), orders[1]])
        (world / "第2資材" / "別の引当.sqlite3").write_bytes((world / "第2資材" / "SIKAHIKI.sqlite3").read_bytes())
        source(world / "第2資材" / "実績_LS4.sqlite3", BOX_COIL, [("X0000X1", "2026-10-21 00:01:56", "508", "221.5", "17"), (lots[3][0], "2026-10-20 00:00:00", "508", "200", "9")], table="実績")
        source(world / "梱包課資材" / "実績_A.sqlite3", BOX_COIL, [(lots[4][0], "2026-10-20 00:00:00", "508", "190.25", "11"), (lots[4][0], "2026-10-21 00:00:00", "508", "x", "12"), (lots[5][0], "読めない", None, "150", "")], table="実績")
    for path, body in (("/group", {"group": "second", "values": {"lot_db_dir_2": "<W>/第2資材", "lot_db2_file_hiki": "a/b"}}), ("/group", {"group": "second", "values": {"lot_db_dir_2": "<W>/第2資材", "lot_db2_file_hiki": "別の引当", "lot_db2_file_ls4": "実績_LS4"}}),
                       ("/probe", {"lot_db_dir_2": "<W>/第2資材", "lot_db2_file_ls4": "実績_LS4", "konpo_db_dir": "<W>/梱包課資材", "konpo_db_file": "実績_A"}), ("/group", {"group": "konpo", "values": {"konpo_db_dir": "<W>/梱包課資材", "konpo_db_file": "実績_A"}}),
                       ("/group", {"group": "lot", "values": {"lot_db_dir": " <W>/material/lot "}}), ("", {"lot_db_dir": "<W>/無い", "lot_db2_file_odr": "x?y"}), ("", {"master_db_dir": "<W>/material/master", "line": "LS4"})):
        put(path, body, before=second if path == "/group" and "a/b" in str(body) else None)
        see("settings", part="資4", live=True)
        see("ribbon", part="資4", live=True)
    do("calc/lot", {"LOT": "X0000X1"}, live=True)
    do("calc/order", {"受注番号": lots[0][1]}, live=True)
    do("calc/run", live=True)
    for n in (0, 3, 4, 5):
        one(n, "", "")
    put("/import")
    put("/import")
    # 第1パスに届かない → 第2パスで入れ替えない。無い → 第2パスへ移る
    put("/import", before=lambda w: (w / LOT_FOLDER).rename(w / "切れた資材"))
    see("ribbon", part="資4", live=True)
    put("/import", before=lambda w: ((w / "切れた資材").rename(w / LOT_FOLDER), (w / LOT_FOLDER / "SIKAODR.sqlite3").unlink()))
    see("settings", part="資4", live=True)
    pages()
    put("/import", before=lambda w: source(w / LOT_FOLDER / "SIKAODR.sqlite3", material_tables()["仕掛受注"][0][:8], [o[:8] for o in orders], mtime=MTIME + 9))
    put("/import", before=lambda w: source(w / LOT_FOLDER / "SIKAODR.sqlite3", material_tables()["仕掛受注"][0][1:], [o[1:] for o in orders], mtime=MTIME + 10))
    for group in ("second", "konpo", "lot"):
        put("/group/reset", {"group": group})
    put("/reset", {"key": "master_db_dir"})

    # 共有のマスタをほかのプログラムが掴んでいるあいだは、直せないと断る。離れたら同じ頼みが通る
    held: dict = {}

    def hold(world):
        held[world] = sqlite3.connect(here(world), timeout=30, isolation_level=None)
        held[world].execute("BEGIN IMMEDIATE")
    edit = {"table": spec, "key": 1, "values": {"緩衝材": "待ち"}}
    master("row/save", edit, before=hold)
    master("row/save", edit, before=lambda w: held.pop(w).close())

    # 配布設定
    for path, body in (("export", {"items": "x"}), ("export", {"items": []}), ("export", {"items": ["無い"]}), ("export", {"items": ["master_db_dir", "line", "lot_db_dir"]}), ("reapply", {}), ("export", {}), ("remove", {}), ("reapply", {}), ("remove", {})):
        put("/distribution/" + path, body)
        see("settings", part="資4", live=True)
    put("/distribution/export", {"items": ["master_db_dir", "line", "lot_db_dir"]})
    out += held_open("資4", api + "settings/distribution/remove", {}, ("material", "dist"), headers={"X-App-Screen": APP_SCREEN})
    put("/distribution/remove")

    # パスワードを変える(全ライン)。変えたら閉まる
    for body in ({}, {"current": "違う", "new": "abcd", "confirm": "abcd"}, {"current": PW, "new": "ab", "confirm": "ab"}, {"current": PW, "new": "abcdef", "confirm": "x"}, {"current": PW, "new": PW, "confirm": PW}, {"current": PW, "new": "新しいのA1", "confirm": "新しいのA1"}):
        master("password", body)
    see("master/auth/state", part="資4", live=True)
    master("auth", {"password": PW})
    master("auth", {"password": "新しいのA1"})
    master("password", {"current": "新しいのA1", "new": PW, "confirm": PW})
    do("calc/clear", live=True)
    do("alive", {"screen": APP_SCREEN, "closing": True}, live=True)
    see("screen", query={"screen": APP_SCREEN}, live=True)
    do("screen/claim", {"screen": "other"}, live=True)
    pages()
    return out


def shell_steps() -> list:
    """統2・統3: 統合画面・心拍・止めてよいか・ログの画面・管理者以外停止(断りまで。出すのは `two_pcs`)"""
    out: list = []

    def see(path, part="統2", **kw):
        out.append(get(part, path, **kw))

    def do(path, body=None, part="統2", **kw):
        out.append(post(part, path, {} if body is None else body, **kw))
    here = lambda *names: (lambda w: w.joinpath(*names))                                    # noqa: E731
    for path in ("/", "/log", "/api/health", "/details/api/health", "/material/api/health", "/material/"):
        see(path, live=True, before=no_incidents)
    see("/", query={"go": 1}, live=True)
    see("/log", query={"embed": 1}, live=True)
    for path in ("/favicon.ico", "/details/", "/api/shutdown", "/api/control/stop", "/api/alive", "/api/log/settings", "/api/remote-stop/issue"):
        see(path, ours=path in ("/favicon.ico", "/details/"))
    # 心拍
    for body in ({}, {"client": "shell-1", "state": "visible", "reason": "timer"}, {"client": "shell-1", "state": "hidden", "reason": "hidden"},
                 {"client": "印刷", "state": "visible", "reason": "foreground"}, {"client": "印刷", "leaving": True, "reason": "x" * 30}, {"state": 1, "client": None},
                 {"client": "routes", "state": "hidden", "unsaved": "x", "fields": 3}, "x", 0):
        do("/api/alive", body, live=True)
    do("/api/alive", {}, headers=CROSS)
    do("/api/alive", {}, headers=NO, live=True)
    for body in ({"screen": SCREEN, "state": "visible", "reason": "foreground"}, {"screen": "other", "state": "hidden", "reason": "hidden"}, {},
                 {"screen": "other", "leaving": True}):
        do("/details/api/alive", body, live=True)
    for body in ({"screen": "other", "hidden": False}, {"screen": "無い", "hidden": True}, {}, {"screen": "無い", "closing": True}):
        do("/material/api/alive", body, live=True)
    # 止めてよいか
    for headers in (NO, BAD, CROSS):
        for path in ("/api/control/stop", "/api/shutdown", "/details/api/shutdown", "/material/api/shutdown", "/pena/api/shutdown", "/api/close-answer",
                     "/api/log/settings", "/api/log/distribution", "/api/client-log", "/api/remote-stop/issue", "/api/remote-stop/report"):
            do(path, {"force": True}, headers=headers)
        for path in ("/api/close-ask", "/api/log/status", "/api/log/incidents", "/api/log/incidents/E1", "/api/log/distribution", "/api/remote-stop/state",
                     "/api/remote-stop/overview"):
            see(path, headers=headers, live=headers is CROSS)
    see("/api/log/recent", headers=NO)
    typed = {"client": "routes", "state": "hidden", "unsaved": ["計算の入力", "計算の入力", 5, ""], "fields": [{"screen": "計算", "label": "外径", "value": "980"}, "x"]}
    do("/api/alive", typed, live=True)
    do("/api/control/stop")
    do("/api/control/stop", {"force": 0})
    do("/api/alive", {"client": "routes", "state": "hidden", "unsaved": [], "fields": []}, live=True)
    # 画面が開いているのに、だれも返事をしない
    see("/api/close-ask", query={"page": "p1"})
    for path in ("/api/shutdown", "/details/api/shutdown", "/pena/api/shutdown", "/material/api/shutdown"):
        do(path)
        see("/api/close-ask", query={"page": "p1"}, live=True)
    for body in ({"page": "p1", "seq": 1, "state": "working"}, {"page": "p1", "seq": "x", "state": "ok"}, {"page": "p1", "state": "はい"}, {"page": None, "seq": None, "state": "refused"},
                 {"page": "p9", "seq": 99, "state": "ok"}, {"page": "p1", "seq": 1.5, "state": "refused"}):
        do("/api/close-answer", body)
    do("/api/alive", {"client": "shell-1", "page": "p1", "leaving": True}, live=True)
    do("/api/control/stop")                                                                  # 止めてよい(止めるのは外枠)
    see("/api/close-ask", query={"page": "p2"})
    do("/api/alive", {"client": "shell-2", "page": "p2", "leaving": True}, live=True)
    # 管理者以外停止(出していないとき)
    for query in ({}, {"page": "p1"}):
        see("/api/remote-stop/state", "統3", query=query)
    for body in ({}, {"page": "p1", "labels": ["入力"], "fields": [{"label": "外径", "value": "1"}]}, {"page": 5, "labels": "x", "fields": {}}):
        do("/api/remote-stop/report", body, "統3")
    for body in ({}, {"notes": ["無い知らせ"]}, {"notes": "x"}):
        do("/api/remote-stop/notes-seen", body, "統3")
    see("/api/remote-stop/overview", "統3", live=True)
    for what in ("issue", "extend", "clear"):
        for body in ({}, {"password": "違う", "reason": "更新"}, {"password": None}, {"password": PW}):
            do(f"/api/remote-stop/{what}", body, "統3", live=True)                           # 断りの文に PC 名が入る
    do("/api/remote-stop/無い", {}, "統3", ours=False)
    # ログの画面
    see("/api/log/status", live=True)
    see("/api/log/distribution", live=True)
    for action in ("check", "save"):
        for folder in ("<W>/ログ2", "<アプリ>/中", "<W>/ファイル/下", "x" * 401, " ", None, 0, 12):
            do("/api/log/settings", {"action": action, "log_dir": folder}, live=True, before=lambda w: here("ファイル")(w).write_text("x"))
    see("/api/log/status", live=True)
    for days in (30, "90", "１２０", " 45 ", 13, 3651, "三十", 99.9, True, "", None, 180):
        do("/api/log/settings", {"log_dir": "<W>/ログ3", "keep_days": days}, live=True)
        see("/api/log/status", live=True)
    for body in ({"action": "無い"}, {"action": "export"}, {"action": "remove", "password": "違う"}, {"action": "reapply", "password": PW}, {"action": "export", "password": PW},
                 {"action": "export", "password": PW}):
        do("/api/log/distribution", body, live=True)
    do("/api/log/settings", {"action": "reset", "log_dir": "x"}, live=True)
    see("/api/log/distribution", live=True)
    do("/api/log/distribution", {"action": "reapply", "password": PW}, live=True)
    dist = here("dist", "common", "設定.json")
    out.append(get("統2", "/api/log/distribution", live=True, before=lambda w: broken_dist(w)))
    do("/api/log/distribution", {"action": "reapply", "password": PW}, live=True)
    out += held_open("統2", "/api/log/distribution", {"action": "remove", "password": PW}, ("dist", "common"))
    do("/api/log/distribution", {"action": "remove", "password": PW}, live=True)
    do("/api/log/distribution", {"action": "remove", "password": PW}, live=True)
    see("/api/log/distribution", live=True)
    do("/api/log/settings", {"action": "reset"}, live=True)
    # この PC の設定が読めない(壊れている)
    keep: dict = {}

    def spoil(w):
        path = w / "local" / "settings.json"
        keep[w] = path.read_bytes()
        path.write_text("{壊れ", encoding="utf-8")
    out.append(post("統2", "/api/log/settings", {"log_dir": "<W>/ログ3"}, live=True, before=spoil))
    do("/api/theme", {"theme": "dark"}, live=True)
    see("/", live=True)
    out.append(get("統2", "/api/log/status", live=True, before=lambda w: (w / "local" / "settings.json").write_bytes(keep.pop(w))))
    # 画面のエラー
    error = {"kind": "error", "module": "material", "message": "x is not defined", "source": "http://127.0.0.1/static/js/a.js?t=abc&v=1", "line": 3, "col": 9,
             "page": "/material/calc?t=abc", "action": "計算", "stack": "Error\n  at a.js:3"}
    see("/api/log/incidents", live=True, before=no_incidents)
    later = lambda w: time.sleep(1.02 - time.time() % 1)                                      # noqa: E731  一覧は秒の順。同じ秒の中の順は乱数
    for body in (error, error, {**error, "module": "x", "source": ""}, {}, {"kind": "offline", "page": "/pena/?token=abc", "count": 4, "message": "届かない"}, {"kind": "offline"}, [1]):
        do("/api/client-log", body, live=True, before=later)
    do("/api/client-log", {**error, "stack": "あ" * 9000}, live=True, before=later)
    see("/api/log/incidents", live=True)
    for eid in ("E1", "E20200101-000000-AAAA", "..", "<番号>"):
        see(f"/api/log/incidents/{eid}", live=True)
    for query in ({"only": "problems", "limit": 50}, {"only": "problems", "limit": "x"}):
        out.append(get("統2", "/api/log/recent", query=query, live=True, before=lambda w: today_log(w)))
    for _ in range(62):
        do("/api/client-log", {"kind": "offline", "page": "/"}, live=True)
    return out


def broken_dist(world) -> None:
    for path in world.rglob("common/設定.json"):
        path.write_text("{", encoding="utf-8")


def held_open(part, path, body, folder, headers=None) -> list:
    """Windows だけ: 中のファイルを誰かが開いているあいだに消す(「[WinError 32] …」)→ 閉じたら消せる。Linux は開いていても消せる"""
    if os.name != "nt":
        return []
    held: dict = {}

    def hold(world):
        held[world] = open(world.joinpath(*folder, "設定.json"), encoding="utf-8")            # noqa: SIM115
    return [post(part, path, body, headers=headers, live=True, before=hold),
            post(part, path, body, headers=headers, live=True, before=lambda w: held.pop(w).close())]


def no_incidents(world) -> None:
    """前の区切りで起こしたエラーの記録を片付ける(同じ秒の中の順は乱数なので、混ざると比べられない)"""
    for folder in [p for p in world.rglob("incidents") if p.is_dir()]:
        shutil.rmtree(folder)


def today_log(world) -> None:
    """今日のログを、作り物だけにする(ふだんの行は2つの側で順番も時間も違う)"""
    for path in (world / "logs").rglob("*.log"):
        lines = [f"2020/01/01 00:00:{i % 60:02d} | 試験 | {level} | {i} /x?t=abc" for i in range(80) for level in ("INFO", "WARNING", "ERROR")]
        path.with_suffix(".本物").write_bytes(path.read_bytes())
        path.write_text("\n".join(lines) + "\n", encoding="utf-8")


def dump_safe(path) -> str:
    try:
        conn = sqlite3.connect(f"file:{urllib.parse.quote(str(path))}?mode=ro", uri=True, timeout=5)
        try:
            return str(conn.execute("SELECT * FROM 整理記録").fetchall())
        finally:
            conn.close()
    except sqlite3.Error:
        return ""


def dump(world) -> str:
    """最後に、共有と手元の履歴の中身(時刻と「送った日」を除く)"""
    out = []
    for path, tables in ((world / "details" / "share" / "梱包明細履歴.sqlite3", None),
                         (world / "details" / "packing_details.db", ("明細履歴", "明細履歴_副番", "仕掛ロット", "仕掛ロット_実績", "仕掛引当",
                                                                     "仕掛受注", "仕掛当工程", "取り込み記録", "明細出力", "副番履歴", "明細スナップショット",
                                                                     "明細出力状態")),
                         (world / "足りない" / "梱包明細履歴.sqlite3", None)):
        if not path.exists():
            continue                                # --only で、その場面を通らなかった
        conn = sqlite3.connect(path)
        for name, sql in conn.execute("SELECT name, sql FROM sqlite_master WHERE sql IS NOT NULL ORDER BY name").fetchall():
            if tables and name not in tables:
                continue
            out.append(f"{path.name} {name}: {' '.join(sql.split())}")
            if sql.startswith("CREATE TABLE"):
                out += sorted(re.sub(TODAY(), "<いま>", re.sub(IDS, "<送信ID>", repr(r))) for r in conn.execute(f'SELECT * FROM "{name}"'))
        conn.close()
    # ペ1 が書くもの: 資材マスタの全部の表と、編集履歴の仕掛け。書く前の控えの数
    conn = sqlite3.connect(world / "pena" / "master.sqlite3")
    for name, sql in conn.execute("SELECT name, sql FROM sqlite_master WHERE sql IS NOT NULL ORDER BY name").fetchall():
        out.append(f"{name}: {sql}")
        if name == "資材マスタ編集履歴":         # 続けて直したときに秒が変わったかどうかだけの行は、比べない
            out += [repr(r) for r in conn.execute(f'SELECT * FROM "{name}" ORDER BY rowid')
                    if not (r[8] == "更新日時" and all(str(v).startswith("20") for v in r[9:11]))]
        elif sql.startswith("CREATE TABLE"):
            out += [repr(r) for r in conn.execute(f'SELECT rowid, * FROM "{name}" ORDER BY rowid')]
    conn.close()
    # 資2〜資4 が書くもの: 手元DB の全部の表と、梱包資材マスタ(設定・配布設定は下でまとめて)
    for path in (world / "material" / "coil_tool.db", world / MASTER_FILE):
        conn = sqlite3.connect(path)
        for name, sql in conn.execute("SELECT name, sql FROM sqlite_master WHERE sql IS NOT NULL ORDER BY name").fetchall():
            out.append(f"{path.name} {name}: {' '.join(sql.split())}")
            if sql.startswith("CREATE TABLE"):
                out += [repr(r) for r in conn.execute(f'SELECT rowid, * FROM "{name}" ORDER BY rowid')]
        conn.close()
    # 明5 が書くもの: 共有のマスタの2つの表・控え・この PC の設定・記録
    master = world / "details" / "share" / "梱包資材マスタ.sqlite3"
    conn = sqlite3.connect(master)
    for name, sql in conn.execute("SELECT name, sql FROM sqlite_master WHERE name IN ('梱包明細打ち出し', '資材マスタ編集履歴') ORDER BY name").fetchall():
        out += [f"{name}: {sql}"] + [repr(r) for r in conn.execute(f'SELECT rowid, * FROM "{name}" ORDER BY rowid')]
    conn.close()
    for path in sorted(p for p in world.rglob("*") if p.is_file() and (p.name in ("user_config.json", "梱包明細打ち出し.json", "はじめに読む.txt")
                                                                       or p.name.startswith("梱包明細記録_"))):
        out.append(f"{path.relative_to(world)}: " + patient(path.read_text, encoding="utf-8"))
    # ペ3・ペ4 が書くもの: 状態DB・この端末の設定・記録・配布設定・書き出した見本
    for path in sorted(p for p in world.rglob("*") if p.is_file() and "PackingPenaLabel" in p.parts or p.parent.name in ("ペナ記録", "pena") or "dist" in p.parts):
        if path.suffix in (".json", ".jsonl", ".csv", ".txt") and path.name != "instance.json":
            out.append(f"{path.relative_to(world)}: " + path.read_bytes().decode("utf-8", "replace"))
        elif path.suffix == ".sqlite3" and "PackingPenaLabel" in path.parts:
            conn = sqlite3.connect(path)
            for name, sql in conn.execute("SELECT name, sql FROM sqlite_master WHERE sql IS NOT NULL ORDER BY name").fetchall():
                out.append(f"{path.name} {name}: {' '.join(sql.split())}")
                if sql.startswith("CREATE TABLE"):
                    out += sorted(repr(r) for r in conn.execute(f'SELECT * FROM "{name}"'))
            conn.close()
    return "\n".join(out)


# ------------------------------------------------------------------ 送って集める
def exe_of(tree: Path) -> str:
    names = [tree / "src-tauri" / "target" / kind / name for kind in ("debug", "release") for name in ("coil-headless", "coil-headless.exe", "CoilPackingTools.exe")]
    found = [p for p in names if p.is_file()]
    if not found:
        raise SystemExit(f"前の版の coil-headless がありません: {tree}")
    return str(max(found, key=lambda p: p.stat().st_mtime))


#: Python が要らなくなったので書き換えた、説明書(統合画面)の2か所
REWRITTEN = [
    ('<tr><td class="msg">「Python が見つかりません(または起動できません)」</td><td>窓かブラウザに出ます。このPCに Python が入っていません。窓に出ている入れ方のとおりに入れてから、もう一度開いてください。</td></tr>',
     '<tr><td class="msg">「○○: 作業用フォルダを作れません」「作業用フォルダに書き込めません」</td><td>窓かブラウザに出ます。この PC の %LOCALAPPDATA% の下に、記録やデータを書けません。出ている場所を控えて伝えてください。</td></tr>'),
    ("タスクマネージャーで python を確かめて", "タスクマネージャーでコイル梱包ツール.exe を確かめて"),
]


class Side:
    def __init__(self, label: str, settings: dict) -> None:
        self.label = label
        self.root = BEFORE if label == "Python" else ROOT
        self.world = Path(tempfile.mkdtemp(prefix="cpt-routes-")).resolve()
        (self.world / "local").mkdir()
        (self.world / "local" / "settings.json").write_text(json.dumps(settings), encoding="utf-8")
        self.env = dict({**isolated_env(self.world), "USER": "routes", "USERNAME": "routes", "LOGNAME": "routes"},        # この PC のローカル領域も世界ごとに分ける(作業の記録の控えなど)
                        LOCALAPPDATA=str(self.world / "localappdata"), XDG_DATA_HOME=str(self.world / "localappdata"),
                        PACKING_DETAILS_EXPORT_DIR=str(self.world / "export"),
                        PACKING_DETAILS_LOT_DB_DIR=str(self.world / "lot"), PACKING_DETAILS_KONPO_DB_DIR=str(self.world / "konpo"),
                        PACKING_DETAILS_ADMIN_PASSWORD=PW, COIL_PACKING_TOOLS_ROOT=str(self.root))
        if label == "Python":
            self.env["COIL_PACKING_TOOLS_TEST_EXE"] = exe_of(BEFORE)
        master_db(self.world / "details" / "share")
        material_start(self.world)
        self.env["COIL_TOOL_KONPO_DB_DIR"] = str(self.world / "material" / "konpo")
        self.env["PPL_MATERIAL_DB"] = str(pena_db(self.world))
        self.run = None
        self.stamp = ""
        self.version = json.loads((Path(self.root) / "config" / "app.json").read_text(encoding="utf-8"))["version"]
        self.answers: dict = {}
        self.error = ""

    def normal(self, text: str) -> str:
        world = str(self.world)
        for form in (world.replace("\\", "\\\\\\\\"), world.replace("\\", "\\\\"), world):
            text = text.replace(form, "<W>")
        if self.stamp:                                                  # 中身の指紋は版ごとに違う(それが役目)
            text = text.replace(self.stamp, "<指紋>")
        if self.label == "Python":                                      # Python の版と場所は、この版には無い
            text = re.sub(r'(\\*)"python\1":\1"[^"]*",\1"python_exe\1":\1"[^"]*",', "", text)
            text = re.sub(r"<tr><th>Python</th>.*?</tr>", "", text)
        text = re.sub(r"(<tr><th>OS</th><td>)[^<]*", r"\1<OS>", text)
        # 隣 = 配布用フォルダの既定の場所。2つの版を別の深さに置いても比べられるように
        for root, mark in ((str(self.root), "<アプリ>"), (str(Path(self.root).parent), "<アプリの隣>")):
            for form in (json.dumps(root)[1:-1], root.replace("\\", "\\\\"), root):
                text = text.replace(form, mark)
        for form, mark in ((self.token, "<合言葉>"), (str(self.run.url or "").rstrip("/"), "<入口>")):
            text = text.replace(form, mark) if form else text               # 止まっている間は、どちらも空
        text = re.sub(r"\d{8}-\d{6}(?=\.csv)", "<時刻>", text)
        # 今日の時刻(作り物の行は過去の日付なので残る)
        text = re.sub(TODAY(), "<いま>", text)
        text = re.sub(IDS, "<送信ID>", text)
        text = re.sub(r"\d{8}_\d{6}(?=\.bak)", "<時刻>", text)
        text = re.sub(r"(serverPid: |\"pid\":)\d+", r"\1<番号>", text)
        text = re.sub(r'("idle_sec":)\d+', r"\g<1>0", text)
        text = re.sub(r"\?v=\d+\.\d+\.\d+-", "?v=<版>-", text)      # 版を上げるたびに見本が変わらないように
        text = text.replace(self.version, "<統合の版>")                       # この版は 2.0.0(前の版と区別するため)
        for old, new in REWRITTEN:                                      # 説明書で、わざと書き換えた文(ここに挙げたものだけ)
            text = text.replace(old, new) if self.label == "Python" else text
        text = re.sub(r'("elapsed":)[\d.]+', r"\1<秒>", text)
        text = re.sub(r"pbkdf2\$\d+\$[\w+/=]+\$[\w+/=]+", "<撹拌>", text)
        # JSON の読み取りの理由は、言語ごとの部品の英語の文(意味は同じ)
        text = re.sub(r"Expecting [\w ]+: line \d+ column \d+ \(char \d+\)|key must be a string at line \d+ column \d+|EOF while parsing [\w ]+ at line \d+ column \d+", "<JSON の理由>", text)
        # いま書いたファイルの更新時刻(作り物の時刻は決まった値なので残る)
        text = re.sub(r"(?<=\d:)(?:179|18\d|19\d)\d{16}(?=\|)", "<時刻>", text)
        text = re.sub(r"時計確認_\w+", "<時計>", text)
        text = re.sub(rf"(?<!\d){urllib.parse.urlsplit(self.run.url).port}(?!\d)", "<ポート>", text)
        text = re.sub(r'("uptime(?:Sec|_sec)?":)[\d.]+', r"\1<秒>", text)
        text = re.sub(r'("heldSince":")\d\d:\d\d:\d\d', r"\1<いま>", text)
        text = re.sub(r"AttributeError: [^\"\\]*(?:\\u\w{4}[^\"\\]*)*", "AttributeError: <理由>", text)
        text = re.sub(r'("when":")20\d\d/\d\d/\d\d \d\d:\d\d:\d\d', r"\1<いま>", text)
        text = re.sub(r'("beat":")\d\d:\d\d:\d\d', r"\1<いま>", text)
        text = re.sub(r"(・確かめた )\d\d:\d\d(?!:)", r"\1<いま>", text)
        text = re.sub(r"(>稼働 )\d+時間\d+分\d+秒", r"\1<長さ>", text)
        text = re.sub(r"((?:経過|最終応答) |<th>状態DB 無操作</th><td>)[\d.]+ 秒", r"\1<長さ> 秒", text)
        text = re.sub(r'("idleSec":)[\d.]+', r"\1<秒>", text)
        text = re.sub(r"(<th>プロセスID</th><td>)\d+", r"\1<番号>", text)
        return re.sub(r"E\d{8}-\d{6}-\w+", "<番号>", text)

    def send(self, step: Step) -> dict:
        headers = {"X-Tool-Token": self.token, "X-Tool-Screen": SCREEN, "X-App-Screen": APP_SCREEN, "Content-Type": "application/json", **step.headers}
        data = self.rows(json.dumps(step.body)).encode() if step.method == "POST" else None
        req = urllib.request.Request(self.run.url.rstrip("/") + step.path, data=data, method=step.method,
                                     headers={k: v for k, v in headers.items() if v})

        class Stay(urllib.request.HTTPRedirectHandler):
            def redirect_request(self, *a, **k):
                return None
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), Stay())
        try:
            res = opener.open(req, timeout=60)
        except urllib.error.HTTPError as exc:
            res = exc
        body = res.read()
        out = {"status": res.status, "headers": {k: self.normal(res.headers[k]) for k in HEADERS if res.headers[k]},
               "body": self.normal(body.decode("utf-8", "replace"))}
        made = self.world / "export"
        if made.is_dir():
            files = sorted(made.iterdir())
            if files:
                out["files"] = {self.normal(f.name): f.read_bytes().decode("utf-8", "replace") for f in files}
                shutil.rmtree(made)
        self.by_rust = res.headers.get("X-Answered-By") == "rust"
        return out

    def rows(self, text: str) -> str:
        """`<行N>` を、いまの No.N の行の番号に。`<W>` を試験のフォルダに"""
        text = text.replace("<W>", json.dumps(str(self.world))[1:-1]).replace(json.dumps("<アプリ>")[1:-1], json.dumps(str(self.root))[1:-1])
        if json.dumps("<行")[1:-1] not in text:
            return text
        conn = sqlite3.connect(self.world / "details" / "packing_details.db")
        for no, row in conn.execute("SELECT No, 管理番号 FROM 明細出力").fetchall():
            text = text.replace(json.dumps(f"<行{no}>")[1:-1], str(row))
        conn.close()
        return text

    def settle(self) -> None:
        """起動のときの裏の送りが終わるまで待つ(共有の履歴ができて、鍵が外れる)"""
        shared = self.world / "details" / "share"
        end = time.monotonic() + 60
        while "最後に整理した日" not in (dump_safe(shared / "梱包明細履歴.sqlite3")) or (shared / "梱包明細履歴.sqlite3.lock").exists():
            if time.monotonic() > end:
                raise RuntimeError("起動のときの履歴の送りが終わりません")
            time.sleep(0.1)

    def go(self, plan: list) -> None:
        try:
            self.run = exe_shell.Running(self.env, self.world)
            if self.run.wait_for("ready", "error").get("event") != "ready":
                raise RuntimeError(f"起動できません: {self.run.events}")
            self.token = exe_shell.page_token(self.run.url)
            self.stamp = re.search(r'"codeStamp": ?"(\w+)"', self.send(Step("準備", "GET", "/pena/api/health"))["body"]).group(1)
            # 裏に回った画面が1枚ある形にする(心拍が3分途切れると自動で終わり、遅い計算機では途中で居なくなった)
            self.send(Step("準備", "POST", "/api/alive", {"client": "routes", "state": "hidden"}))
            for i, step in enumerate(plan):
                if i == 1:
                    self.settle()
                if step.before:
                    step.before(self.world)
                started = time.monotonic()
                self.answers[i] = (self.send(step), self.by_rust)
                if time.monotonic() - started > 3:
                    print(f"  … {self.label} {step.name[:90]} {time.monotonic() - started:.1f}秒", flush=True)
            self.dump = self.normal(dump(self.world))
        except Exception as exc:                    # noqa: BLE001 - 別のスレッドなので、理由を持ち帰る
            self.error = f"{plan[len(self.answers)].name[:90] if len(self.answers) < len(plan) else '終わりの確かめ'} の前: {type(exc).__name__}: {exc}"
        finally:
            exe_shell.call(self.env, self.world, "--stop", "--force")
            self.run.proc.wait(timeout=60)
            self.log = self.normal("".join(p.read_text(encoding="utf-8", errors="replace") for p in (self.world / "logs").rglob("*.log")))
            shutil.rmtree(self.world, ignore_errors=True)


def together_pena() -> list:
    """2台(Python の版と Rust の版)が、1つの資材マスタへ同時に書く。どの変更も残り、だれが も取り違えない"""
    sides = [Side("Python", {"python_features": ["all"]}), Side("Rust", {})]
    master = sides[1].env["PPL_MATERIAL_DB"] = sides[0].env["PPL_MATERIAL_DB"]
    said: list = []
    gate = threading.Barrier(2)

    def work(side, row):
        try:
            side.run = exe_shell.Running(side.env, side.world)
            if side.run.wait_for("ready", "error").get("event") != "ready":
                raise RuntimeError(f"起動できません: {side.run.events}")
            side.token = exe_shell.page_token(side.run.url)
            gate.wait(timeout=90)
            for i in range(10):
                for at, values in ((row, {"単位質量": f"{side.label}-{i}"}), (None, {"梱包資材名": f"{side.label}-{i}"})):
                    got = side.send(post("ペ1", "/pena/api/master/save", {"table": "資材重量", "rowId": at, "values": values, "password": PW}))
                    if got["status"] != 200:
                        said.append(f"{side.label} {i}回目: {got['status']} {json.loads(got['body'])}")
                # サイズを足す(ペ4)も同じマスタに書く。台紙の番号が2台で重ならないこと
                size = {"thickness": f"{row + 2}.{i}", "width": f"{200 + row * 20 + i}", "kataban": f"KT{row}{i}"}
                got = side.send(post("ペ4", "/pena/api/settings/size-add", {**size, "password": PW}))
                if got["status"] != 200 or not json.loads(got["body"])["ok"]:
                    said.append(f"{side.label} サイズ {i}回目: {got['status']} {json.loads(got['body'])}")
        except Exception as exc:                    # noqa: BLE001
            said.append(f"{side.label}: {type(exc).__name__}: {exc}")
        finally:
            exe_shell.call(side.env, side.world, "--stop", "--force")
            side.run.proc.wait(timeout=60)
    threads = [threading.Thread(target=work, args=(side, i)) for i, side in enumerate(sides, 1)]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    conn = sqlite3.connect(master)
    names = {r[0] for r in conn.execute("SELECT 梱包資材名 FROM 資材重量")}
    after = [r[0] for r in conn.execute("SELECT 後 FROM 資材マスタ編集履歴 WHERE 操作 = '更新' AND 列 = '単位質量' ORDER BY rowid")]
    begun, nobody = (conn.execute(f"SELECT COUNT(*) FROM 資材マスタ編集履歴 WHERE {w}").fetchone()[0]
                     for w in ("操作 = '自動記録を開始'", "IFNULL(PC, '') = ''"))
    sizes = [r[0] for r in conn.execute("SELECT 管理番号 FROM ペナラベル追加サイズ WHERE 型番 LIKE 'KT%'")]
    if len(sizes) != 20 or len(set(sizes)) != 20 or any(n % 2 == 0 for n in sizes):
        said.append(f"足したサイズの台紙の番号: {sorted(sizes)}")
    fine = conn.execute("PRAGMA integrity_check").fetchone()[0]
    conn.close()
    want = {f"{side.label}-{i}" for side in sides for i in range(10)}
    if not want <= names or set(after) != want or len(after) != 20 or begun != 3 or nobody or fine != "ok":
        said.append(f"足した行 {len(want & names)}/20・更新の履歴 {len(after)}/20・記録の始まり {begun}・だれが無し {nobody}・{fine}")
    for side in sides:
        shutil.rmtree(side.world, ignore_errors=True)
    return said


def together_material() -> list:
    """2台(Python の版と Rust の版)が、1つの梱包資材マスタへ同時に書く(資4)。どの変更も残り、同じ行を2度足しても壊れない"""
    sides = [Side("Python", {"python_features": ["all"]}), Side("Rust", {})]
    sides[1].env["COIL_TOOL_MASTER_DB_DIR"] = sides[0].env["COIL_TOOL_MASTER_DB_DIR"]
    said: list = []
    gate = threading.Barrier(2)

    def work(side, row):
        try:
            side.run = exe_shell.Running(side.env, side.world)
            if side.run.wait_for("ready", "error").get("event") != "ready":
                raise RuntimeError(f"起動できません: {side.run.events}")
            side.token = exe_shell.page_token(side.run.url)
            side.send(post("資4", "/material/api/screen/claim", {"screen": APP_SCREEN}))
            side.send(post("資4", "/material/api/master/auth", {"password": PW}))
            gate.wait(timeout=90)
            for i in range(10):
                for path, body in (("save", {"key": row, "values": {"緩衝材": f"{side.label}-{i}"}}), ("add", {"values": {"包装仕様NO": f"{side.label}-{i}"}})):
                    got = side.send(post("資4", f"/material/api/master/row/{path}", {"table": "包装仕様", **body}))
                    if got["status"] != 200:
                        said.append(f"{side.label} {i}回目 {path}: {got['status']} {json.loads(got['body']).get('error')}")
        except Exception as exc:                    # noqa: BLE001
            said.append(f"{side.label}: {type(exc).__name__}: {exc}")
        finally:
            exe_shell.call(side.env, side.world, "--stop", "--force")
            side.run.proc.wait(timeout=60)
    threads = [threading.Thread(target=work, args=(side, i)) for i, side in enumerate(sides, 1)]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    conn = sqlite3.connect(sides[0].world / MASTER_FILE)
    names = [r[0] for r in conn.execute("SELECT 包装仕様NO FROM 包装仕様")]
    last = [r[0] for r in conn.execute("SELECT 緩衝材 FROM 包装仕様 WHERE rowid IN (1, 2) ORDER BY rowid")]
    fine = conn.execute("PRAGMA integrity_check").fetchone()[0]
    conn.close()
    want = [f"{side.label}-{i}" for side in sides for i in range(10)]
    if any(names.count(n) != 1 for n in want) or last != ["Python-9", "Rust-9"] or fine != "ok":
        said.append(f"足した行 {[names.count(n) for n in want]}・直した行 {last}・{fine}")
    for side in sides:
        shutil.rmtree(side.world, ignore_errors=True)
    return said


def material_kept() -> list:
    """作業の途中で強制に止める → 次に起こすと、作業がそのまま戻る(資2。作業も控えも Rust。統2 を戻した形では、控えを書くのは Python)"""
    said: list = []
    side = Side("Rust", {})
    lots = material_tables()["仕掛引当"][1]

    def up():
        side.run = exe_shell.Running(side.env, side.world)
        if side.run.wait_for("ready", "error").get("event") != "ready":
            raise RuntimeError(f"起動できません: {side.run.events}")
        side.token = exe_shell.page_token(side.run.url)
        side.send(post("資2", "/material/api/screen/claim", {"screen": APP_SCREEN}))

    def view():
        return json.loads(side.send(get("資2", "/material/api/calc"))["body"])["view"]
    try:
        up()
        for path, body in (("lot", {"LOT": lots[3][0]}), ("order", {"受注番号": lots[3][1]}), ("input", {"検入数": "24", "外径": "980"}), ("run", {})):
            side.send(post("資2", "/material/api/calc/" + path, body))
        before = view()
        # 控えを書くのは、管理者以外停止モードのときだけ
        asked = side.world / "material" / "master" / "管理者以外停止" / "コイル梱包ツール" / "お願い.json"
        asked.parent.mkdir(parents=True, exist_ok=True)
        for again in (False, True):                 # 戻した控えは外れる(2度目は、また止めたときの控え)
            asked.write_text(json.dumps({"active": True, "id": "試験", "pc": "試験", "created_at": time.time(), "expires_at": time.time() + 600}), encoding="utf-8")
            exe_shell.call(side.env, side.world, "--stop", "--force")
            side.run.proc.wait(timeout=60)
            asked.unlink(missing_ok=True)
            up()
            if view() != before or not before["result"]["台数"]:
                said.append(f"作業が戻らない({'2度目' if again else '1度目'}): {view()['input']} / {before['input']}")
    except Exception as exc:                        # noqa: BLE001
        said.append(f"{type(exc).__name__}: {exc}")
    finally:
        exe_shell.call(side.env, side.world, "--stop", "--force")
        side.run.proc.wait(timeout=60)
        shutil.rmtree(side.world, ignore_errors=True)
    return said


def up(side) -> None:
    side.run = exe_shell.Running(side.env, side.world)
    if side.run.wait_for("ready", "error").get("event") != "ready":
        raise RuntimeError(f"{side.label} を起動できません: {side.run.events}")
    side.token = exe_shell.page_token(side.run.url)


def put_away(*sides) -> None:
    for side in sides:
        if side.run is not None:
            exe_shell.call(side.env, side.world, "--stop", "--force")
            side.run.proc.wait(timeout=60)
        shutil.rmtree(side.world, ignore_errors=True)


def ending() -> list:
    """外から止める頼み → 画面に確かめる → 断る・時間切れのあとで閉じてよい。2つの形で同じか(統2)"""
    told: dict = {}

    def play(side):
        said = told[side.label] = []

        def answer(state, wait_first=0.0):
            """頼みが来るのを待って、画面の返事を送る"""
            end, seq = time.monotonic() + 20, 0
            while not seq and time.monotonic() < end:
                seq = json.loads(side.send(get("統2", "/api/close-ask", query={"page": "p"}))["body"])["seq"]
                time.sleep(0.05)
            time.sleep(wait_first)
            said.append((state, side.send(post("統2", "/api/close-answer", {"page": "p", "seq": seq, "state": state}))["body"]))
        try:
            up(side)
            side.send(post("統2", "/api/alive", {"client": "shell-1", "page": "p", "state": "visible"}))
            for path in ("/api/shutdown", "/material/api/shutdown"):
                hand = threading.Thread(target=answer, args=("refused",))
                hand.start()
                got = side.send(post("統2", path, {}))
                hand.join()
                said.append((path, got["status"], got["body"]))
            side.send(post("統2", "/api/alive", {"client": "shell-1", "page": "p", "state": "visible", "unsaved": ["入力"]}))
            said.append(("--stop", exe_shell.call(side.env, side.world, "--stop")[0]))                                       # 打ちかけがあるので 3
            side.send(post("統2", "/api/alive", {"client": "shell-1", "page": "p", "state": "visible", "unsaved": []}))
            hand = threading.Thread(target=answer, args=("working",))
            hand.start()
            got = side.send(post("統2", "/api/shutdown", {}))                                # 確かめている間に、待つのをあきらめる
            hand.join()
            said.append(("asking", got["status"], got["body"]))
            answer("ok")                                                                     # あとから「閉じてよい」→ 自分で止まる
            said.append(("終わり", side.run.proc.wait(timeout=60)))
        except Exception as exc:                        # noqa: BLE001
            said.append(f"{type(exc).__name__}: {exc}")
        finally:
            put_away(side)
    sides = [Side("Python", {"python_features": ["all"]}), Side("Rust", {})]
    threads = [threading.Thread(target=play, args=(s,)) for s in sides]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join()
    wrong = [] if told["Python"] == told["Rust"] else [f"答えが違う\n      Python: {told['Python']}\n      Rust:   {told['Rust']}"]
    if ("終わり", 0) not in told["Rust"] or ("--stop", 3) not in told["Rust"]:
        wrong.append(f"終わり方が違う: {told['Rust']}")
    return wrong


def two_pcs() -> list:
    """管理者以外停止(統3): 1台がお願いを出すと、もう1台が止まり、解除するまで起動しない。Python の版と混ざっていても同じか"""
    ALL = {"python_features": ["all"]}
    told: dict = {}

    def play(name, admin_set, other_set):
        said = told[name] = []
        admin, other = Side("管理者", admin_set), Side("ほか", other_set)
        conn = sqlite3.connect(admin.world / MASTER_FILE)
        with conn:
            conn.execute('CREATE TABLE "アクセス権限" ("ログインID" TEXT, "PC名" TEXT, "権限" TEXT, "有効" INTEGER)')
            conn.execute("INSERT INTO アクセス権限 VALUES ('', 'PC-ADMIN', 'L-1、Administrator', -1)")
        conn.close()
        other.env["COIL_TOOL_MASTER_DB_DIR"] = admin.env["COIL_TOOL_MASTER_DB_DIR"]
        admin.env.update(COMPUTERNAME="PC-ADMIN", USERNAME="kanri")
        other.env.update(COMPUTERNAME="PC-B", USERNAME="genba")

        def plain(text):
            text = re.sub(r"[0-9a-f]{32}", "<番号>", other.normal(admin.normal(text)))
            text = re.sub(r"-\d{8}-\d{6}(?=\.json)", "-<時刻>", text)
            text = re.sub(r"\d{2}/\d{2} \d{2}:\d{2}|\d{2}:\d{2}(:\d{2})?", "<時刻>", text)
            return re.sub(r'("[\w_]*(?:left|at|until|sec|_ago|_ms|pid|remaining)[\w_]*":)[\d.]+', r"\1<数>", text)

        def tell(side, what, answer):
            said.append((side.label, what, answer["status"], plain(answer["body"])))

        def ask(side, what, **body):
            tell(side, what, side.send(post("統3", f"/api/remote-stop/{what}", body)))

        def overview(what, until=lambda o: True):
            end = time.monotonic() + 90
            while True:
                got = admin.send(get("統3", "/api/remote-stop/overview"))
                if until(json.loads(got["body"])) or time.monotonic() > end:
                    return tell(admin, what, got)
                time.sleep(0.5)
        try:
            up(admin)
            up(other)
            ask(other, "issue", password=PW)                                                 # Administrator でない
            overview("2台とも動いている", lambda o: len(o["pcs"]) == 2)
            ask(admin, "clear", password=PW)
            ask(admin, "issue", password=PW, reason="更新のため")
            ask(admin, "issue", password=PW)
            end = time.monotonic() + 20
            while not json.loads(other.send(get("統3", "/api/remote-stop/state", query={"page": "p"}))["body"])["request"] and time.monotonic() < end:
                time.sleep(0.2)
            tell(other, "帯", other.send(get("統3", "/api/remote-stop/state", query={"page": "p"})))
            ask(other, "report", page="p", labels=["計算の入力"], fields=[{"screen": "計算", "label": "外径", "value": "980"}])
            code, text = exe_shell.call(other.env, other.world, "--stop")[:2]
            said.append(("ほか", "--stop", code, plain(str(text))))
            time.sleep(6)                                                                    # 打ちかけが残っている間は待つ
            tell(other, "帯2", other.send(get("統3", "/api/remote-stop/state", query={"page": "p"})))
            said.append(("ほか", "まだ動いている", other.run.proc.poll()))
            ask(other, "report", page="p", labels=[], fields=[])
            said.append(("ほか", "終わり", other.run.proc.wait(timeout=90)))
            overview("止まりました")
            other.run = exe_shell.Running(other.env, other.world)                            # お願いが出ている間は起動しない
            got = other.run.wait_for("ready", "error")
            said.append(("ほか", "起動", got.get("event"), got.get("code")))
            exe_shell.call(other.env, other.world, "--stop", "--force")
            other.run.proc.wait(timeout=90)
            ask(admin, "extend", password=PW)
            ask(admin, "clear", password="違う")
            ask(admin, "clear", password=PW)
            up(other)
            overview("解除のあと")
            # 強制で止めるとき、打ちかけは控えに残り、次の起動で知らせる
            ask(admin, "issue", password=PW)
            time.sleep(7)
            ask(other, "report", page="p", labels=["計算の入力"], fields=[{"screen": "計算", "label": "外径", "value": "980"}])
            said.append(("ほか", "--stop --force", exe_shell.call(other.env, other.world, "--stop", "--force")[0]))
            said.append(("ほか", "終わり", other.run.proc.wait(timeout=60)))
            ask(admin, "clear", password=PW)
            up(other)
            end = time.monotonic() + 20
            while not json.loads(other.send(get("統3", "/api/remote-stop/state"))["body"])["notes"] and time.monotonic() < end:
                time.sleep(0.2)
            got = other.send(get("統3", "/api/remote-stop/state"))
            tell(other, "知らせ", got)
            ask(other, "notes-seen", notes=json.loads(got["body"])["notes"])
            kept = [p for p in other.world.rglob("停止控え/**/*.json")]
            said.append(("ほか", "控え", [p.parent.name for p in kept]))
        except Exception as exc:                        # noqa: BLE001
            said.append(f"{type(exc).__name__}: {exc}")
        finally:
            put_away(admin, other)
    plays = [("Python だけ", ALL, ALL), ("Rust だけ", {}, {}), ("管理者だけ Rust", {}, ALL), ("ほかだけ Rust", ALL, {})]
    for pair in (plays[:2], plays[2:]):
        threads = [threading.Thread(target=play, args=p) for p in pair]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join()
    want, wrong = told["Python だけ"], []
    for name, got in told.items():
        if got != want:
            at = next((i for i, (a, b) in enumerate(zip(want, got)) if a != b), min(len(want), len(got)))
            wrong.append(f"{name}: {at}番目\n      Python: {want[at:at + 1]}\n      こちら: {got[at:at + 1]}")
    if [x for x in want if isinstance(x, str)] or ("ほか", "起動", "error", "data_unavailable") not in want or len(want) < 25:
        wrong.append(f"筋書きどおりに動いていない: {want}")
    return wrong


def together() -> list:
    """2台(Python の版と Rust の版)が、1つの共有へ同時に書く。どちらの変更も失われず、控えとマスタが同じ値で終わる"""
    sides = [Side("Python", {"python_features": ["all"]}), Side("Rust", {})]
    share = sides[0].world / "details" / "share"
    sides[1].env["PACKING_DETAILS_SHARED_DIR"] = str(share)
    said: list = []

    def work(side, no):
        try:
            side.run = exe_shell.Running(side.env, side.world)
            if side.run.wait_for("ready", "error").get("event") != "ready":
                raise RuntimeError(f"起動できません: {side.run.events}")
            side.token = exe_shell.page_token(side.run.url)
            side.send(Step("準備", "POST", "/details/api/screen/claim", {"screen": SCREEN}))
            gate.wait(timeout=90)
            for i in range(10):
                got = side.send(post("明5", "/details/api/settings/qa-mark", {"value": f"{side.label}-{i}", "password": PW}))
                if got["status"] != 200:
                    said.append(f"{side.label} {i}回目: {got['status']} {json.loads(got['body'])}")
        except Exception as exc:                    # noqa: BLE001
            said.append(f"{side.label}: {type(exc).__name__}: {exc}")
        finally:
            exe_shell.call(side.env, side.world, "--stop", "--force")
            side.run.proc.wait(timeout=60)
    gate = threading.Barrier(2)
    threads = [threading.Thread(target=work, args=(side, i)) for i, side in enumerate(sides)]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    conn = sqlite3.connect(share / "梱包資材マスタ.sqlite3")
    value = conn.execute("SELECT 設定文字列 FROM 梱包明細打ち出し WHERE ID = 1").fetchall()
    rows = conn.execute("SELECT 前, 後 FROM 資材マスタ編集履歴").fetchall()
    fine = conn.execute("PRAGMA integrity_check").fetchone()[0]
    conn.close()
    control = json.loads((share / "梱包明細打ち出し.json").read_text(encoding="utf-8"))
    if len(rows) != 20 or len({r[1] for r in rows}) != 20 or fine != "ok" or value != [(control["qa_mark"],)]:
        said.append(f"編集履歴 {len(rows)}行・マスタ {value}・控え {control.get('qa_mark')}・{fine}")
    left = [p.name for p in share.iterdir() if p.name.endswith((".lock", ".tmp"))]
    said += [f"残り物: {left}"] if left else []
    for side in sides:
        shutil.rmtree(side.world, ignore_errors=True)
    return said


def first_difference(want: str, got: str) -> str:
    at = next((i for i, (a, b) in enumerate(zip(want, got)) if a != b), min(len(want), len(got)))
    return f"{at}文字目\n      Python: …{want[max(0, at - 60):at + 120]!r}\n      こちら: …{got[max(0, at - 60):at + 120]!r}"


def text(answer: dict) -> str:
    return json.dumps(answer, ensure_ascii=False, sort_keys=True)


TICKING = re.compile(r'(\\"(?:remains|other_age)\\": ?)(\d+)')


def same_clock(want: str, got: str) -> str:
    """残り・経過の秒は、2つの側で測る時刻が少し違う。**10秒以内の差だけ**そろえる(0 と 0 でない、は違いのまま)"""
    theirs = iter(TICKING.findall(want))

    def fix(m):
        name, n = next(theirs, ("", ""))
        near = name == m[1] and abs(int(n) - int(m[2])) <= 10 and (name.startswith('\\"other') or bool(int(n)) == bool(int(m[2])))
        return name + n if near else m[0]
    return TICKING.sub(fix, got)


def pinned(answer: dict) -> dict:
    """見本に置く形。JSON は中身に開き、道の区切りを / にそろえる(Linux と Windows で同じ見本を使う)。"""
    def same(value):
        if isinstance(value, str) and ("<W>" in value or "<アプリ>" in value):
            return value.replace("\\", "/")
        if isinstance(value, dict):
            return {k: same(v) for k, v in value.items()}
        return [same(v) for v in value] if isinstance(value, list) else value
    out = dict(answer)
    if out["headers"].get("content-type") == "application/json":
        out["body"] = same(json.loads(out["body"]))
    # 画面の部品の指紋は、改行の形(Windows の取り出し)でも変わる。見本には置かず、並べて比べるときだけ見る
    return json.loads(re.sub(r"\?v=<版>-[0-9a-f]{8}", "?v=<版>", json.dumps(out, ensure_ascii=False)))


def log_shape(log: str) -> list:
    """道の行(要求1件ごとの行・断り)の形。時刻・印・掛かった時間を除く。"""
    rows = re.findall(r"\| (coil_packing_tools\.app|meisai\.\S+|modules\.packing_pena_label\.server|modules\.packing_pena_label\.app\.services\.master_admin|coil_tool\.\S+) \| (\w+) \| (.*?)(?: \[要求 R-\w+\])?$", log, re.M)
    keep = [r for r in rows if r[0] in ("meisai.data_sync", "meisai.import_specs") or re.search(r"^\"|^断り・失敗|^明細の履歴|^共有の履歴|^履歴から|^\[記録\]|^マスタ管理|^画面の色|拒否", r[2]) and "/api/health" not in r[2]]
    return sorted(re.sub(r"[\d.]+(ms|秒\))$|\d{8}-\d{6}", "#", f"{a} {b} {c}") for a, b, c in keep)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--before", required=True, help="前の版(既定ブランチ)の木")
    parser.add_argument("--only", default="")
    parser.add_argument("--show", type=int, default=80, help="違いを何件まで出すか")
    args = parser.parse_args()
    global BEFORE
    BEFORE = Path(args.before).resolve()
    only = {"": None, "資": ("資2", "資3", "資4"), "統2": ("統2", "統3")}.get(args.only, (args.only,))        # 資材計算は3つで1つの流れ
    plan = [s for s in steps() if only is None or s.part in only or s.part == "準備"]
    sides = [Side("Python", {"python_features": ["all"]}), Side("Rust", {})]
    threads = [threading.Thread(target=side.go, args=(plan,)) for side in sides]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    python, rust = sides
    for side in sides:
        if side.error:
            print(f"  NG {side.label}: {side.error}")
            return 1
    wrong = 0
    golden: dict = {}
    for i, step in enumerate(plan):
        (want, by_rust), (got, by_ours) = python.answers[i], rust.answers[i]
        kept = step.part != "準備" and not step.live and step.ours
        if kept:
            golden.setdefault(step.part, []).append([step.name, pinned(want)])
        problems = []
        if by_rust or not by_ours:
            problems.append("前の版は Python、この版は Rust が答えるはずが違う")
        if step.part != "準備" and text(want) != same_clock(text(want), text(got)):
            problems.append("Rust が違う: " + first_difference(text(want), same_clock(text(want), text(got))))
        if problems:
            wrong += 1
            if wrong <= args.show:
                print(f"  NG {step.part} {step.name}\n     " + "\n     ".join(problems))
    for part, rows in golden.items():
        path = GOLDEN / f"{part}.json"
        data = json.dumps(rows, ensure_ascii=False, indent=0) + "\n"
        if not path.is_file() or path.read_text(encoding="utf-8") != data:
            old = json.loads(path.read_text(encoding="utf-8")) if path.is_file() else []
            bad = "\n     ".join([f"{n}: {first_difference(text(a), text(b))}" for (n, a), (_, b) in zip(old, rows) if a != b][:5]) or "件数が違う"
            print(f"  NG {part} 置いてある見本と前の版の答えが違う: {bad}")
            wrong += 1
    if args.only in ("", "明2", "明3", "明4", "明5", "ペ1", "ペ3", "ペ4", "資", "統2"):
        if python.dump != rust.dump:
            wrong += 1
            print("  NG 共有・手元の履歴の中身が違う: " + first_difference(python.dump, rust.dump))
    if args.only in ("", "明5"):
        for why in together():
            wrong += 1
            print(f"  NG 2台が同時に右上の文字を変える: {why}")
    if args.only in ("", "ペ1"):
        # Linux では Python も Rust も書けないことがある: 書いている途中に控え(ファイルの写し)を取ると、写しを閉じたときに
        # 自分の鍵まで外れる(POSIX の決まり)。Windows の鍵は開いた口ごとなので外れない。現場は Windows だけなので、動きは変えない
        if os.name != "nt":
            print("  -- 2台が同時に資材マスタを直す: Windows だけで確かめます(理由は台帳の7章)")
        for why in together_pena() if os.name == "nt" else []:
            wrong += 1
            print(f"  NG 2台が同時に資材マスタを直す: {why}")
    if args.only in ("", "資"):
        for why in material_kept():
            wrong += 1
            print(f"  NG 強制で止めたあとに、資材計算の作業が戻る: {why}")
        for why in together_material():
            wrong += 1
            print(f"  NG 2台が同時に梱包資材マスタを直す: {why}")
    if args.only in ("", "統2"):
        for why in ending():
            wrong += 1
            print(f"  NG 外から止める頼み: {why}")
        for why in two_pcs():
            wrong += 1
            print(f"  NG 管理者以外停止(2台): {why}")
    a, b = log_shape(python.log), log_shape(rust.log)
    if a != b:
        wrong += 1
        print("  NG ログの行が違う\n     Python だけ: ", [x for x in a if x not in b][:5], "\n     Rust だけ: ", [x for x in b if x not in a][:5])
    print(f"{'NG' if wrong else 'OK'}  比べた要求 {len(plan) - 1}件(違い {wrong})・ログの行 {len(a)}")
    return 1 if wrong else 0


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    raise SystemExit(main())
