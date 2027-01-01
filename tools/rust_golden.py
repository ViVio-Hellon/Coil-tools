# -*- coding: utf-8 -*-
"""Python の答えを「見本」に固める(Rust 版の業務の処理が同じ答えを出すかを確かめるため)

    python tools/rust_golden.py            見本を作り直す(src-tauri/biz/tests/golden/)
    python tools/rust_golden.py --check    いまの Python の答えと、置いてある見本が同じかを見る(違えば 1)
    python tools/rust_golden.py --many --out <フォルダ>
                                           乱数の入力をたくさん足した見本を別の所へ作る(CI と手元の大きい照合)
                                           → 環境変数 COIL_GOLDEN_DIR=<フォルダ> で cargo test -p coil-biz

**計算を直したら見本も作り直す。** `tests/test_rust_golden.py` が、直し忘れ(見本と Python の食い違い)を見つける。

共有フォルダ・この PC の手元DB には触らない。使うのはメモリの DB と、一時フォルダに作った作り物だけ。

値の書き方: 小数は {"f": "repr"}、バイト列は {"b": "16進"}、例外で止まるものは {"err": true}。
"""
from __future__ import annotations

import argparse
import json
import logging
import os
import random
import re
import shutil
import sqlite3
import sys
import tempfile
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "src-tauri" / "biz" / "tests" / "golden"

# 手元の設定・DB・ログをいつもの場所に作らせない(読み込む前に決める)
_WORK = Path(tempfile.mkdtemp(prefix="cpt-golden-"))
os.environ["LOCALAPPDATA"] = os.environ["XDG_DATA_HOME"] = str(_WORK / "local")
os.environ["COIL_PACKING_TOOLS_LOG_DIR"] = str(_WORK / "log")
os.environ["COIL_PACKING_TOOLS_SETTINGS_PATH"] = str(_WORK / "settings.json")
sys.path.insert(0, str(ROOT))

from common import logging_utils  # noqa: E402

logging_utils.silence_console()
logging.disable(logging.CRITICAL)                   # 見本を作る間は、何も記録しない


def enc(value):
    """JSON に入れる形へ。"""
    if isinstance(value, bool) or value is None or isinstance(value, (int, str)):
        return value
    if isinstance(value, float):
        return {"f": repr(value)}
    if isinstance(value, bytes):
        return {"b": value.hex()}
    if isinstance(value, dict):
        return {k: enc(v) for k, v in value.items()}
    if isinstance(value, (list, tuple)):
        return [enc(v) for v in value]
    raise TypeError(type(value))


def answer(fn, *args):
    """答え。例外なら {"err": true}。"""
    try:
        return enc(fn(*args))
    except Exception:                               # noqa: BLE001 - 何の例外でも「断った」
        return {"err": True}


# ==================================================================
# 土1 丸め・文字
# ==================================================================
FLOATS = [0.0, -0.0, 0.5, 1.5, 2.5, 3.5, -0.5, -1.5, -2.5, 0.8, 43.7, 107.8, 1e14, 1e15, 1e16, 1e17, 123456789012345.6,
          562949953421312.5, 562949953421313.5, 1125899906842624.5, 1760 / 70.4, 1640 / 65.6, 106.475, 304.05, 3 * 101.35,
          8.444999999999999, 0.565 * 14, 1e-4, 1e-5, 1.5e-7, 9.995, 9.9949999999999999, 0.05, 0.005, 1.005, 2.675,
          1160.5, 1e22, 1e27, 1e28, 1e29, 1.7e308, 5e-324, 3.4028235e38, 3.5e38, 1e40, float("inf"), float("-inf"),
          float("nan"), 0.1 + 0.2, 100.0, 1e5, 99999.5, 999999999999999.0, 0.82, 0.8200000001]
TEXTS = ["", " ", "　", "0", "00", "12", "-12", "+12", "12abc", "abc", ".5", "5.", ".", "-", "+", "1.2.3", "1e3", "1e", "1e+",
         "1E-2", "1e+05x", "1,234", "1 234", "1　234", " 12 ", "\t12", "1\t2", "１２", "１２．５", "－５", "1_000", "_1", "1_", "1__0",
         "inf", "-Infinity", "nan", "NaN", "infinit", "データなし", "0x10", "1e999", "-1e999", "12\n", "\x1c7", "٣٤", "1.5e3kg",
         "0.8mm", "5e-3", "e5", "+-1", "--1", "1.", "1.e2", ".e2", "₅", "½", "Ⅴ", "㎏", "ｱｲｳ", "ガ", "１，２３４", "￥5", "True",
         "106.475", "-0", "-0.001", "9" * 20, "9" * 40, "1" + "0" * 28]


def random_floats(rng: random.Random, n: int) -> list:
    out = []
    for _ in range(n):
        k = rng.randrange(7)
        if k == 0:
            out.append(rng.randrange(1, 40000) / rng.choice([2, 4, 8, 10, 20, 100, 200, 1000]))
        elif k == 1:
            out.append(rng.randrange(1, 30000) / (rng.randrange(1, 9999) / 100))
        elif k == 2:
            out.append(rng.uniform(-1, 1) * 10 ** rng.randrange(-8, 20))
        elif k == 3:
            out.append(rng.randrange(1, 10 ** 6) / 1000 + 0.0005)
        elif k == 4:
            out.append(rng.randrange(1, 60) * (rng.randrange(1, 99999) / 100))
        elif k == 5:
            out.append(rng.randrange(1, 99) * 0.1 + rng.randrange(1, 99) * 0.01)
        else:
            out.append(-rng.randrange(1, 10 ** 5) / 100 - 0.005)
    return out


def random_texts(rng: random.Random, n: int) -> list:
    pool = list("0123456789") * 2 + list("..,+-eE_ 　\t") + ["１", "２", "０", "．", "a", "無"]
    return ["".join(rng.choice(pool) for _ in range(rng.randrange(1, 9))) for _ in range(n)]


def rounding(rng, many):
    from modules.packing_material_calculation.coil_tool import vba
    from modules.packing_pena_label.app.services import vba_compat as vc
    floats = FLOATS + random_floats(rng, 40000 if many else 260)
    texts = TEXTS + random_texts(rng, 20000 if many else 140)
    values = [None, True, False, 0, 1, -7, 123456789012] + floats + texts
    whole = lambda fn: (lambda v: float(fn(v)))                                     # noqa: E731
    one = {
        "vba.val": vba.val, "vba.is_numeric": vba.is_numeric,
        "vba.fmt0": lambda v: vba.fmt(v, 0), "vba.fmt1": lambda v: vba.fmt(v, 1),
        "vba.fmt2": lambda v: vba.fmt(v, 2), "vba.fmt3": lambda v: vba.fmt(v, 3),
        "compat.val": vc.val, "compat.is_numeric": vc.is_numeric,
        "compat.cdbl": lambda v: {"err": True} if v is None else vc.cdbl(v),
        "compat.fmt00": lambda v: vc.fmt(v, "00"), "compat.fmt0": lambda v: vc.fmt(v, "0"),
        "compat.fmt1": lambda v: vc.fmt(v, "0.0"), "compat.fmt2": lambda v: vc.fmt(v, "0.00"),
        "compat.fmt3": lambda v: vc.fmt(v, "0.000"),
        "compat.cstr": vc.cstr, "compat.cstr_single": vc.cstr_single, "str": str,
    }

    def to_single(v):
        """単精度に入らない大きさは、Python 3.12 までは無限大・3.13 からは例外。VBA(オーバーフロー)と同じ「断る」にそろえる。"""
        out = vba.to_single(v)
        if out in (float("inf"), float("-inf")) and v != out:
            raise OverflowError(v)
        return out
    num = {
        "vba.round_half_even": whole(vba.round_half_even), "vba.round_up": whole(vba.round_up),
        "vba.round_down": whole(vba.round_down), "vba.to_single": to_single,
        "vba.num_text": vba.num_text, "vba.int_text": vba.int_text,
        "compat.single": vc.single,
        "compat.round_half_up-1": lambda v: vc.round_half_up(v, -1),
        "compat.round_half_up0": lambda v: vc.round_half_up(v, 0),
        "compat.round_half_up1": lambda v: vc.round_half_up(v, 1),
        "compat.round_half_up2": lambda v: vc.round_half_up(v, 2),
        "compat.ws_roundup-1": lambda v: vc.ws_roundup(v, -1),
        "compat.ws_roundup0": lambda v: vc.ws_roundup(v, 0),
        "compat.ws_roundup1": lambda v: vc.ws_roundup(v, 1),
    }
    pairs = [(a, b) for a in (0.8, 43.7, 107.8, 0.35, 1.2, 260.0) for b in (a, a + 1e-9, a + 1e-4, float(f"{a:.3f}"))]
    return {
        "values": {"names": list(one), "rows": [[enc(v)] + [answer(f, v) for f in one.values()] for v in values]},
        "numbers": {"names": list(num), "rows": [[enc(v)] + [answer(f, v) for f in num.values()] for v in floats]},
        "to_narrow": [[t, vc.to_narrow(t)] for t in texts],
        "num_equal": [[enc(a), enc(b), vba.num_equal(a, b)] for a, b in pairs],
    }


# ==================================================================
# 資1 員数の計算
# ==================================================================
MATERIAL = ROOT / "modules" / "packing_material_calculation"
MASTER_SQL = [MATERIAL / "tests" / "data" / n for n in
              ("照合データ.sql", "照合_包装仕様マスタ.sql", "照合データ_書き出しから.sql")]
RESULT_FIELDS = ["パレット種類", "パレット名称", "パレットサイズ", "PFlag", "特殊Flag", "積数", "台数", "Re_積数", "Re_積数_割",
                 "Re_台数", "総高さ", "コイル間", "リプラサイズ", "最下部本数", "最下部長さ", "最下部長さ_短", "長い本数", "短い本数",
                 "リプラ長さ", "本数", "緩衝材", "HB枚数", "間リプラ種類", "最下部リプラ種類", "IMI中間長さ", "IMI中間本数",
                 "TotalC"]
ORDER_FIELDS = ["包装仕様NO", "受注板厚", "受注板幅", "製品単重", "梱包単位_重量", "梱包単位_枚数"]
#: 規則のある品番と、その規則が当たる(板厚, 板幅)
RULES = {
    "1C1188": [(0.8, 260.0), (2.0, 180.0)],
    "1C1178": [(0.25, 43.7), (0.3, 49.9), (0.35, 62.3), (0.45, 77.3), (0.5, 97.2), (0.75, 125.0), (0.95, 156.0),
               (1.2, 194.0)],
    "1C1271": [(0.8, 72.0), (1.0, 85.0), (2.0, 140.0)],
    "1C1295": [(4.5, 117.0), (4.5, 130.0), (4.5, 132.0), (4.5, 170.0), (4.5, 180.0), (4.5, 214.0), (4.5, 260.0)],
    "1C1244": [(0.16, 315.0), (0.5, 115.0), (0.3, 125.0), (0.25, 125.0), (0.36, 50.0)],
    "1C1277": [(1.0, 100.0), (1.0, 100.1)],
    "1C1250": [(1.8, 110.0), (1.8, 108.0), (1.8, 107.8), (1.8, 89.0), (1.8, 86.0), (1.5, 82.0), (1.5, 87.0), (1.3, 80.0)],
    "1C1263": [(0.3, 34.0), (0.25, 50.0), (0.5, 65.0)],
    "1C1254": [(0.6, 34.0), (1.0, 96.0), (1.0, 130.0)],
    "1C1281": [(1.0, 100.0)], "1C1282": [(1.0, 100.0)], "1C1297": [(1.0, 100.0)], "1C1103": [(1.0, 100.0)],
    "1C1258": [(1.0, 100.0)],
}


def material_db() -> sqlite3.Connection:
    from modules.packing_material_calculation.coil_tool import db
    conn = sqlite3.connect(":memory:")
    conn.row_factory = sqlite3.Row
    db.apply_schema(conn)
    for path in MASTER_SQL:
        conn.executescript(path.read_text(encoding="utf-8"))
    conn.commit()
    return conn


def random_spec(rng: random.Random, spec_no: str) -> dict:
    pick = rng.choice
    return {
        "包装仕様NO": spec_no, "納入先名称": "", "用途名": "",
        "パレット": pick(["スカシ", "全面", "EXPS", "強度UP", "ｸｰﾗｰﾌｨﾝ", "ﾎｲｰﾙ", "", "無い種類"]),
        "サイズ": pick(["", "", "", "940", "1100", "外径指定", "指定", "1200.0"]), "種類": pick(["", "", "特殊", "ｱｲｴﾑｱｲｶﾊﾞｰ"]),
        "リプラサイズ": pick(["30", "30", "40", "80", "可変", "", "25.5"]),
        "コイル間スペーサー": pick(["リプラ", "リプラ", "リプラ", "LVS", "チップ", ""]),
        "最下部スペーサー": pick(["リプラ", "リプラ", "LVS"]), "下本数": pick(["3", "2", "0", "", "4", "2.5"]),
        "緩衝材": pick(["HB", ""]), "コイル間は間紙入": pick(["", "", "", "〇"]),
        "梱包単位_重量": pick(["", "", "1000", "1500.5", "指定なし"]), "重量範囲": pick(["以下", "max", "程度", "", "未満"]),
        "梱包単位_枚数": pick(["", "3", "4", "2.5", "1", "5"]), "枚数範囲": pick(["以下", "max", "1不可", "1不可", "", "程度"]),
        "梱包総高さ": pick(["", "", "600", "900", "1200", "250"]),
        "高さ範囲": pick(["以下", "程度", "max", "蓋除き", "パレット除き", ""]),
    }


def snapshot(state) -> list:
    return [[getattr(state, f) for f in RESULT_FIELDS], sorted(state.flags), list(state.messages)]


def material(rng, many):
    from modules.packing_material_calculation.coil_tool import burr_split, calc_service, outer_condition, special_rules
    from modules.packing_material_calculation.coil_tool.models import CalcState, OrderInfo
    conn = material_db()
    master = [r[0] for r in conn.execute("SELECT 包装仕様NO FROM 包装仕様 ORDER BY 包装仕様NO")]
    pick = rng.choice

    def one_order(spec_no: str) -> dict:
        atu, haba = pick(RULES[spec_no]) if spec_no in RULES and rng.random() < 0.7 else (
            rng.randrange(16, 450) / 100, rng.randrange(200, 3200) / 10)
        weight = pick([rng.randrange(1000, 90000) / 100, rng.randrange(20, 900), 65.6, 70.4, 0, 501])
        return {
            "包装仕様NO": spec_no, "受注板厚": f"{atu:.3f}", "受注板幅": f"{haba:.1f}", "製品単重": f"{weight:.2f}",
            "梱包単位_重量": pick(["データなし", "データなし", "1000", "1500", "1640", "1760", "350.5", str(int(weight * 3))]),
            "梱包単位_枚数": pick(["データなし", "データなし", "指定なし", "2", "3", "4", "5", "2.5", "0.5"]),
        }

    def run(spec_no, spec, outer_table) -> list:
        order = one_order(spec_no)
        ins = pick([str(rng.randrange(1, 40)), str(rng.randrange(1, 14)), "1", "13", "5", "", "0", "6.5", "abc"]
                   if rng.random() < 0.4 else [str(rng.randrange(1, 40))])
        outer = pick([str(rng.randrange(600, 1400)), f"{rng.randrange(60000, 140000) / 100:.2f}", "780.5", "799.99", "800",
                      "990", "990.01", "", "1330"])
        stack = pick(["1", "2", "3", "4", "5", "2.5", "0", "", "7"])
        burr = [rng.randrange(-1, 15), rng.randrange(-1, 15)]
        if spec:
            conn.execute(f"INSERT OR REPLACE INTO 包装仕様 ({', '.join(spec)}) VALUES ({', '.join('?' * len(spec))})",
                         list(spec.values()))
        if outer_table:
            conn.execute(outer_condition.LOCAL_DDL)
            for row in outer_table:
                conn.execute(f'INSERT INTO "{outer_condition.TABLE}" (包装仕様No, 順番, 外径_以上, 外径_以下, パレット種類)'
                             " VALUES (?, ?, ?, ?, ?)", row)
        conn.commit()

        def fresh():
            state = CalcState(LOT="A123456", 検入数=ins, 外径=outer)
            state.order = OrderInfo(**order)
            return state

        def finish(state, res):
            return [res.ok, res.reason, float(res.total_ripla), res.shape.kind, list(res.shape.bars)] + snapshot(state)

        def start():
            state = fresh()
            return finish(state, calc_service.calculate(conn, state))

        def by_hand():
            state = fresh()
            state.積数 = stack
            return finish(state, calc_service.recalculate_from_stack(conn, state))

        def by_burr():
            state = fresh()
            res = burr_split.calculate(conn, state, upper=burr[0], lower=burr[1])
            out = [res.ok, res.reason] + [float(getattr(res, f)) for f in
                                          ("上本数", "下本数", "残り検入数", "積数", "上台数", "下台数", "台数")]
            if res.ok and res.積数 > 0:
                burr_split.transfer(state, res)
                out += finish(state, calc_service.recalculate_from_stack(conn, state, units=res.台数))
            return out

        case = [[order[f] for f in ORDER_FIELDS], ins, outer, stack, burr, list(spec.values()) if spec else None, enc(outer_table),
                answer(start), answer(by_hand), answer(by_burr)]
        if spec:
            conn.execute("DELETE FROM 包装仕様 WHERE 包装仕様NO = ?", (spec_no,))
            if spec_no in saved:
                conn.execute(f"INSERT INTO 包装仕様 VALUES ({', '.join('?' * len(saved[spec_no]))})", saved[spec_no])
        if outer_table:
            conn.execute(f'DROP TABLE "{outer_condition.TABLE}"')
        conn.commit()
        return case

    saved = {r[0]: tuple(r) for r in conn.execute("SELECT * FROM 包装仕様")}
    cases = []
    for spec_no in master + ["1C9999", ""]:
        for _ in range(40 if many else 1):
            cases.append(run(spec_no, None, None))
    tables = [[["1C1103", 1, None, 799.99, "全面"], ["1C1103", 2, 800.0, 990.0, "強度UP"]],
              [["1C1103", 2, None, None, "EXPS"], ["1C1103", 1, 900.0, None, " スカシ "], ["1C1103", 0, None, None, ""]]]
    for _ in range(20000 if many else 420):
        spec_no = pick(list(RULES) + ["1C9001", "1C9001", "1C9001", "1C9001"])
        cases.append(run(spec_no, random_spec(rng, spec_no) if rng.random() < 0.8 else None,
                         pick(tables) if rng.random() < 0.15 else None))
    notes = [[no, size, table, special_rules.program_rule_notes(no, size=size, outer_table=table)]
             for no in sorted(special_rules.RULE_SPEC_NOS) + ["1C1258", "1C0001"]
             for size, table in (("", False), (" 外径指定 ", True))]
    steps = [[enc(float(w)), enc(special_rules.pallet_width_by_outer(float(w)))]
             for w in (699.9, 700, 780, 780.5, 781, 880, 880.5, 980, 981, 1080, 1180, 1181, 1249, 1249.5, 1250, 1330, 1330.1)]
    conn.close()
    return {"result_fields": RESULT_FIELDS, "order_fields": ORDER_FIELDS,
            "spec_fields": list(random_spec(rng, "x")), "cases": cases, "notes": notes, "outer_steps": steps}


def orders(rng, many):
    """受注の展開(照合データの受注ぜんぶ + 端の値)。"""
    from modules.packing_material_calculation.coil_tool import lot_service
    conn = material_db()
    extra = [("T0000001", 106.475, 1.0005, 104.25, 1160.5, 0.0, 2.7),
             ("T0000002", 0.005, 0.1235, 0.05, 0.0, 3.0, 3.0),
             ("T0000003", 1e30, 0.0, 0.0, 0.0, 0.0, 0.0)]
    for no, weight, atu, haba, outer, count, ratio in extra:
        conn.execute("INSERT INTO 仕掛受注 (受注番号, 包装仕様NO, 製品単重, 受注板厚, 受注板幅, コイル外径_MAX, 梱包単位_枚数,"
                     " 材質_比重) VALUES (?, '1C0118XY', ?, ?, ?, ?, ?, ?)", (no, weight, atu, haba, outer, count, ratio))
    conn.commit()
    names = [r[0] for r in conn.execute("SELECT 受注番号 FROM 仕掛受注 ORDER BY 受注番号")] + ["", " ", "無い"]

    def expand(no):
        info = lot_service.expand_order(conn, no)
        return None if info is None else dict(vars(info))
    rows = [[no, answer(expand, no)] for no in names]
    conn.close()
    return {"extra": enc(extra), "rows": rows}


# ==================================================================
# 土2 取り込み元の読み方
# ==================================================================
def raw(text, encoding) -> dict:
    return {"b": text.encode(encoding).hex() if isinstance(text, str) else text.hex()}


def dec(value):
    """入力の {"b": 16進} をバイト列に、{"f": 小数} を小数に。"""
    if not isinstance(value, dict):
        return value
    return float(value["f"]) if "f" in value else bytes.fromhex(value["b"])


def make_db(path: Path, statements) -> None:
    """文(SQL と値)を流して作る。文字の入れ方を選べるように、値はバイト列で `CAST(? AS TEXT)` へ渡す。"""
    conn = sqlite3.connect(path)
    for sql, *params in statements:
        conn.execute(sql, [dec(v) for v in params])
    conn.commit()
    conn.close()


def sources(rng, many):
    from common import ls4_source, source_db
    words = ["日本語", "ﾛｯﾄ番号", "①②髙﨑", "ABC", "12.5", "", "～−", "ソ表能", "株式会社", "ｱ", "ｶﾞ", "é", "😀"]
    junk = [b"\xff\xfe\xfd", b"\x81", b"\xe3\x81", b"\x80\xa0", b"\x81\x00a", b"\xc3\x28", b"\xa1\xa2",
            b"\xfd\xfe\xff", b"\x85\x40", b"\xef\xbb\xbfA"]
    samples = junk + [w.encode(e) for w in words for e in ("utf-8", "cp932") if e == "utf-8" or w not in ("é", "😀")]
    samples += [bytes(rng.randrange(256) for _ in range(rng.randrange(1, 9))) for _ in range(30000 if many else 200)]
    factories = [source_db.make_text_factory(e) for e in ("utf-8", "cp932")]
    decode = [[{"b": b.hex()}] + [f(b) for f in factories] for b in samples]

    def two(lead):                                              # CP932 の2バイトの字ぜんぶ
        out = ""
        for trail in range(256):
            try:
                c = bytes([lead, trail]).decode("cp932")
            except UnicodeDecodeError:
                c = "!"
            out += c if len(c) == 1 else "!"
        return out
    table = [[lead, two(lead)] for lead in list(range(0x81, 0xa0)) + list(range(0xe0, 0xfd))]

    # ---- ファイル
    def rows_of(encodings, n):
        return [[raw(w, rng.choice(encodings)) if w not in ("é", "😀") else raw(w, "utf-8")
                 for w in rng.choices(words, k=2)] for _ in range(n)]

    def db_of(name, encodings, n=6, extra=()):
        t = '"仕掛 \'ﾛｯﾄ\'"'
        out = [[f"CREATE TABLE {t} (\"ﾛｯﾄ番号\" TEXT, 名 TEXT, 数 REAL, 個 INTEGER, 塊 BLOB)"], ["CREATE TABLE 空 (a TEXT)"]]
        for i, (a, b) in enumerate(rows_of(encodings, n)):
            out.append([f"INSERT INTO {t} VALUES (CAST(? AS TEXT), CAST(? AS TEXT), ?, ?, ?)", a, b, enc_num(i), i * 3,
                        None if i % 2 else {"b": "00ff"}])
        return [name, out + list(extra)]

    def enc_num(i):
        return [0.1, 5.0, None, "文字", 7][i % 5]
    files = [db_of("utf8", ["utf-8"]), db_of("cp932", ["cp932"]), db_of("mix", ["utf-8", "cp932"], 9),
             db_of("cp_one", ["utf-8"], 5, [["CREATE TABLE 追加 (x TEXT)"],
                                            ["INSERT INTO 追加 VALUES (CAST(? AS TEXT))", raw("日本", "cp932")]]),
             db_of("junk", ["cp932"], 4, [["CREATE TABLE 化け (x TEXT)"]] + [
                 ["INSERT INTO 化け VALUES (CAST(? AS TEXT))", {"b": j.hex()}] for j in junk]),
             db_of("view", ["cp932"], 3, [["CREATE VIEW v AS SELECT 名 FROM \"仕掛 'ﾛｯﾄ'\""]])]
    for i in range(300 if many else 12):
        files.append(db_of(f"r{i}", rng.choice([["utf-8"], ["cp932"], ["utf-8", "cp932"], ["utf-8", "utf-8", "cp932"]]),
                           rng.randrange(0, 12)))
    folder = _WORK / "sources"
    folder.mkdir()
    answers = []
    for name, statements in files:
        path = folder / f"{name}.sqlite3"
        make_db(path, statements)
        tables = source_db.list_tables_strict(path)
        conn = source_db.open_read_only(path)
        encoding = source_db.sniff_encoding(conn)
        conn.close()
        answers.append([name, enc(statements), encoding, tables, [source_db.columns_strict(path, t) for t in tables],
                        enc([[[list(r), list(r.values())] for r in source_db.read_table(path, t)] for t in tables]),
                        [list(x) for x in source_db.table_counts(path).items()]])

    # ---- 書き戻し
    path = folder / "書く.sqlite3"
    first = [["CREATE TABLE m (鍵 TEXT PRIMARY KEY, 値 REAL, \"a\"\"b\" TEXT)"], ["INSERT INTO m VALUES (?, ?, ?)", "あ", 1.5, None]]
    make_db(path, first)
    first[1][2] = enc(first[1][2])
    steps = [["insert", "m", {"鍵": "い", "値": 2, "a\"b": "x"}], ["insert", "m", {"鍵": "い", "値": 3}], ["insert", "m", {}],
             ["insert", "無い", {"a": 1}], ["update", "m", {"値": 9.25}, {"鍵": "い"}], ["update", "m", {"値": 9}, {}],
             ["update", "m", {}, {"鍵": "い"}], ["update", "m", {"値": 0}, {"鍵": "無い"}], ["delete", "m", {}],
             ["delete", "m", {"鍵": "あ", "値": 1.5}], ["execute", "CREATE TABLE n (x)", []],
             ["execute", "CREATE TABLE n (x)", []], ["execute", "SELEC 1", []],
             ["execute_all", [["CREATE TABLE p (x)", []], ["INSERT INTO p VALUES (?)", [1]]]],
             ["execute_all", [["CREATE TABLE q (x)", []], ["INSERT INTO q VALUES (?, ?)", [1, 2]]]],
             ["execute", "ALTER TABLE n ADD COLUMN x", []], ["execute", "INSERT INTO n VALUES (1), (2), (3)", []]]
    write = []
    with source_db.connect(path) as db:
        for how, *args in steps:
            try:
                said = getattr(db, how)(*args)
                error = [None] * 3
            except source_db.SourceError as exc:
                said, error = str(exc), [f(str(exc)) for f in (source_db.is_lock_error, source_db.is_duplicate_error,
                                                               source_db.is_already_exists_error)]
            write.append([enc([how] + args), said, error])
        left = [db.table_names()] + [enc([list(r.items()) for r in db.query(f"SELECT * FROM {t}")]) for t in ("m", "n", "p")]

    # ---- 名前で探す
    files_in = ["SIKALOT.sqlite3", "LS4.db", "both.db", "both.sqlite3", "raw", "x.txt", "a.b.sqlite3", "LS4LOT.accdb", "memo.db"]
    look = _WORK / "find"
    look.mkdir()
    for name in files_in:
        (look / name).write_bytes(b"")
    (look / "dir.db").mkdir()
    asked = ["SIKALOT", "SIKALOT.db", "SIKALOT.sqlite3", "LS4", "LS4.sqlite3", "both", "both.db", "raw", "x.txt", "a.b", "a.b.db",
             "無い", "", " LS4.db ", "LS4LOT.accdb", "dir.db", "dir", "raw/x.db", "memo.", ".db"]

    def base(p):
        return None if p is None else p.name
    find = [[q, answer(lambda q=q: base(source_db.find(look, q))) if q else None,
             answer(lambda q=q: base(source_db.find_named(look, q)))] for q in asked]

    # ---- LS4
    dates = ["2026-10-21 00:01:56", "2026/10/21 05:00", "2026/9/3", "2026.12.31", "2026-13-01", "2026-1", "2026-10", "20261021",
             "", None, "abc", "２０２６-０９-01", " 2026-08-01", "2026-0", "2026-010", "0000-01-01", 2026.1, 20261, "2025-12-31 23:59"]
    numbers = [None, "", 0, 1, 2, 3.0, 2.5, "2", " 3 ", "x", "508", 508.0, 610, 70.125, 12.345, "nan", "inf", -4, "1_0", "４", 1e300, True]
    cols = [ls4_source.COL_LOT, ls4_source.COL_BOX_TATE, ls4_source.COL_BOX_YOKO, ls4_source.COL_START, ls4_source.COL_INNER,
            ls4_source.COL_THICK, ls4_source.COL_COUNT]

    def rows(n):
        return [[rng.choice(["A1", "A2", " A1 ", "B", "", None, 7, 7.0, 0])] + [rng.choice(numbers) for _ in range(2)]
                + [rng.choice(dates)] + [rng.choice(numbers) for _ in range(3)] for _ in range(n)]
    picks, today = [], __import__("datetime").date(2026, 11, 15)
    for _ in range(3000 if many else 60):
        data = rows(rng.randrange(1, 14))
        dicts = [dict(zip(cols, r)) for r in data]
        index = {id(d): i for i, d in enumerate(dicts)}
        got = [[index[id(d)] for d in ls4_source.pick_rows(dicts, today, back)] for back in (None, 0, 1, 14)]
        picks.append([enc(data), got, [answer(ls4_source.outer_diameter, d) for d in dicts],
                      [answer(lambda d=d: (lambda n: None if n is None else float(n))(ls4_source.coil_count(d))) for d in dicts]])
    need = list(ls4_source.RESULTS_REQUIRED)
    choose = [[t, p, ls4_source.choose_table(dict(t), p)] for t in (
        [["甲", need], ["乙", need + ["x"]]], [["甲", need[:3]], ["乙", need]], [["甲", []]], []) for p in ("", "乙", "無い")]
    return {"decode": decode, "cp932": table, "files": answers,
            "write": {"first": first, "steps": write, "left": left},
            "find": {"files": files_in, "asked": find}, "ls4_columns": cols,
            "months": [[enc(d), ls4_source.year_month(d)] for d in dates],
            "names": [[n, ls4_source.is_results_name(n)] for n in ("LS4", "LS4LOT", "ls4lot.sqlite3", " LS4LOT ", "", "LS4.db")],
            "picks": picks, "choose": choose}


# ==================================================================
# 土3 手元DB・記録ファイル
# ==================================================================
def random_json(rng, depth=0):
    kind = rng.randrange(10 if depth < 3 else 7)
    if kind == 0:
        return rng.choice([None, True, False])
    if kind == 1:
        return rng.randrange(-10 ** 6, 10 ** 6)
    if kind == 2:
        return rng.choice([0.5, 1.0, 1e22, 1e-7, 104.25, 1 / 3, -0.0])
    if kind < 7:
        return rng.choice(["", "あいう", "改行\nと\tタブ", "\"引用\", と,", "\\共有\\a", "\x01\x7f", "a/b", "😀", "\u2028", "0", " x "])
    if kind < 9:
        return {rng.choice(["no", "title", "path", "x", "値", "a\"b", "lot", "extra"]): random_json(rng, depth + 1)
                for _ in range(rng.randrange(0, 4))}
    return [random_json(rng, depth + 1) for _ in range(rng.randrange(0, 4))]


def local_store(rng, many):
    import datetime
    from common import db_recover, record_file, sqlite_toolkit as kit
    conn = sqlite3.connect(":memory:")
    conn.row_factory = sqlite3.Row
    first = ["CREATE TABLE t (id INTEGER PRIMARY KEY, 名 TEXT UNIQUE, 値 REAL)", "INSERT INTO t VALUES (1, 'あ', 1.5)",
             "INSERT INTO t VALUES (2, 'い', NULL)"]
    for sql in first:
        conn.execute(sql)
    conn.commit()
    R = dict(max_retry=0, retry_wait_sec=0)

    def ex(r, row=False):
        return [r.ok, r.rowcount, r.error] + ([r.lastrowid] if row else [])
    ops = []
    for how, *a in [["insert", {"名": "う", "値": 3}], ["insert", {"名": "う", "値": 3}], ["insert", {"無い列": 1}],
                    ["key", "id", 1, {"値": 9.5, "名": "え"}], ["key", "id", 99, {"値": 1}], ["key", "id", 2, {"名": "う"}],
                    ["where", "値 > ?", [5], {"値": 0}], ["where", "無い = 1", [], {"値": 0}],
                    ["exec", "DELETE FROM t WHERE 名 = ?", ["え"]], ["exec", "CREATE TABLE u (x)", []],
                    ["exec", "壊れた文", []], ["all", "SELECT * FROM t ORDER BY id", []], ["all", "SELECT * FROM t WHERE id > 50", []],
                    ["all", "SELECT * FROM 無い", []], ["one", "SELECT 名, 値 FROM t ORDER BY id DESC", []],
                    ["one", "SELECT 名 FROM t WHERE 0", []]]:
        if how == "insert":
            r = ex(kit.insert_record(conn, "t", a[0], **R))
        elif how == "key":
            u = kit.update_record(conn, "t", a[0], a[1], a[2], **R)
            r = [u.ok, u.rowcount, u.reason, u.error]
        elif how == "where":
            u = kit.update_record(conn, "t", "", None, a[2], where_clause=a[0], where_params=a[1], **R)
            r = [u.ok, u.rowcount, u.reason, u.error]
        elif how == "exec":
            r = ex(kit.execute_with_retry(conn, a[0], a[1], **R))
        elif how == "all":
            rows = kit.fetch_all(conn, a[0], a[1], **R)
            r = None if rows is None else [[list(x) for x in dict(row).items()] for row in rows]
        else:
            row = kit.fetch_one(conn, a[0], a[1], **R)
            r = None if row is None else [list(x) for x in dict(row).items()]
        ops.append([enc([how] + a), enc(r)])
    conn.close()
    marks = ["file is not a database", "database disk image is malformed", "malformed database schema (x) - y", "database is locked",
             "DATABASE IS BUSY; file is not a database", "no such table: t", "disk I/O error", "File Is Encrypted or is not a database"]

    # ---- 記録
    def entry():
        out = {"at": rng.choice(["2026-12-01 08:00:00", "2026-12-02 09:30:15", "2026-12-01 07:59:59", ""]),
               "kind": rng.choice(["印刷", "保存", "", 3])}
        if rng.random() < 0.8:
            out["who"] = {k: random_json(rng, 3) for k in ("mode", "pc", "line", "user") if rng.random() < 0.7}
        if rng.random() < 0.8:
            out["version"] = {k: rng.choice(["1.3.0", "0.13.50", 7]) for k in ("app", "ver", "stamp") if rng.random() < 0.7}
        for k in rng.sample(["title", "kensaNo", "lot", "nos", "packages", "stale", "自由", "extra"], rng.randrange(0, 6)):
            out[k] = random_json(rng, 1)
        return out
    labels = {"extra": "おまけ", "lot": "ロット番号"}
    when = datetime.datetime(2026, 12, 3, 4, 5, 6)
    entries = [entry() for _ in range(3000 if many else 60)]
    lines = [[e, record_file.summary(e, labels), record_file.csv_row(e, "ver", labels), record_file._csv_text(
        [record_file.csv_row(e, "ver", labels)])] for e in entries]
    folder = _WORK / "記録"
    months = []
    for i in range(200 if many else 12):
        fmt = rng.choice(["csv", "jsonl", "both", "BOTH ", "?"])
        some = rng.sample(entries, rng.randrange(1, 8))
        some += some[:rng.randrange(0, 2)]                      # 同じ中身の別の記録
        base = folder / str(i)
        base.mkdir(parents=True)
        waiting = {}
        if rng.random() < 0.5:
            for ext in ("csv", "jsonl"):
                w = rng.choice(entries)
                waiting[f"p_2026-12.{ext}.追記待ち"] = record_file._csv_text([record_file.csv_row(w, "ver", labels)]) \
                    if ext == "csv" else json.dumps(w, ensure_ascii=False) + "\n書きかけ{\n[1]\n"
            for name, text in waiting.items():
                (base / name).write_text(text, encoding="utf-8", newline="")
        for e in some:
            assert record_file.append(str(base), "p", e, fmt, feature_version_key="ver", labels=labels, when=when) == ""
        months.append([fmt, some, waiting, {p.name: p.read_bytes().decode("utf-8") for p in sorted(base.iterdir())},
                       record_file.read_month(str(base), "p", when.date())])
    values = [random_json(rng) for _ in range(3000 if many else 80)]
    csvs = ["", "a", "a,b\r\n", "\"a\"\"b\",\"c\r\nd\"\r\n", "\r\n\r\nx\r\n", "a\"b\",c\n", ",\n", "\"\"\n", "\"x\"y,z", "\"閉じない,a\nb"]
    import csv
    import io
    return {"first": first, "ops": ops,
            "locks": [[m, kit.is_lock_error(sqlite3.OperationalError(m)), db_recover.is_broken(sqlite3.DatabaseError(m))] for m in marks],
            "sanitize": [[t, kit.sanitize_for_db(t)] for t in (" a\tb\r\nc\n", "　x　", "\r\r\n", "")],
            "formats": [[f, record_file.normalize_format(f), record_file.format_label(f),
                         record_file.file_names("p", when, f)] for f in ("csv", "jsonl", " Both", "", "xlsx")],
            "json": [[v, json.dumps(v, ensure_ascii=False), json.dumps(v, ensure_ascii=False, sort_keys=True),
                      json.dumps(v, ensure_ascii=False, indent=2)] for v in values],
            "csv": [[t, list(csv.reader(io.StringIO(t)))] for t in csvs],
            "labels": labels, "lines": lines, "months": months}


# ==================================================================
# 土4 ログ・エラーの記録・配布設定(共通)
# ==================================================================
TOP_MARK = "<場所>"


def tree(root: Path) -> dict:
    """フォルダの中のファイルぜんぶ(相対の道 → 中身)。行の終わりは \n にそろえる。

    「はじめに読む.txt」は、Windows では行の終わりが \r\r\n になる(元の Python の書き方のまま。Rust も同じに書く)。"""
    return {p.relative_to(root).as_posix(): p.read_bytes().decode("utf-8").replace("\r\r\n", "\n").replace("\r\n", "\n")
            for p in sorted(root.rglob("*")) if p.is_file()}


def plant(root: Path, files: dict) -> None:
    for name, text in files.items():
        path = root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(text.encode("utf-8"))


def no_place(value, *roots):
    """道の違い(実行のたびに変わる場所・区切り)を消す。"""
    if isinstance(value, str):
        for root in roots:
            value = value.replace(str(root), TOP_MARK)
        return value.replace("\\", "/")
    if isinstance(value, dict):
        return {k: no_place(v, *roots) for k, v in value.items()}
    if isinstance(value, (list, tuple)):
        return [no_place(v, *roots) for v in value]
    return value


def no_parser(text: str) -> str:
    """JSON を読めない理由は、Python と Rust の読み手で言い方が違う(中身は同じ「壊れている」)。"""
    import re
    return re.sub(r"(を読めません（|中身が壊れています: |を読めません: ).*?(）。書き出し直して|\)[:：]|$)", r"\1…\2", text)


def logs(rng, many):
    import datetime
    from unittest import mock
    from common import app_config, incidents, local_settings, log_distribution as dist, logging_utils as lu
    now = datetime.datetime(2026, 12, 29, 10, 45, 12)

    class Clock(datetime.datetime):
        @classmethod
        def now(cls, tz=None):
            return now
    # ---- 1行の形
    formatter = logging.Formatter(lu.LINE_FORMAT, datefmt="%Y/%m/%d %H:%M:%S")
    lines = []
    for level, message, rid in ((logging.INFO, "取り込みました: 12件", ""), (logging.WARNING, "a | b\n2行目", "R-1a2b3c"),
                                (logging.ERROR, "", "R-x"), (logging.DEBUG, "％s 100%", "")):
        record = logging.LogRecord("meisai.db", level, "x", 1, message, None, None)
        record.created, record.ctx = now.timestamp(), f" [要求 {rid}]" if rid else ""
        lines.append([logging.getLevelName(level), message, rid, formatter.format(record)])

    # ---- 伏せる
    urls = ["", "/a?t=abc&x=1", "/a?x=1&token=z#p", "/a?tt=1&t=", "?t=a b", "t=abc", "/a?t=１　b&t=2", "/a?&t=1&&token=2"]
    masks = [random_json(rng) for _ in range(400 if many else 20)] + [
        {"Password": "x", "a": [{"api_TOKEN": 5, "合言葉のヒント": "", "secret": None, "passwd2": [1]}], "管理パスワード": False, "k": "v"}]
    ids = ["E20261001-104512-3F9A", "E20261001-104512-3f9a", "E2026100-104512-3F9A", "", "../E20261001-104512-3F9A", "E20261001-104512-3F9A "]

    # ---- 記録の文
    def cause():
        try:
            int("数ではない")
        except ValueError as exc:
            return exc
    renders = []
    for n in range(300 if many else 24):
        exc = cause() if n % 3 == 0 else None
        facts = {}
        for k in rng.sample(["要求", "要求の印", "機能", "画面の名乗り", "開いていた画面", "画面", "操作", "送られた値", "例外", "場所", "スタック", "行", "自由"],
                            rng.randrange(0, 10)):
            facts[k] = random_json(rng) if k == "送られた値" else rng.choice(["値", "", "/details?t=abc", "R-1", "長" * 600, "a\nb"])
        if n == 5:
            facts["送られた値"] = {"大きい": ["あいう" * 50] * 60}
        recent = rng.sample(["10:45 | 普通の行", "10:46 | GET /a?t=zzz [要求 R-1]", "10:47 | [要求 値]", "10:48 | 日本語"], rng.randrange(0, 4))
        env = {"PC": "試験PC", "版": "統合 1.3.0", "ポート": ""}
        kind, title, shown = rng.choice(["server", "screen", "write", "他"]), rng.choice(["止まりました", "Uncaught Error"]), rng.choice(["", "処理中にエラー"])
        with mock.patch.object(incidents.traceback, "format_exception", lambda *a: ["Traceback:\n  版で変わる印は入れない\n", "ValueError: x\n\n"]), \
                mock.patch.multiple(incidents, datetime=Clock, environment=lambda env=env: env), \
                mock.patch.multiple(lu, recent_lines=lambda n, r=recent: r, pc_name=lambda: "試験PC"):
            text = incidents._render("E20261229-104512-ABCD", kind, title, shown, exc, facts)
        why = None
        if exc is not None:
            import traceback
            last = traceback.extract_tb(exc.__traceback__)[-1]
            why = [f"{type(exc).__name__}: {exc}", f"{incidents._rel(last.filename)}:{last.lineno}({last.name})", last.line,
                   "Traceback:\n  版で変わる印は入れない\nValueError: x\n\n"]
            line = f":{last.lineno}({last.name})"                # この道具を直すたびに見本が変わらないようにする
            why, text = ([no_place(x, ROOT).replace(line, ":7(cause)") for x in why], no_place(text, ROOT).replace(line, ":7(cause)"))
        else:
            text = no_place(text, ROOT)
        renders.append([kind, title, shown, why, [[k, v] for k, v in facts.items()], recent, list(env.items()), text])

    # ---- 置き場所・一覧・片付け
    def md(eid, extra=""):
        return f"# エラーの記録 {eid}\n\n- 種類: 画面(ブラウザ)のエラー\n- 要約:  要約 {eid[-4:]} \n- 要約: 2つ目\n- 機能: 梱包明細\n{extra}"
    again = "- 2026/12/01 同じエラーがもう一度起きました\n"
    old_id, new_ids = "E20250101-000000-0001", ["E20261201-080000-AAAA", "E20261202-080000-BBBB", "E20261203-080000-CCCC", "E20261204-080000-DDDD"]
    files = {
        "出力/coilpacking/coilpacking_PC1_20250101.log": "古い", "出力/coilpacking/coilpacking_PC1_20261228.log": "新しい",
        "出力/coilpacking/coilpacking_PC2_20250101.log": "ほかの PC", "出力/coilpacking/coilpacking_PC1_20259999.log": "日付ではない",
        "出力/coilpacking/coilpacking_PC1_20250101.log.bak": "人が置いた", "出力/ほかのツール_20250101.log": "x",
        "出力/PC1/coil_packing_tools_20250102.log": "前", "出力/コイル梱包ツール/PC1/コイル梱包ツール_PC1_20250103.log": "前2",
        "出力/コイル梱包ツール/PC1/コイル梱包ツール_PC1_20261229.log": "前3", "local/logs/coil_packing_tools_20261229.log": "前4",
        "local/logs/coilpacking/coilpacking_PC1_20250104.log": "既定の古い", "出力/PC1/coil_packing_tools_20250102.txt": "x",
        f"出力/coilpacking/incidents/coilpacking_なぜなぜ_PC1_{new_ids[0]}.md": md(new_ids[0], again * 3),
        f"出力/coilpacking/incidents/coilpacking_なぜなぜ_PC1_{old_id}.md": md(old_id),
        f"出力/coilpacking/incidents/coilpacking_なぜなぜ_PC2_{new_ids[3]}.md": md(new_ids[3]),
        f"出力/PC1/incidents/{new_ids[1]}.md": md(new_ids[1]), f"出力/PC1/incidents/{new_ids[0]}.md": "同じ番号の前の物\n",
        f"出力/コイル梱包ツール/PC1/incidents/コイル梱包ツール_PC1_{new_ids[2]}.md": "- 要約: 種類なし\n",
        f"出力/コイル梱包ツール/PC1/incidents/コイル梱包ツール_PC2_{old_id}.md": "ほかの PC",
        "出力/coilpacking/incidents/メモ.md": "人が置いた",
    }
    places = []
    for label, conf, env in (("設定", {"log_dir": " {top}/出力 "}, ""), ("既定", {}, ""), ("環境変数", {"log_dir": "{top}/出力"}, "{top}/別"),
                             ("中", {"log_dir": "相対/ログ"}, ""), ("日数", {"log_dir": "{top}/出力", "log_keep_days": 3000}, ""),
                             ("文字でない", {"log_dir": 5, "log_keep_days": "14"}, ""), ("壊れた設定", None, "")):
        top = Path(tempfile.mkdtemp(dir=_WORK)).resolve()
        plant(top, files)
        (top / "app").mkdir()
        fill = lambda t: t.replace("{top}", str(top)) if isinstance(t, str) else t            # noqa: E731
        text = "{壊れ" if conf is None else json.dumps({k: fill(v) for k, v in conf.items()}, ensure_ascii=False)
        (top / "settings.json").write_text(text, encoding="utf-8")
        with mock.patch.dict(os.environ, {"COMPUTERNAME": "PC1", "COIL_PACKING_TOOLS_SETTINGS_PATH": str(top / "settings.json"),
                                          "COIL_PACKING_TOOLS_LOG_DIR": fill(env)}), \
                mock.patch.multiple(app_config, APP_ROOT=top / "app", local_dir=lambda name, top=top: top / "local" / name), \
                mock.patch.multiple(lu, _where={"dir": None, "problem": "", "since": ""}, tool_id=lambda: "coilpacking"):
            day = now.date()
            out = {"dir": str(lu.log_dir()), "problem": lu.log_problem(), "today": str(lu.log_path_for(day)),
                   "legacy_dirs": [str(p) for p in lu.legacy_dirs()], "legacy_today": [str(p) for p in lu.legacy_log_paths_for(day)],
                   "list": [list(x.values()) for x in incidents.list_recent()], "list2": [x["id"] for x in incidents.list_recent(2)],
                   "paths": [str(incidents.path_for(e)) for e in [*new_ids, old_id, "E20261229-000000-0000"]],
                   "read": [incidents.read(e) for e in [new_ids[0], new_ids[3], "../x", "E20261229-000000-0000"]],
                   "removed": sorted(lu.cleanup_old(today=day)), "removed2": sorted(incidents.cleanup_old(today=day))}
        places.append([label, conf, env, no_place(out, top), sorted(tree(top))])

    # ---- 配布設定
    here = {"log_dir": "D:/ログ", "theme": "dark"}
    metas = [{"format": 1, "created_at": "2026-12-01", "created_on": "PC9", "settings": {"log_dir": " //sv/logs ", "log_keep_days": 365, "x": 1}},
             {"format": 1, "settings": {"log_dir": "", "log_keep_days": 13}}, {"format": 1, "settings": {"log_keep_days": True, "log_dir": "a" * 401}},
             {"format": 1, "settings": {"log_keep_days": 30.0, "log_dir": "a" * 400}}, {"format": 2, "settings": {}}, {"format": 1.0, "settings": None},
             {"format": 1}, {"format": 1, "settings": [1]}, {"format": 1, "settings": "x"}, [1], {"format": 1, "settings": {"log_keep_days": 3650}},
             {"format": 1, "created_at": 5, "created_on": None, "settings": {"log_keep_days": 3651, "log_dir": "　x　"}}]
    texts = [json.dumps(m, ensure_ascii=False) for m in metas] + ["\ufeff" + json.dumps(metas[0], ensure_ascii=False), "{壊れ", "", None, "フォルダだけ", "前だけ"]
    dists = []
    for text in texts:
        for conf in ({}, here, {"log_dir": " ", "log_keep_days": 60}, {"log_keep_days": 5}):
            top = Path(tempfile.mkdtemp(dir=_WORK)).resolve()
            common = top / "app" / "配布設定" / "common"
            (common.with_name("common.前") if text == "前だけ" else common if text is not None else top / "app").mkdir(parents=True)
            if text == "前だけ":
                (common.with_name("common.前") / "設定.json").write_text("{}", encoding="utf-8")
            elif text not in (None, "フォルダだけ"):
                (common / "設定.json").write_text(text, encoding="utf-8")
            (top / "settings.json").write_text(json.dumps(conf, ensure_ascii=False), encoding="utf-8")
            result = lambda r: [r.ok, no_parser(r.message), r.reason, r.applied, r.kept]       # noqa: E731
            with mock.patch.dict(os.environ, {"COIL_PACKING_TOOLS_SETTINGS_PATH": str(top / "settings.json")}), \
                    mock.patch.multiple(dist, DIR=common, _now=lambda: "2026-12-29 10:45:12", _tool_id=lambda: "coilpacking"), \
                    mock.patch.object(dist.platform, "node", lambda: "試験PC"), \
                    mock.patch.object(dist.dist_settings, "APP_ROOT", top / "app"):
                bundle, problem = dist._load()
                steps = [None if bundle is None else [bundle.settings, bundle.created_at, bundle.created_on, bundle.skipped], no_parser(problem)]
                for step in (dist.apply_on_start, dist.export, dist.reapply, dist.remove):
                    steps += [result(step()), tree(top)]
            dists.append([text, conf, no_place(steps, top)])
    app = [[c, (lambda c=c: _tool_id_of(c))()] for c in ({}, {"tool_id": " abc1 "}, {"tool_id": "Abc"}, {"tool_id": "1a"}, {"tool_id": ""}, {"tool_id": None})]
    return {"lines": lines, "urls": [[u, incidents.mask_url(u)] for u in urls],
            "masks": [[m, incidents.mask(m)] for m in masks], "ids": [[i, bool(incidents.ID_RE.match(i))] for i in ids],
            "renders": renders, "files": files, "places": places, "dists": dists, "tool_ids": app}


def _tool_id_of(conf: dict) -> str:
    from unittest import mock
    from common import app_config, logging_utils
    with mock.patch.object(app_config, "load", lambda: conf):
        return logging_utils.tool_id()


# ==================================================================
# 土5 設定・管理パスワードの照合(パスワードは試験用に作った文字だけ。本物の値は使わない)
# ==================================================================
def settings(rng, many):
    from types import SimpleNamespace
    from unittest import mock
    from common import local_settings as ls
    from modules.packing_details.meisai import admin_password as pw, shared_settings as shared, user_settings as details
    from modules.packing_material_calculation.coil_tool import user_settings as mat
    raws = [None, "", "[1]", "{壊れ", "\ufeff{}", '{"a": 1, "log_dir": "x", "b": {"c": [1.0, "あ"]}}', '{"log_keep_days": 1e3}', "{}", "5"]
    keys = [["log_dir", "D:/新"], ["log_dir", ""], ["log_dir", None], ["a", 0], ["log_keep_days", 30], ["新", [1, {"x": 1.5}]]]
    path = _WORK / "conf" / "user_config.json"

    def put(text):
        shutil.rmtree(path.parent, ignore_errors=True)
        if text is not None:
            path.parent.mkdir()
            path.write_bytes(text.encode("utf-8"))

    def left():
        return [path.read_bytes().decode("utf-8").replace("\r\n", "\n") if path.exists() else None,
                len([p for p in path.parent.glob("*壊れていた*")]) if path.parent.exists() else 0]
    app_wide, users = [], []
    with mock.patch.dict(os.environ, {"COIL_PACKING_TOOLS_SETTINGS_PATH": str(path)}):
        for text in raws:
            for key, value in keys:
                put(text)
                read = ls.load_all()
                try:
                    ls.save(key, value)
                    ok = True
                except OSError:
                    ok = False
                app_wide.append([text, key, value, read, ok, left()])
    days = [None, 30, 13, 4000, "60", " 6_0 ", "6__0", "_60", "x", "", 20.9, True, [], {}, "+45", "-5", "４５", -1.5]
    keep = []
    for d in days:
        with mock.patch.object(ls, "load_all", lambda **kw: {} if d == "無し" else {"log_keep_days": d}):
            keep.append([d, ls.log_keep_days()])
    themes = []
    for t in ("auto", "light", "dark", "Dark", 5, None, ""):
        with mock.patch.object(ls, "load_all", lambda **kw: {"theme": t}):
            themes.append([t, ls.theme()])
    for name, module in (("details", details), ("material", mat)):
        with mock.patch.object(module.config, "USER_CONFIG_PATH", path):
            for text in raws:
                for key, value in keys:
                    put(text)
                    read = module.load_all()
                    users.append([name, "save", text, key, value, read, module.save(key, value), left()])
                if module is mat:
                    for key in ("log_dir", "無い"):
                        put(text)
                        users.append([name, "clear", text, key, None, module.load_all(), module.clear(key), left()])

    # ---- 撹拌と照合
    words = ["試験用の合言葉", "abcd", "", "ÄÖ", "a$b", "x" * 100]
    codes = [[w, salt.hex(), n, pw._encode(w, salt, n)] for w in words for salt, n in ((b"0123456789abcdef", 1000), (b"", 1), (b"\xff" * 3, 7))]
    stored = [codes[0][3], codes[4][3], codes[0][3] + "x", "pbkdf2$1000$$", "pbkdf2$0$MDEy$x", "pbkdf2$x$MDEy$x", "sha1$1$MDEy$x", "", "a$b", "pbkdf2$01000$" +
              codes[0][3].split("$", 2)[2], "pbkdf2$1000$###$x", "pbkdf2$1000$MDEy$x$y"]
    match = [[w, s, pw._matches(w, s)] for w in words for s in stored]

    # ---- 共有の設定を読む
    table = 'CREATE TABLE "梱包明細打ち出し" (ID, "設定文字列" TEXT)'
    row = 'INSERT INTO "梱包明細打ち出し" VALUES (?, ?)'
    masters = {"無い": None, "表が無い": [["CREATE TABLE x (a)"]], "行が無い": [[table], [row, 2, "別の行"]], "数": [[table], [row, 1, "QA 数"]],
               "文字": [[table], [row, " 1.0 ", "QA 文字"]], "空": [[table], [row, 1, "  "]], "2行": [[table], [row, 1, "上"], [row, "1", "下"]],
               "列が無い": [['CREATE TABLE "梱包明細打ち出し" (ID, 値)']], "数の値": [[table.replace(" TEXT", "")], [row, 1, 5]], "別物": "別物"}
    controls = {"無い": None, "普通": {"qa_mark": "控え", "updated_at": "2026", "updated_by": "PC9", "ほか": 1},
                "パスワード": {"admin_password": codes[0][3]}, "空のパスワード": {"admin_password": " ", "qa_mark": ""}, "壊れ": "{壊れ", "形": "[1]",
                "空の文字": {"qa_mark": None}}
    reads = []
    for m, statements in masters.items():
        for c, control in controls.items():
            for how in ("同じ", "別", "届かない", "まだ無い"):
                if how != "同じ" and (m not in ("無い", "数") or c not in ("無い", "普通", "壊れ")):
                    continue
                top = Path(tempfile.mkdtemp(dir=_WORK)).resolve()
                folder, jfolder = top / "共有", top / "共有"
                if how == "別":
                    jfolder = top / "控え"
                if how == "届かない":
                    folder = jfolder = top / "無い" / "共有"
                if how in ("同じ", "別"):
                    folder.mkdir()
                    jfolder.mkdir(exist_ok=True)
                    if statements == "別物":
                        (folder / "梱包資材マスタ.sqlite3").write_text("sqlite ではない", encoding="utf-8")
                    elif statements:
                        make_db(folder / "梱包資材マスタ.sqlite3", statements)
                    if control is not None:
                        text = control if isinstance(control, str) else json.dumps(control, ensure_ascii=False)
                        (jfolder / "梱包明細打ち出し.json").write_text(text, encoding="utf-8")
                for cached in (None, "同じ場所", "違う場所"):
                    key = shared._place_key(folder, jfolder)
                    copy = None if cached is None else {"path": key if cached == "同じ場所" else "x", "values": {"qa_mark": "写し"}, "read_at": "前"}
                    kept = []
                    with mock.patch.multiple(shared, shared_dir=lambda: folder, json_dir=lambda: jfolder, _mirror_later=lambda *a: None,
                                             _now=lambda: "いま", user_settings=SimpleNamespace(
                                                 get=lambda k, d=None: copy if k == shared.CACHE_KEY else None,
                                                 save=lambda k, v: kept.append(v))), \
                            mock.patch.object(shared.time, "sleep", lambda s: None), \
                            mock.patch.object(pw.config, "ADMIN_PASSWORD", "試験用の既定"):
                        snap = shared.read(timeout=30)
                        ok = [pw.verify(w, snap) for w in ("試験用の合言葉", "試験用の既定", "")]
                    out = [snap.values, snap.source, no_parser(snap.problem), snap.master.state, no_parser(snap.master.problem), snap.master.note,
                           list(snap.master.rowids), no_parser(snap.json_problem), [v["values"] for v in kept], ok]
                    reads.append([statements if isinstance(statements, str) else enc(statements), control, how, cached, no_place(out, top)])
    return {"app_wide": app_wide, "keep_days": keep, "themes": themes, "users": users, "codes": codes, "matches": match, "shared": reads}


# ==================================================================
# ペ2 風袋計算の中身・バーコード・ラベルの割り付け
# ==================================================================
def digest(obj) -> str:
    """大きな答え(計算一式・紙面)は指紋で持つ。"""
    import hashlib
    data = obj if isinstance(obj, str) else json.dumps(obj, ensure_ascii=False, sort_keys=True)
    return hashlib.sha256(data.encode("utf-8")).hexdigest()[:12]


def fake_font(names, cmap, advances, upem=1000) -> bytes:
    """幅と名前だけを持つ、作り物の TrueType。"""
    import struct
    strings, records = b"", b""
    for platform, name_id, raw in names:
        records += struct.pack(">HHHHHH", platform, 1, 0x409, name_id, len(raw), len(strings))
        strings += raw
    tables = {
        b"cmap": cmap,
        b"head": struct.pack(">18xH34x", upem),
        b"hhea": struct.pack(">34xH", len(advances)),
        b"hmtx": b"".join(struct.pack(">Hh", a, 0) for a in advances),
        b"name": struct.pack(">HHH", 0, len(names), 6 + len(records)) + records + strings,
    }
    head, body, at = struct.pack(">IHHHH", 0x10000, len(tables), 0, 0, 0), b"", 12 + 16 * len(tables)
    for tag, data in tables.items():
        head += struct.pack(">4sIII", tag, 0, at + len(body), len(data))
        body += data
    return head + body


def cmaps() -> dict:
    """文字 → 字形の表の4つの形(0・4・6・12)。"""
    import struct
    wrap = lambda pid, eid, sub: struct.pack(">HHHHI", 0, 1, pid, eid, 12) + sub           # noqa: E731
    segs = [(0x20, 0x2F, 1 - 0x20, 0), (0x30, 0x39, 0, 8), (0x41, 0x5A, (30 - 0x41) & 0xFFFF, 0), (0xFFFF, 0xFFFF, 1, 0)]
    n, glyphs = len(segs), [17 + i for i in range(10)]
    segs[1] = (0x30, 0x39, 0, (n - 1) * 2)                                      # 字形の並びは、範囲の表のすぐ後ろ
    four = struct.pack(">HHHHHHH", 4, 0, 0, n * 2, 0, 0, 0) + struct.pack(f">{n}H", *[s[1] for s in segs]) + b"\0\0"
    four += struct.pack(f">{n}H", *[s[0] for s in segs]) + struct.pack(f">{n}H", *[s[2] & 0xFFFF for s in segs])
    four += struct.pack(f">{n}H", *[s[3] for s in segs]) + struct.pack(">10H", *glyphs)
    return {
        "0": wrap(1, 0, struct.pack(">HHH", 0, 262, 0) + bytes(range(256))),
        "4": wrap(3, 1, four),
        "6": wrap(3, 0, struct.pack(">HHHHH", 6, 0, 0, 0x20, 0x40) + struct.pack(">64H", *range(1, 65))),
        "12": wrap(3, 10, struct.pack(">HHIIIIII", 12, 0, 28, 0, 1, 0x20, 0x5A, 3)),
    }


def pena_labels(rng, many):
    from modules.packing_pena_label.app.models import TIP_CHOICES
    from modules.packing_pena_label.app.repositories.material_repo import MaterialTable
    from modules.packing_pena_label.app.services import (barcode39, label_align, label_layout, label_sheet, label_sheet_master,
                                                         list_calc, size_extra, size_master, tare_calc, tare_figure)
    from modules.packing_pena_label.app.services.workflow import Workflow
    pick, work = rng.choice, Path(tempfile.mkdtemp(dir=_WORK))
    data = ROOT / "modules" / "packing_pena_label" / "data"
    import csv
    with (data / "資材重量.csv").open(encoding="utf-8-sig", newline="") as f:
        fields, *records = list(csv.reader(f))

    # ---- 資材重量と風袋計算
    def changed(edit):
        rows = [list(r) for r in records]
        edit(rows)
        return [fields, rows]
    at = {n: fields.index(n) for n in ("梱包資材名", "単位質量", "係数")}

    def odd(rows):
        rows[1][at["単位質量"]], rows[2][at["係数"]], rows[3][at["単位質量"]] = "1,234.5", "", "2.5kg"
        rows.append(list(rows[4]))
        rows[-1][at["単位質量"]] = "999"                                        # 同じ名前は最初の行
        del rows[5:7]
        rows.append(["短い"])
    tables = [[fields, records], changed(odd), changed(lambda rows: [r.__setitem__(at["係数"], pick(["1", "1.05", 0.98, 1, None]))
                                                                     for r in rows]), [["管理番号"], [["1"]]], [[], []]]
    made = [MaterialTable(f, r, "x") for f, r in tables]
    packs, payloads = [], []
    for i in range(9000 if many else 420):
        pack = {"coils": float(pick([rng.randrange(1, 51), rng.randrange(6, 16), rng.randrange(1, 200) / 2, 0])), "coil_no": pick([1, 2, 3, 4, 1, 3]),
                "width": pick([73.0, 82.5, 53.5, 53.5, 40.0, 33.0, 63.0, 45.25]), "tip": pick([*TIP_CHOICES, *TIP_CHOICES, ""]),
                "cb": pick(["", "", "CheckBox1", "CheckBox2", "CheckBox3", "CheckBox5", "ck_08_53", "CheckBox108", "CheckBox6x"]),
                "ob": pick([0, 0, 1, 5, 6, 8, 13, 14, 15, 22]), "t1": pick([101.35, rng.randrange(1, 90000) / 100, 0.0]),
                "t2": pick([99.8, rng.randrange(1, 90000) / 1000]), "take1": rng.random() < 0.6, "take2": rng.random() < 0.6}
        which = pick([0, 0, 0, 1, 2]) if i > 4 else i
        mat = tare_calc.calculate_materials(made[which], pack["coils"], pack["coil_no"], pack["width"], pack["tip"], pack["cb"], pack["ob"],
                                            pack["t1"], pack["t2"], pack["take1"], pack["take2"])
        payload = Workflow._tare_payload(None, pack["coil_no"], pack["coils"], mat, pack["t1"], pack["t2"])
        full = i < 12
        packs.append([which, enc(pack), digest(vars(mat)), payload if full else digest(payload), list(tare_calc.form_values(mat)),
                      digest(tare_figure.figure_html(payload))])
        if full:
            payloads.append(payload)
    odd_payloads = []
    for p in payloads[:6]:
        p = json.loads(json.dumps(p))
        for key in rng.sample(list(p), 5):
            p[key] = pick([None, "", "1,020.5", "x", "12"]) if key not in ("display", "breakdown", "rows") else {}
        odd_payloads.append([p, tare_figure.section_svg(p), tare_figure.breakdown_svg(p)])
    lists = []
    for i in range(400 if many else 8):
        a = [pick([73.0, 53.5, 40.0]), pick(TIP_CHOICES), rng.randrange(1, 9000) / 100, rng.randrange(1, 9000) / 100, i % 2 == 0, i % 3 == 0,
             pick(["", "CheckBox5", "CheckBox108"]), pick([0, 6, 9])]
        lists.append([i % 3, enc(a), digest(list_calc.build_list(made[i % 3], *a))])
    heights = [[enc([c, w]), list_calc.quick_height(c, w)] for c in (1.0, 11.0, 10.0, 7.5, 50.0) for w in (53.5, 45.25)]

    # ---- バーコード
    letters = "0123456789ABCXYZ-. $/+%*"
    texts = ["*BJB7606500QR*", "*W111111-0101 10*", "", "  ", "**", "*", "a-b", "*あ*", "日本*x", "***", "*A*B*", "ß", "a\u3000b", "x&<>\"'"]
    texts += ["".join(pick(letters) for _ in range(rng.randrange(1, 24))) for _ in range(3000 if many else 40)]
    fonts = work / "fonts"
    fonts.mkdir()
    names = {"4": [(1, 1, b"Mac Name"), (3, 2, "Regular".encode("utf-16-be")), (3, 1, "K's BarCodeFont Code39".encode("utf-16-be"))],
             "0": [(1, 1, b" Old Mac ")], "6": [(3, 1, b"\0A\0"), (0, 1, b"zero")], "12": [(3, 1, "日本 Code".encode("utf-16-be")), (3, 1, b"\0B")]}
    files = {f"f{k}.ttf": fake_font(names[k], c, [300 + 7 * i for i in range(40 if k != "12" else 5)], 1000 if k != "6" else 2048)
             for k, c in cmaps().items()}
    files |= {"broken.otf": files["f4.ttf"][:150], "short.ttf": b"abc", "none.TTF": fake_font([], cmaps()["4"], []), "readme.txt": b"x"}
    for name, raw_ in files.items():
        (fonts / name).write_bytes(raw_)
    found = barcode39.list_fonts(str(fonts))
    codes = []
    for t in texts:
        w, h, size = pick([44.0, 60.5, 8.0, 100.0]), pick([9.0, 4.0, 12.5]), pick([2.2, 3.0])
        font, family = pick(sorted(files)), pick(["K's BarCodeFont Code39", "", 'a"b<c>'])
        drawn = answer(lambda: barcode39.svg(t, w, h, text_mm=size))
        codes.append([t, enc([w, h, size]), barcode39.caption(t), answer(barcode39.modules, t),
                      drawn if t == "*W111111-0101 10*" or not isinstance(drawn, str) else digest(drawn),
                      font, family, barcode39.font_html(t, w, h, family, text_mm=size, font_path=str(fonts / font))])
    widths = [[f, t, enc(barcode39.text_width_em(str(fonts / f), t))] for f in sorted(files) for t in ("*A1*", "Z", "09 -", "a", "")]
    picks = [[f, barcode39.pick_font_file(found, f)] for f in ("K's BarCodeFont Code39", "ks barcodefont code39", "old mac", "", "無い", "日本code")]
    css = [[t, barcode39.css_family_name(t), barcode39.css_url_path(t)] for t in ("K's Bar", ' a"b\\<x>\n', "(a) b.ttf", "")]

    # ---- 台紙へ書く値
    weights = ["20", "20.15", "２０．１５", "1,234", "", "abc", "1e3", " 7 ", "1e999", "nan", "-0.04"]
    cells = lambda m: [[r, c, v] for (r, c), v in sorted(m.items())]            # noqa: E731
    layout = []
    for ken, wt, kata, take in [("W111111", "20.15", "BJB7606500QR", 1), ("", "", "", 2), ("Z9-<1>", "1,234", "日本", 2)]:
        layout.append([ken, wt, kata, take, cells(label_layout.build_label_cells(ken, wt, kata, take)),
                       label_layout.build_label_rows(ken, wt, kata, take)])
    info = [[d, e, cells(label_layout.build_coil_info_cells(d, e, "11", "10", "900.0", "850.0", "1.1", "2.2", "3.0", "4.0")),
             [list(t) for t in label_layout.clear_coil_info_cells(d, e)]] for d, e in ((3, 92), (92, 0))]

    # ---- 印刷の割り付け
    def stock(**kw):
        base = json.loads((data / "label_stock.json").read_text(encoding="utf-8"))["stocks"][0]
        return {**base, **kw, "grid": {**base["grid"], **kw.get("grid", {})}}
    rules = [{"x1": 0, "x2": 10, "y1": 1}, {"x1": 5, "y1": 9, "y2": "2", "w": 0.5}, {"x1": 0, "x2": 3, "y2": 4}, {"x1": "x"}, {"x1": 1}, {"x2": 9, "w": 0}]
    stock_files = {
        "同梱": (data / "label_stock.json").read_text(encoding="utf-8"),
        "2つ": json.dumps({"stocks": [stock(id="a", grid={"cols": "3", "rows": 4, "headerRows": 0, "labelRows": 0, "pitchYMm": 5}), stock(
            id="b", name="", rules=rules, headerRules=rules, note=None, grid={"originXMm": 1.25, "originYMm": 3, "cellPadMm": 0, "ruleMm": 0.3},
            fields=[{"type": "barcode", "source": "barcodeKensa", "x": 1, "w": 50, "h": 10, "textSize": "x"},
                    {"source": "weight", "w": 6, "h": 3, "size": 4, "align": "right", "bold": True},
                    {"type": "static", "text": "見本<&'\">", "w": 9, "align": "center", "pad": 1}, {"source": "無い"}])]}, ensure_ascii=False),
        "壊れた": "{", "空": "{}", "読めない数": json.dumps({"stocks": [stock(grid={"cols": "x"})]}),
        "数でない欄": json.dumps({"stocks": [stock(fields=[{"x": "x"}])]}),
    }
    label = lambda i: {k: str(v) for k, v in label_layout.build_label_rows("W12345" + "6" * (i % 9), pick(["20.15", "1234.5"]),       # noqa: E731
                                                                           pick(["BJB7606500QR", "日本語の型番ﾊﾝｶｸ"]), 1)[i].items() if k != "cells"}
    head = {"sizeLabel": "1.0mm×53.5mm 　丈1", "kensaNo": "W1<2>", "weight": "20.2", "coil1": "11"}
    head |= {f["source"]: pick(["900.0", "123456789012345", "検番"]) for f in stock()["headerFields"] if f.get("source") and f["source"] not in head}
    labels, sheets = [label(i) for i in range(17)], []
    for name, body in stock_files.items():
        path = work / "stock.json"
        path.write_text(body, encoding="utf-8")
        for sid in ("", "b", "無い"):
            st = label_sheet.get_stock(str(path), sid)
            for count, cal, guides, font in [(16, (0, 0, 100), False, None), (17, (1.25, -0.5, 99.5), True, ["K's BarCodeFont Code39", "f4.ttf"]), (0, (0, 0, 100), True, None)]:
                blocks = [{"header": head, "labels": labels[:count]}]
                c = label_sheet.Calibration(*map(float, cal))
                html = answer(lambda: digest(label_sheet.render_blocks(
                    st, blocks, c, guides, "font" if font else "svg", font[0] if font else "", str(fonts / font[1]) if font else "")))
                sheets.append([name, sid, count, enc([float(v) for v in cal]), guides, font, html,
                               digest(label_sheet.render_ruler_page(st, c))])
    page = label_sheet.render_blocks(label_sheet.get_stock(str(data / "label_stock.json")), [{"header": head, "labels": labels[:1]}])
    fits = [[t, enc([s, w]), enc(label_sheet.fit_font_mm(t, s, w))] for t in ("", "ABC", "日本語ｶﾅ×℃①", "W" * 40, "👍가") for s in (2.1, 0.0) for w in (3.0, 30.0, -1.0)]

    # ---- 位置合わせ
    marks = [None, "", "100", "99.2", "１０１．５", " 98 ", "x", 100.4, 100, "160", "0", "75", "125"]
    cross = [None, "", "20", "19.35", "２２．５", "-5", "61", "abc", 20.005, "nan"]
    plans, nudges = [], []
    for _ in range(20000 if many else 220):
        cur = [pick([0.0, 1.25, -49.5, 49.99, 0.005]), pick([0.0, -2.5, 50.0]), pick([100.0, 99.5, 0.0, 149.9, -3.0, 50.2])]
        a = [pick(marks), pick(marks), pick(cross), pick(cross)] if rng.random() < 0.7 else [pick(["99.5", "101"]), None, pick(["18.5", None]), "21.25"]
        said = lambda fn, *x: (lambda: enc(fn(*x).to_dict()))                   # noqa: E731
        for out, fn, args in ((plans, label_align.plan, a), (nudges, label_align.nudge, [pick([None, "0.5", "-0.5", 0.1, "x", "１"]) for _ in range(3)])):
            try:
                got = said(fn, *cur, *args)()
            except label_align.AlignError as exc:
                got = str(exc)
            out.append([enc(cur), enc(args), got])
    words = [[enc([x, y, s]), label_align.describe(x, y, s), label_align.describe_html(x, y, s)]
             for x in (0.0, 1.25, -0.004) for y in (0.0, -2.0) for s in (100.0, 99.5, 0.0)]

    # ---- サイズ構成
    bundled = json.loads((data / "size_master.json").read_text(encoding="utf-8"))
    more = json.loads(json.dumps(bundled))
    more["sizes"][0] |= {"sizeCellLabel": {"1": "別の名前"}, "kataban": "NEW-1"}
    more["sizes"].append({"obIdx": [31, 32], "baseName": "2mm×10mm", "kataban": "Z", "symbol": "z", "dataRow": "3", "extraRow": 0, "widthMm": "10", "cbKey": "CheckBox116"})
    half = json.loads(json.dumps(bundled))
    half["sizes"][0]["kataban"] = "HALF"
    del half["sizes"][3]["symbol"]
    jsons = {"同梱": json.dumps(bundled, ensure_ascii=False), "直した": json.dumps(more, ensure_ascii=False), "途中が壊れた": json.dumps(half),
             "読めない": "{", "空": '{"sizes": []}'}
    extra = [{"obIdx": 15, "baseName": "1.2mm×45mm", "widthMm": 45.0, "kataban": "EX-15", "symbol": "x", "note": "備考"},
             {"obIdx": 17, "baseName": "1.0mm×73mm", "widthMm": 73.0, "kataban": "DUP", "symbol": "", "note": ""},
             {"obIdx": 13, "baseName": "9mm×9mm", "widthMm": 9.0, "kataban": "OB", "symbol": "", "note": ""},
             {"obIdx": 21, "baseName": "0.8mm×53.5mm", "widthMm": 53.5, "kataban": "D", "symbol": "", "note": ""},
             {"obIdx": 23, "baseName": "0.9mm×53.5mm", "widthMm": 53.5, "kataban": "EX-23", "symbol": "", "note": ""}]
    overlay = {1: ("上書き", ""), 2: ("", " KATA "), 15: ("足した", "OVER"), 99: ("無い", "x"), 5: ("1.0mm×53.5mm 　丈1", "BJB7606500QR")}

    def state(m):
        return {"all": [c.to_dict() | {"clears": c.clears_coil_on_select, "extra": m.is_extra(c.ob_idx), "note": m.note_of(c.base_name),
                                       "byName": m.width_from_sheet_name(c.ob_idx)} for c in m.all()],
                "pairs": [list(m.cb_to_pair(i)) for i in (0, 1, 6, 7, 108, 112, 116)], "none": [m.display_name(77), m.sheet_name(77), repr(m.width_of(77))]}
    masters = []
    for first in [None, *jsons]:
        path = work / f"size_{first}.json"
        if first:
            path.write_text(jsons[first], encoding="utf-8")
        m = size_master.SizeMaster(str(path) if first else None)
        steps = [["始め", None, None, digest(enc(state(m)))]]
        for what, arg in [("足す", extra), ("重ねる", overlay), ("読み直す", "直した"), ("足す", extra[:1]), ("読み直す", "読めない"), ("消す", None),
                          ("重ねる", {}), ("読み直す", "同梱"), ("読み直す", None), ("足す", [])]:
            if what == "足す":
                got = m.apply_extra(arg)
            elif what == "重ねる":
                got = m.apply_label_overlay(arg)
                arg = [[k, *v] for k, v in arg.items()]
            elif what == "消す":
                path.unlink(missing_ok=True)
                got = m.refresh_if_changed()
            else:
                other = work / "other.json"
                if arg:
                    other.write_text(jsons[arg], encoding="utf-8")
                got = m.reload(str(other) if arg else None)
                path = other if arg else path
            steps.append([what, arg, got, digest(enc(state(m)))])
        masters.append([first, enc(steps)])
    sizes = [[t, size_master.normalize_size_name(t)] for t in ("1.0mm×73mm", "1.25mm", "2mm×１０mm", "x", "73", "0.6mm×82.5mm")]
    select = [[cb, ob, size_master.is_extra_selection(cb, ob)] for cb in ("", "CheckBox6", "CheckBox100", "CheckBox108x", "ck_08_53", "CheckBox") for ob in (0, 14, 15)]

    # ---- 共有マスタの2つの表
    t_size, t_label = size_extra.TABLE_NAME, label_sheet_master.TABLE_NAME
    good = [[f'CREATE TABLE "{t_size}" ("管理番号", "サイズ名", "巾", "型番", "記号", "備考", "登録日時", "削除日時")'],
            [f'CREATE TABLE "{t_label}" ("管理番号", "シート名", "型番")']]
    for row in [(17, "1mm×2mm", 2.5, "A", "a", " 備 ", "", None), ("15", " 1.2mm×45mm ", "45", 123, None, None, "", ""), (19, "消した", 5, "", "", "", "", "2026"),
                (16, "偶数", 5, "", "", "", "", ""), (13, "小さい", 5, "", "", "", "", ""), (21, "", 5, "", "", "", "", ""), (23, "巾", "x", "", "", "", "", ""),
                (25, "巾0", 0, "", "", "", "", ""), (None, "番号なし", 5, "", "", "", "", ""), (27.0, "0.5mm×8mm", 8, 1.5, "", "", "", "")]:
        good.append([f'INSERT INTO "{t_size}" VALUES (?,?,?,?,?,?,?,?)', *row])
    for row in [(1, "名前", "KATA"), ("2", None, 77), ("x", "a", "b"), (None, "a", "b"), (1, "後の行", "勝つ")]:
        good.append([f'INSERT INTO "{t_label}" VALUES (?,?,?)', *row])
    shared = []
    ex, sheet = size_extra.SizeExtra(refresh_sec=0), label_sheet_master.LabelSheetMaster(refresh_sec=0)
    db = work / "master.sqlite3"
    for what in ("無い", "表あり", "同じ", "壊れた", "消えた", "表なし", "表あり", "空の道", "壊れた"):
        if what in ("表あり", "表なし"):
            db.unlink(missing_ok=True)
            make_db(db, good if what == "表あり" else [["CREATE TABLE x (a)"]])
        elif what == "壊れた":
            db.write_bytes(b"not a database" * 100)
        elif what == "消えた":
            db.unlink()
        arg = "" if what == "空の道" else str(db)
        rows = ex.load(arg)
        over = sheet.load(arg)
        shared.append([what, enc(rows), ex.ok, bool(ex.last_error), [[k, *v] for k, v in sorted(over.items())], sheet.serving_stale, bool(sheet.last_error)])
    return {"tables": enc(tables), "hashes": [t.content_hash() for t in made], "rows": [[[r["name"], r["mass"]] for r in t.as_rows()] for t in made],
            "packs": packs, "odd_figures": odd_payloads, "lists": lists, "heights": heights,
            "fonts": {k: v.hex() for k, v in files.items()}, "found": [list(f) for f in found], "codes": codes, "widths": widths, "picks": picks, "css": css,
            "weights": [[w, answer(label_layout.weight_text, w)] for w in weights], "layout": layout, "info": info,
            "stocks": stock_files, "head": head, "labels": labels, "sheets": sheets, "page": page, "fits": fits, "plans": plans, "nudges": nudges, "words": words,
            "jsons": jsons, "masters": masters, "sizes": sizes, "select": select, "good": enc(good), "shared": shared}


# ==================================================================
# ペ1 資材重量の読み方・マスタ管理
# ==================================================================
def pena_master(rng, many):
    from modules.packing_pena_label.app.repositories import access_bridge, csv_text, material_repo
    from modules.packing_pena_label.app.services import master_admin as MA
    pick, work = rng.choice, Path(tempfile.mkdtemp(dir=_WORK))

    def plain(value):
        text = json.dumps(value, ensure_ascii=False).replace(json.dumps(str(work))[1:-1], "<W>").replace("<W>\\\\", "<W>/")
        text = text.replace('"1.0e+16"', '"10000000000000000.0"')     # けた外れの小数の書き方は SQLite の版で違う
        text = re.sub(r"20\d\d-\d\d-\d\d \d\d:\d\d:\d\d", "<いま>", text)
        return json.loads(re.sub(r"\d{8}_\d{6}", "<時刻>", text))

    def dump(path):
        conn = sqlite3.connect(path)
        out = [[name, sql, [[enc(v) for v in r] for r in conn.execute('SELECT rowid, * FROM "%s"' % name)] if sql.startswith("CREATE TABLE") else []]
               for name, sql in conn.execute("SELECT name, sql FROM sqlite_master WHERE sql IS NOT NULL ORDER BY name").fetchall()]
        conn.close()
        for table in out:
            if table[0] == MA.HISTORY_TABLE:
                # 続けて直したときに秒が変わったかどうかだけの行は、比べない(行の番号も)
                table[2] = [[0, *r[1:]] for r in table[2] if not (r[9:10] and r[9] in ("更新日時", "登録日時")
                                                                   and all(str(v).startswith("20") for v in r[10:12]))]
        return out

    # ---- マスタ管理。1つの共有DBに、順に頼む
    weight, label, extra = "資材重量", "ラベル台紙一覧", "ペナラベル追加サイズ"
    bases = {
        "ふつう": [['CREATE TABLE "資材重量" ("管理番号" INTEGER, "梱包資材名" TEXT, "単位質量" TEXT, "係数" REAL, "更新日時" TEXT, "絵" BLOB)'],
                *[['INSERT INTO "資材重量" VALUES (?,?,?,?,?,?)', *r] for r in [(1, "テスラピン", "0.5", 1.0, "前", None), (2, "ﾎﾞｰﾄﾞ<&>'\"", "10", 1.05, None, b"\x01"),
                                                                          (10, "９", "9", None, "", b""), (9, None, "1,000", 1e16, "", None), (9, "a_b%", " ", 2, "", None)]],
                ['CREATE TABLE "ラベル台紙一覧" ("管理番号" INTEGER, "シート名" TEXT, "型番" TEXT, "他" TEXT)'],
                ['INSERT INTO "ラベル台紙一覧" VALUES (1, \'1.0mm×73mm 　丈1\', \'K-1\', \'x\')'],
                ['CREATE TABLE "ペナラベル追加サイズ" ("管理番号" INTEGER, "サイズ名" TEXT, "巾" REAL, "型番" TEXT, "記号" TEXT, "備考" TEXT, "登録日時" TEXT)'],
                ['INSERT INTO "ペナラベル追加サイズ" VALUES (15, \'1.2mm×45.0mm\', 45, \'EX\', \'x\', \'\', \'前\')'],
                ['CREATE TABLE "型番" ("a""b\'c" TEXT)'], ['CREATE TABLE "班員" (名前 TEXT)']],
        "表なし": [["CREATE TABLE x (a)"]],
        "前の版の履歴": [['CREATE TABLE "資材重量" ("管理番号" INTEGER, "梱包資材名" TEXT)'], ['INSERT INTO "資材重量" VALUES (1, \'A\')'],
                   ['CREATE TABLE "資材マスタ編集履歴" ("日時" TEXT, "PC" TEXT, "行" TEXT)'], ["INSERT INTO \"資材マスタ編集履歴\" VALUES ('前', '', '1')"],
                   ['CREATE TRIGGER "編集履歴_資材重量_更新" AFTER UPDATE ON "資材重量" BEGIN SELECT 1; END']],
        "多い": [['CREATE TABLE "資材重量" ("管理番号" INTEGER, "梱包資材名" TEXT)'], ["WITH RECURSIVE c(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM c WHERE i<230) "
                                                                    "INSERT INTO \"資材重量\" SELECT i, '名' || (i * 7 % 230) FROM c"]],
    }
    whos = [None, {"pc": "PC-1", "line": "L", "user": "u"}, {"pc": "PC-2", "line": "", "user": "", "mode": "テストモード"}, {"pc": "", "line": "x", "user": "y"}]
    pages = [("page", t, kw, sort, d) for t in (weight, label, extra) for kw, sort, d in (("", "", "asc"), ("1", "", ""), (" _ ", "単位質量", "desc"), ("無い", "", "asc"))]
    pages += [("page", weight, "", s, d) for s in ("単位質量", "係数", "絵", "無い列", "梱包資材名") for d in ("asc", "desc", "DESC")]
    fixed = [("tables",), *pages, ("page", "班員", "", "", ""), ("page", "", "", "", ""), ("page", " 資材重量 ", "", "", ""),
             ("install",), ("save", weight, 1, {"単位質量": "0.55"}, 1), ("save", weight, 1, {"単位質量": "0.55"}, 1), ("install",),
             ("save", weight, None, {"梱包資材名": "新しい", "単位質量": 3, "係数": 1.5, "更新日時": " "}, 2), ("save", weight, None, {"梱包資材名": "新しい", "単位質量": 3}, 2),
             ("save", weight, 99, {"単位質量": "1"}, 1), ("save", weight, 2, {"無い": 1, "これも": 2}, 1), ("save", weight, 2, {}, 1), ("save", weight, 2, [], 1),
             ("save", weight, 2, {"__行": 2}, 1), ("save", weight, 2, {"係数": None, "絵": True, "更新日時": "手で"}, 3), ("save", weight, 2, {"係数": 1, "単位質量": ["a"]}, 0),
             ("save", weight, 2, {"単位質量": {"a": 1}}, 0), ("save", label, 1, {"シート名": "新<名>", "型番": ""}, 1), ("save", label, 1, {"管理番号": 5, "他": 1}, 1),
             ("save", label, None, {"シート名": "a"}, 1), ("save", extra, 1, {"型番": "NEW", "備考": "b"}, 1), ("delete", extra, 1, 1), ("delete", extra, 1, 1),
             ("delete", extra, 7, 1), ("delete", label, 1, 1), ("delete", weight, 3, 2), ("delete", weight, 3, 2), ("delete", weight, 1, 0),
             ("save", "班員", 1, {"名前": "a"}, 1), ("delete", "班員", 1, 1), ("page", extra, "", "", ""), ("page", weight, "", "", ""), ("tables",)]
    runs = []
    for i in range(300 if many else 12):
        base = list(bases)[i % 4]
        ops = [list(o) for o in fixed] if i < 4 else [pick([
            ["save", pick([weight, weight, label, extra]), pick([None, 1, 2, 3, 4]), {k: pick(["1", 2, None, "x'\"", 0.1, ""]) for k in rng.sample(
                ["梱包資材名", "単位質量", "係数", "型番", "シート名", "備考", "更新日時"], rng.randrange(1, 4))}, rng.randrange(4)],
            ["delete", pick([weight, extra]), rng.randrange(1, 6), rng.randrange(4)], ["page", pick([weight, label]), pick(["", "1"]), "", ""], ["install"]]) for _ in range(12)]
        path = work / f"m{i}.sqlite3"
        make_db(path, bases[base])
        conn = sqlite3.connect(path)
        conn.close()
        repo = material_repo.MaterialRepository("", "", prefer_access=False, db_path=str(path))
        steps = []
        for op in ops:
            what, args = op[0], op[1:]
            try:
                if what == "tables":
                    got = MA.tables(repo)
                elif what == "page":
                    got = MA.page(repo, args[0], args[1], sort=args[2], sort_dir=args[3])
                elif what == "install":
                    with mock.patch.object(MA, "_pc_name", return_value="この PC"):
                        got = MA.install_triggers(str(path)) and None or None
                else:
                    who = whos[args[-1]]
                    with mock.patch.object(MA, "_pc_name", return_value=(who or {}).get("pc", "")):
                        got = MA.save_row(repo, *args[:3], who=who) if what == "save" else MA.delete_row(repo, *args[:2], who=who)
            except MA.Refused as exc:
                got = {"refused": exc.kind, "status": exc.status, "message": exc.message}
            steps.append([enc(op), enc(plain(got))])
        for extra_file in work.glob("*.bak"):
            extra_file.unlink()
        runs.append([base, steps, plain(dump(path))])
    odd = []
    for name in ("", "無い", "壊れた"):
        path = work / f"{name}.sqlite3" if name else ""
        if name == "壊れた":
            path.write_bytes(b"not a database" * 100)
        repo = material_repo.MaterialRepository("", "", prefer_access=False, db_path=str(path))
        got = [MA.editable_why_not(repo), MA.tables(repo)]
        for fn in (lambda: MA.page(repo, weight), lambda: MA.save_row(repo, weight, 1, {"a": 1}), lambda: MA.delete_row(repo, weight, 1)):
            try:
                got.append(fn())
            except MA.Refused as exc:
                got.append({"refused": exc.kind, "status": exc.status, "message": exc.message})
            except sqlite3.Error as exc:
                got.append({"broken": str(exc)})
        odd.append([name, plain(got)])

    # ---- 資材重量の読み方。同じ場所を、中身を変えながら順に読む
    good = [['CREATE TABLE "資材重量" ("管理番号" INTEGER, "梱包資材名" TEXT, "単位質量", "係数" REAL)'],
            ['INSERT INTO "資材重量" VALUES (1, \'テスラピン\', 0.5, 1)'], ['INSERT INTO "資材重量" VALUES (2, \'板\', NULL, 1.05)']]
    other = [*good, ['INSERT INTO "資材重量" VALUES (3, \'足した\', 7, NULL)']]
    csvs = {"utf8": "管理番号, 梱包資材名 ,単位質量,係数\r\n1,テスラピン,0.5,1\r\n\r\n , ,\n2,\"板,\n大\",\"1,000\",\n".encode(),
            "bom": "\ufeff梱包資材名,単位質量\nA,1\n".encode(), "cp932": "梱包資材名,単位質量\nﾎﾞｰﾄﾞ①,2\n".encode("cp932"), "空": b"", "だめ": b"a,b\n\x81\x00,1\n", "途中": b"ab\x81"}
    db, table = work / "master.sqlite3", work / "資材.csv"
    acts = [("db", good), ("same", None), ("db", other), ("db", [["CREATE TABLE x (a)"]]), ("db", None), ("csv", "utf8"), ("csv", "cp932"), ("db", good),
            ("壊れた", None), ("csv", "だめ"), ("csv", None), ("clear", None), ("csv", "途中"), ("csv", "空"), ("csv", "bom"), ("clear", None), ("csv", None)]
    reads = []
    for places in (("db", "csv"), ("db", ""), ("", "csv"), ("", "")):
        for check in (True, False):
            db.unlink(missing_ok=True)
            table.unlink(missing_ok=True)
            repo = material_repo.MaterialRepository("", str(table) if places[1] else "", prefer_access=False, refresh_sec=0, db_path=str(db) if places[0] else "")
            steps = []
            for n, (what, arg) in enumerate(acts):
                if what == "clear":
                    repo.clear_cache()
                elif what == "csv":
                    table.unlink(missing_ok=True)
                    if arg:
                        table.write_bytes(csvs[arg])
                        os.utime(table, (1_700_000_000 + n, 1_700_000_000 + n))
                elif what != "same":
                    db.unlink(missing_ok=True)
                    if what == "壊れた":
                        db.write_bytes(b"not a database" * 100)
                    elif arg:
                        make_db(db, arg)
                    if db.exists():
                        os.utime(db, (1_700_000_000 + n, 1_700_000_000 + n))
                try:
                    t = repo.load(check_now=check)
                    got = [t.fields, enc(t.records), t.content_hash(), t.is_empty(), Path(t.source).name]
                except access_bridge.AccessError as exc:
                    got = str(exc)
                said = {k: v for k, v in repo.describe().items() if k not in ("readAt", "asOf")}
                steps.append(plain([what, got, said, repo.last_error, bool(repo.describe()["asOf"]), Path(repo.cache_info()["sourcePath"]).name]))
            reads.append([list(places), check, steps])
    raws = [bytes(rng.randrange(256) if rng.random() < 0.3 else pick(b"a,\"\n\r 1") for _ in range(rng.randrange(1, 12))) for _ in range(20000 if many else 150)]
    texts = []
    for raw in [*csvs.values(), *raws]:
        table.write_bytes(raw)
        try:
            got = csv_text.read_rows(str(table))
        except UnicodeDecodeError as exc:
            got = str(exc)
        texts.append([raw.hex(), got])
    return {"bases": enc(bases), "whos": whos, "runs": runs, "odd": odd, "acts": enc(acts), "csvs": {k: v.hex() for k, v in csvs.items()}, "reads": reads, "texts": texts}


# ==================================================================
# ペ3・ペ4 入力の状態・状態DB・設定・配布設定・手本
# ==================================================================
PENA_LOCAL = "PackingPenaLabel"
JSON_REASON = r"(?:Expecting|Extra data|Unterminated|Invalid)[\w ',\\]*: line \d+ column \d+ \(char \d+\)|[a-zA-Z][\w `',:\\]* at line \d+ column \d+"


def placed(value, root):
    """試験のフォルダと時刻・JSON の読めない理由を印に、道の区切りを / に。"""
    once = json.dumps(str(root))[1:-1]
    text = json.dumps(enc(value), ensure_ascii=False).replace(json.dumps(once)[1:-1], "<W>").replace(once, "<W>")
    text = re.sub(r'<W>[^"（(）)]*', lambda m: m.group().replace("\\" * 4, "/").replace("\\" * 2, "/"), text)
    text = re.sub(r"20\d\d-\d\d-\d\d \d\d:\d\d:\d\d", "<いま>", text)
    # 手元の写しの場所と名前(実行のたびに変わる)
    text = re.sub(r'([^"]*cpt_src_[^"/\\]*[/\\]+)?(?:[0-9a-f]+|copy)_\d+\.(?:sqlite3|db)', "<写し>", text)
    return json.loads(re.sub(JSON_REASON, "<JSON>", text))


def pena_state(rng, many):
    from modules.packing_pena_label.app.models import FormState
    from modules.packing_pena_label.app.repositories.sqlite_store import Store, is_network_path
    from modules.packing_pena_label.app.services import validation as V
    pick = rng.choice

    # ---- 入力の状態
    odd = [None, "", "1", " 2 ", "4", "TIP950", "TIP1000", "x", "1000", "３"]     # 画面からも状態DB からも、文字だけが来る
    four = lambda: pick([None, {}, {str(i): pick(odd) for i in rng.sample(range(1, 6), 3)}])   # noqa: E731
    names = ["tip", "tipNote", "lotNo", "lotKensa", "kensaNo", "weight1", "weight2", "lblKensaNo", "lblSize1", "lblWeight1", "lblSize2", "lblWeight2"]
    forms = []
    for i in range(20000 if many else 250):
        d = {"selectedOb": pick([0, 0, 1, 2, 7, 8, 14, 15, 16, 101, None, "3", 2.0]), "selectedCb": pick([0, 0, 0, 1, 3, 7, None]), "namedCb": pick([False, False, True, None, 1])}
        d.update({k: pick(odd[1:] if k == "tip" else odd) for k in names if rng.random() < 0.6})
        d.update({k: four() for k in ("coilH", "nw", "gw", "ta") if rng.random() < 0.6})
        try:
            st = FormState.from_dict(d if i else {})
            got = [st.to_dict(), st.all_coil_empty(), V.check_weight_inputs(st), V.validate_settings(st)]
        except Exception:                           # noqa: BLE001
            got = {"err": True}
        forms.append([enc(d if i else {}), enc(got)])
    pool = "AB12 0-_ー・.:/ａＢ１２３ｱア漢9Z\n　+eE%"
    texts = ["", "NAB123", "NAB1234", "NA1B2C3", "N1234567", "TA1234", "TAB12 34", "A123B4", "AB12C34", "AB123C4", "Ａ12", "1000", "1,000", "1.5", ".", "-1", "1e3", "４５", "inf", "nan", " 12 "]
    texts += ["".join(pick(pool) for _ in range(rng.randrange(1, 10))) for _ in range(20000 if many else 300)]
    texts += ["".join([pick("NTABK0"), pick("AB01"), *(pick("0129AB") for _ in range(rng.randrange(3, 7)))]) for _ in range(20000 if many else 300)]
    checks = [[t, enc([V.is_lot_no(t), V.normalize_kensa_no(t), V.validate_kensa_no(t), V.validate_kensa_no(V.normalize_kensa_no(t)), answer(V.weight_number, t),
                       V.filter_alnum_upper(t), V.filter_numeric_text(t), V.filter_coil_text(t)])] for t in texts]

    # ---- 状態DB
    work = Path(tempfile.mkdtemp(dir=_WORK))
    acts = [["header", 1], ["all_tare"], ["kv", "無い"], ["log", 5]]
    payloads = [{"a": 1, "あ": [1.5, None, True]}, [], "文字\n\"", 0, {"b": {"c": 1e16}}, None]
    for _ in range(4000 if many else 160):
        ob = rng.randrange(1, 4)
        acts.append(pick([["set_header", ob, pick(["", "NAB123"]), pick(["", "1000kg"]), pick(["K", "ｱ'\""])], ["header", ob],
                          ["put", ob, [[rng.randrange(1, 5), rng.randrange(1, 5), pick(["", "x", "あ\n"])] for _ in range(rng.randrange(0, 4))]],
                          ["clear", ob, pick([[], [[1, 1], [2, 3]]])], ["cell", ob, 1, 1], ["cells", ob], ["tare", rng.randrange(1, 5), pick(payloads)],
                          ["all_tare"], ["clear_tare"], ["set_kv", pick("ab"), pick(payloads)], ["kv", pick("abc")], ["del_kv", pick("ab")],
                          ["add_log", pick(["計算", "印刷画面"]), pick(["", "題"]), pick(payloads)], ["log", rng.randrange(0, 6)], ["close"]]))
    store = Store(str(work / "state.sqlite3"))
    steps = []
    for act in acts:
        what, a = act[0], act[1:]
        got = {"header": lambda: store.get_sheet_header(*a), "set_header": lambda: store.set_sheet_header(*a),
               "put": lambda: store.put_cells(a[0], {(r, c): v for r, c, v in a[1]}), "clear": lambda: store.clear_cells(a[0], [tuple(x) for x in a[1]]),
               "cell": lambda: store.get_cell(*a),
               "cells": lambda: [[r, c, v] for (r, c), v in store.get_cells(*a).items()], "tare": lambda: store.set_tare(*a),
               "all_tare": lambda: [[k, v] for k, v in store.all_tare().items()], "clear_tare": store.clear_tare, "set_kv": lambda: store.set_kv(*a),
               "kv": lambda: store.get_kv(*a), "del_kv": lambda: store.del_kv(*a), "add_log": lambda: store.add_log(*a), "log": lambda: store.recent_log(*a),
               "close": store.close}[what]()
        steps.append([enc(act), placed(got, work)])
    store.close()
    conn = sqlite3.connect(work / "state.sqlite3")
    dump = [[name, sql] for name, sql in conn.execute("SELECT name, sql FROM sqlite_master ORDER BY name")]
    raw = {t: [[enc(v) for v in r] for r in conn.execute(f"SELECT * FROM {t} ORDER BY 1, 2, 3")] for t in ("sheet_state", "sheet_cell", "tare_result", "kv_store", "work_log")}
    conn.close()
    nets = [[t, is_network_path(t)] for t in (r"\\srv\x", "//srv/x", "", "a", r"\x")]
    return {"forms": forms, "texts": checks, "steps": steps, "dump": dump, "rows": placed(raw, work), "nets": nets}


def pena_settings(rng, many):
    from common import app_config, dist_settings
    from modules.packing_pena_label.app import config as C
    from modules.packing_pena_label.app.services import csv_sample, distribution as D, settings as S
    pick = rng.choice
    root = ROOT / "modules" / "packing_pena_label"
    shipped = {"app_id": "x", "version": "9", "aim_ref_path": "<W>/共有", "prefer_access": True, "port": "8000", "label_scale_pct": 99, "知らない": 1,
               "access_timeout_sec": "読めない", "monitor_level": 2, "visible_sizes": ["a"], "line_name": None}
    first = {"pena/config/app.json": json.dumps(shipped, ensure_ascii=False), "pena/data/資材重量.csv": (root / "data" / "資材重量.csv").read_text(encoding="utf-8-sig"),
             "pena/data/型番.csv": "見出し,b\r\n1,2\r\n\r\n3,4", "共有/梱包資材マスタ.accdb": "x", "共有/a.csv": "x", "べつ/読む.txt": "x", "べつ/m.sqlite3": "x"}
    own = f"local/{PENA_LOCAL}/config/local.json"
    dist = "app/配布設定/packing_pena_label/設定.json"
    good = {"format": 1, "created_at": "2026-01-01 00:00:00", "created_on": "PC-A", "settings": {
        "aim_ref_path": "<W>/べつ/", "port": 9000, "test_mode": "on", "label_scale_pct": "101.5", "db_idle_close_sec": "x", "知らない": 1, "record_format": "both", "line_name": ""}}
    values = {"": ["", None, " ", "x", 1, True, 2.5, [], "<W>/無い", "a" * 5], "bool": [True, False, "on", "TRUE", " 1 ", "0", 0, 1, None, "はい"],
              "int": [0, 1, "12", " 30 ", "1.9", "-3", "99999999", "1e2", "nan", "abc", "", None, True, 7.5, "１２", 1000, 120],
              "float": [0, "0.5", "-1.25", 100, 99, 99.0, "101", "1e400", "", None, "50", 1000, -30, "x"], "choice": ["csv", "both", " jsonl ", "x", "", None, 0],
              "dir": ["<W>/共有", "<W>/共有/", "<W>/べつ", "<W>/無い", "<W>/app/中", "<W>/app", "<W>/べつ/読む.txt", "", " ", None, "x", 5, *(["C:\\", "/", "///"] if many else [])],     # 根の道は OS で答えが違うので、置いておく見本には入れない
             
              "file": ["<W>/共有/a.csv", "<W>/べつ/読む.txt", "<W>/べつ", "<W>/無い.csv", '"<W>/共有/a.csv"', "", None]}
    specs = {s.key: s for s in S.SETTINGS}

    def a_value(key):
        s = specs.get(key)
        if s is None:
            return 1
        pool = values.get(s.kind, values[""])
        return pick([c[0] for c in s.choices]) if s.choices and rng.random() < 0.5 else pick(pool)
    keys = list(specs)
    fixed = [["config"], ["describe"], ["summary"], ["start"], ["reset"], ["save", {}], ["save", {"無い": 1}], ["export", ["line_name"]], ["export", []], ["export", ["無い", "x"]],
             ["save", {"line_name": " L1 ", "port": 1, "test_mode": True}], ["save", {"line_name": "L1", "test_mode": "0"}], ["describe"], ["export", ["line_name", "aim_ref_path", "db_idle_close_sec", "test_mode", "record_dir", "port"]],
             ["summary"], ["export", ["line_name", "aim_ref_path"]], ["save", {"line_name": "L2"}], ["start"], ["reapply"], ["config"], ["remove"], ["summary"], ["remove"], ["reapply"],
             ["put", dist, json.dumps(good, ensure_ascii=False)], ["summary"], ["start"], ["config"], ["start"], ["reapply"], ["describe"], ["summary"],
             ["put", dist, "{壊れ"], ["summary"], ["start"], ["put", dist, '{"format": 2, "settings": {"port": 1}}'], ["summary"], ["put", dist, '{"format": 1, "settings": {"x": 1}}'], ["start"],
             ["put", dist, "\ufeff" + json.dumps(good, ensure_ascii=False)], ["put", own, "{壊れ"], ["config"], ["start"], ["reapply"], ["save", {"line_name": "x"}], ["export", ["line_name"]], ["reset"], ["reset"],
             ["put", own, "[1]"], ["save", {"line_name": "x"}], ["put", own, '{"_x": 1, "port": true, "material_refresh_sec": 5.9, "prefer_access": "no", "label_offset_x_mm": "1", "app_name": 5, "visible_sizes": null}'],
             ["config"], ["describe"], ["save", {"aim_ref_path": "<W>/共有/"}], ["save", {"aim_ref_path": "<W>/無い"}], ["save", {"record_dir": "<W>/app/記録"}],
             *[["sample", k, v] for k in ("material_csv_file", "kataban_csv_file", "x") for v in ("", None, "<W>/出/a.csv", '"<W>/べつ/手本"', "<W>/べつ/手本.csv", "<W>/べつ", "<W>/べつ/b.CSV", "<W>/共有/a.csv", "<W>/べつ/c.txt")],
             *[["check", k, v] for k in ("aim_ref_path", "record_dir", "material_csv_file", "kataban_csv_file", "label_stock_file", "port", "無い") for v in values["dir"] + values["file"]]]
    runs = []
    for n in range(60 if many else 4):
        ops = fixed if n == 0 else [pick([
            ["save", {k: a_value(k) for k in rng.sample(keys + ["無い"], rng.randrange(1, 4))}], ["save", {k: a_value(k) for k in rng.sample(keys, 1)}], ["check", pick(keys), pick(values["dir"] + values["file"])],
            ["changed", {k: a_value(k) for k in rng.sample(keys + ["無い"], 6)}], ["export", rng.sample(keys, rng.randrange(1, 9))], ["reapply"], ["start"], ["summary"], ["describe"], ["config"], ["reset"],
            ["put", dist, json.dumps({**good, "settings": {k: a_value(k) for k in rng.sample(keys, 5)}}, ensure_ascii=False)]]) for _ in range(40)]
        w = Path(tempfile.mkdtemp(dir=_WORK)).resolve()
        here = lambda v: json.loads(json.dumps(v, ensure_ascii=False).replace("<W>", json.dumps(str(w))[1:-1]))   # noqa: E731,B023
        plant(w, first)
        for text_file in w.rglob("*.json"):
            text_file.write_text(text_file.read_text(encoding="utf-8").replace("<W>", json.dumps(str(w))[1:-1]), encoding="utf-8")
        (w / "app").mkdir(exist_ok=True)
        steps, before = [], {}
        with mock.patch.object(C, "ROOT_DIR", str(w / "pena")), mock.patch.object(C, "local_app_dir", lambda *_: str(w / "local" / PENA_LOCAL)), \
                mock.patch.object(app_config, "APP_ROOT", w / "app"), mock.patch.object(dist_settings, "APP_ROOT", w / "app"), mock.patch.object(D, "DIR", w / "app" / "配布設定" / "packing_pena_label"), \
                mock.patch.object(D, "_default_out", lambda: "<既定>"), mock.patch("platform.node", return_value="PC-A"), mock.patch.object(S, "password_ok", lambda p: p == "合"), \
                mock.patch.dict(os.environ, {k: v for k, v in os.environ.items() if not k.startswith("PPL_")}, clear=True), mock.patch.object(sys, "stderr", open(os.devnull, "w", encoding="utf-8")):  # noqa: SIM115
            for op in ops:
                cfg = C.load_config()
                cfg.url_prefix = "/pena"
                what, a = op[0], here(op[1:])
                if what == "put":
                    text = op[2].replace("<W>", json.dumps(str(w))[1:-1])
                    (w / a[0]).parent.mkdir(parents=True, exist_ok=True)
                    (w / a[0]).write_text(text, encoding="utf-8", newline="")
                    got = None
                elif what == "config":
                    skip = ("version", "build", "app_name")
                    got = [{k: v for k, v in cfg.to_dict().items() if k not in skip}, {k: v for k, v in cfg.sources.items() if k not in skip and v != "default"}, cfg.accdb_path, cfg.export_dir, cfg.size_master_path]
                else:
                    try:
                        got = {"save": lambda: S.save(a[0], cfg), "check": lambda: S.check_input(cfg, *a), "describe": lambda: S.describe(cfg),       # noqa: B023
                               "changed": lambda: S.changed_path_keys(a[0], cfg), "reset": lambda: S.reset(cfg), "summary": lambda: D.summary(cfg),         # noqa: B023
                               "export": lambda: D.export("合", a[0], cfg).to_dict(), "remove": lambda: D.remove("合").to_dict(), "start": lambda: D.apply_on_start(cfg).to_dict(),   # noqa: B023
                               "reapply": lambda: D.reapply("合", cfg).to_dict(), "sample": lambda: csv_sample.write_sample(cfg, *a)}[what]()           # noqa: B023
                    except Exception as exc:        # noqa: BLE001 - 思わず止まるところも同じか
                        got = {"err": True} if many else {"err": type(exc).__name__}
                files = {k: v for k, v in tree(w).items() if k not in first or first[k] == "x" and v != "x"}
                files, now = None if placed(files, w) == before else placed(files, w), placed(files, w)
                before = now
                steps.append([op, placed(got, w), files])
        runs.append(steps)
    return {"first": first, "runs": runs}


def pena_lookup(rng, many):
    """ロット番号から検査番号・コイル外径を引き、近いチップボールを選ぶ。"""
    from common import source_copy
    from common import source_db as shared_db
    from modules.packing_details.meisai import config as MC, lot_lookup, source_db as details_db
    from modules.packing_material_calculation.coil_tool import config as CC
    from modules.packing_pena_label.app.services import coil_outer
    pick = rng.choice
    lots = ["NAB101", "NAB102", "TA1", "L9"]
    firsts = {"仕掛ロット": "SIKALOT.sqlite3", "仕掛引当": "SIKAHIKI.sqlite3", "仕掛受注": "SIKAODR.sqlite3"}
    old = ["ﾛｯﾄ番号", "BOX設計_縦割数", "BOX設計_横割数", "BOX実績_作業開始_日付"]
    shapes = [["ﾛｯﾄ番号", "検査番号"], ["ﾛｯﾄ番号", "検査ＮＯ", "x"], ["ﾛｯﾄ番号", "ｹﾝｻ番号"], ["ﾛｯﾄ番号", "検査日", "検品"], ["ﾛｯﾄ番号"], ["番号"],
              [*old, "BOX実績_ｺｲﾙ内径", "BOX実績_ｺｲﾙ肉厚"], [*old, "BOX実績_ｺｲﾙ内径", "BOX実績_ｺｲﾙ肉厚", "検番"], ["ﾛｯﾄ番号", "BOX実績_ｺｲﾙ内径", "BOX実績_ｺｲﾙ肉厚"], old]
    cells = {"ﾛｯﾄ番号": [*lots, " NAB101 ", "nab101", None], "BOX実績_作業開始_日付": ["2026/01/05", "2026/11/02", "2025/3/1", "", None], "BOX実績_ｺｲﾙ内径": [508, 400.5, "508", " 300 ", 0, None, "x"],
             "BOX実績_ｺｲﾙ肉厚": [100, 80.25, "120", 221, 0, "", None, 246]}
    kensa = ["0000000000", "K123", " k9 ", "", None, 0, 12, "００", 1.5]

    def a_file():
        if rng.random() < 0.06:
            return "これは DB ではありません" * 40
        out = []
        for table in rng.sample(["仕掛", "SIKA", "別"], pick([1, 1, 1, 2])):
            cols = pick(shapes)
            out.append([f"CREATE TABLE \"{table}\" ({', '.join(chr(34) + c + chr(34) for c in cols)})"])
            for _ in range(rng.randrange(0, 9)):
                out.append([f"INSERT INTO \"{table}\" VALUES ({', '.join('?' * len(cols))})", *(enc(pick(cells.get(c, kensa))) for c in cols)])
        return out
    runs = []
    for _ in range(110 if many else 30):
        w = Path(tempfile.mkdtemp(dir=_WORK)).resolve()
        for d in ("台帳", "梱包課", "第2", "アプリ"):
            (w / d).mkdir()
        two = rng.random() < 0.7
        ls4 = pick(["LS4LOT.sqlite3", "LS4LOT.sqlite3", "実績_LS4", "LS4.sqlite3"])
        renamed = pick([{}, {"仕掛当工程": "実績2.sqlite3"}, {"仕掛ロット": "ロット2", "仕掛当工程": "LS4.sqlite3"}])
        seconds = {**firsts, "仕掛当工程": ls4, **renamed}
        results = [["梱包課", pick(["LS4LOT.sqlite3", "LS4LOT", "実績_R.sqlite3"])], pick([None, ["第2", pick(["LS4LOT", "実績_R", "実績2.sqlite3"])]])]
        names = [("台帳", n) for n in firsts.values()] + [("梱包課", ls4), ("梱包課", "実績_R.sqlite3"), ("アプリ", "SIKALOT.sqlite3"), ("アプリ", "LS4LOT.sqlite3")] + [("第2", n) for n in seconds.values()] + [("第2", "実績_R.db")]
        names = [f"{d}/{n if '.' in n else n + '.sqlite3'}" for d, n in names]
        ops = [["file", n, a_file()] for n in dict.fromkeys(names) if rng.random() < 0.65]
        for _ in range(3):
            ops += [["lookup", pick([*lots, " nab101 ", ""]), rng.random() < 0.8] for _ in range(4)] + [["choose", pick([*lots, " NAB101", ""]), pick(["TIP950", "TIP750", "", "x"])] for _ in range(4)]
            ops += [pick([["gone", pick(["台帳", "梱包課", "第2"])], ["back"], ["file", pick(names), a_file()], ["rm", pick(names)]]) for _ in range(2)]
        ops += [["back"], ["copies"], ["lookup", "NAB101", True]]
        steps = []
        there = lambda p: p if p.exists() else None     # noqa: E731
        with mock.patch.object(MC, "APP_DIR", w / "アプリ"), mock.patch.object(MC, "lot_db_dir", lambda: w / "台帳"), mock.patch.object(MC, "konpo_db_dir", lambda: w / "梱包課"), \
                mock.patch.object(MC, "konpo_db_files", lambda: {"仕掛当工程": ls4}), mock.patch.object(MC, "lot_db_dir2", lambda: w / "第2" if two else None), mock.patch.object(MC, "lot_db2_files", lambda: seconds), \
                mock.patch.object(CC, "konpo_db_dir", lambda: w / results[0][0]), mock.patch.object(CC, "konpo_db_file", lambda: results[0][1]), \
                mock.patch.object(CC, "lot_db_dirs", lambda: [w / "台帳"] + ([w / results[1][0]] if results[1] else [])), mock.patch.object(CC, "ls4_db2_file", lambda: results[1][1] if results[1] else ""), \
                mock.patch.object(coil_outer, "SOURCES_TTL_SEC", 0), mock.patch.object(shared_db, "LOCATE_WAIT_SEC", 0), mock.patch.object(shared_db, "LOCATE_REMEMBER_SEC", 0), \
                mock.patch.object(details_db, "LOCATE_WAIT_SEC", 0):
            for op in ops:
                what, a, got = op[0], op[1:], None
                if what == "file":
                    if (w / a[0]).parent.exists():
                        (w / a[0]).unlink(missing_ok=True)
                        if isinstance(a[1], str):
                            (w / a[0]).write_text(a[1], encoding="utf-8")
                        else:
                            make_db(w / a[0], a[1])
                elif what == "rm":
                    (w / a[0]).unlink(missing_ok=True)
                elif what == "gone":
                    if there(w / a[0]):
                        (w / a[0]).rename(w / (a[0] + "_無い"))
                elif what == "back":
                    for d in w.glob("*_無い"):
                        d.rename(w / d.name[:-3])
                elif what == "lookup":
                    got = lot_lookup.lookup(a[0], kensa=a[1])
                elif what == "copies":
                    got = lot_lookup.refresh_copies()
                else:
                    got = list(coil_outer.choose(a[0].strip(), a[1]))
                steps.append([op, placed(enc(got), w)])
        runs.append({"ls4": ls4, "second": [two, seconds], "results": results, "steps": steps})
        source_copy.forget()
    tips = [[enc(v), coil_outer.nearest_tip(v)] for v in [0.0, 700.0, 850.0, 1025.0, 1e9, *(rng.uniform(500, 1400) for _ in range(40)), *(float(rng.randrange(600, 1300)) for _ in range(60))]]
    return {"runs": runs, "tips": tips}


def pena_all_size(rng, many):
    """全サイズのラベルと、計算・印刷の記録のファイル。"""
    from modules.packing_pena_label.app.repositories.sqlite_store import Store
    from modules.packing_pena_label.app.routes.api import ApiRoutes
    from modules.packing_pena_label.app.services import all_size as A
    pick = rng.choice
    names = ["0.6×80×Coil", "1.0×63.0×Coil", "2.0×100", "あ"]

    def csv_of():
        head = pick(["サイズ名,記号,型番,備考", "サイズ名,記号,型番,備考", "記号,型番,サイズ名", "サイズ名,型番,型番", "x,y", " サイズ名,記号,型番"])
        return head + "\r\n" + "".join(",".join(pick([*names, "", " ", "K1", " 2 ", '"a,b"']) for _ in range(rng.randrange(1, 6))) + "\r\n" for _ in range(rng.randrange(0, 7)))

    def db_of():
        if rng.random() < 0.15:
            return "壊れた DB" * 200
        cols = pick([["サイズ名", "記号", "型番", "備考"], ["型番", "サイズ名"], ["x"]])
        table = pick(["型番", "型番", "型番", "別"])
        return [[f"CREATE TABLE \"{table}\" ({', '.join(cols)})"], *([f"INSERT INTO \"{table}\" VALUES ({', '.join('?' * len(cols))})", *(enc(pick([*names, None, "", " K ", 5, 1.5])) for _ in cols)] for _ in range(rng.randrange(0, 6)))]
    weights = ["", "", "1000", "980.5", " ", "-", "0", "1,000", "x"]
    runs = []
    for _ in range(300 if many else 60):
        w = Path(tempfile.mkdtemp(dir=_WORK)).resolve()
        where = [str(w / "k.csv"), pick(["", str(w / "m.sqlite3"), str(w / "m.sqlite3")])]
        ops = [["csv", csv_of()], *([["db", db_of()]] if rng.random() < 0.6 else []), ["open"], ["rows"]]
        for _ in range(12):
            combo = pick([*names, "", "無い"])
            good = rng.random() < 0.6
            ops.append(pick([["submit", combo, pick(["N6X0945", "H5Z1404", "n6x0945"] if good else ["", "x", "Ｋ1", "K123"]), pick([True, False] if good else [None, True, False]), [pick(weights[:4] if good else weights) for _ in range(4)]]] * 5
                            + [["targets", combo], ["targets", combo], ["drift", combo], ["drift", combo], ["sheet", combo + "1"], ["prepare", combo], ["state"], ["refresh"], ["csv", csv_of()], ["db", db_of()], ["rm"], ["rows"]]))
        store = Store(str(w / "state.sqlite3"))
        svc, steps = None, []
        for op in ops:
            what, a, got = op[0], op[1:], None
            if what in ("csv", "db"):
                path = w / {"csv": "k.csv", "db": "m.sqlite3"}[what]
                path.unlink(missing_ok=True)
                if isinstance(a[0], str):
                    path.write_text(a[0], encoding="utf-8-sig" if what == "csv" else "utf-8", newline="")
                else:
                    make_db(path, a[0])
            elif what == "rm":
                (w / "m.sqlite3").unlink(missing_ok=True)
            elif what == "open":
                svc = A.AllSizeService(store, *where)
            elif what == "rows":
                got = [svc.master.rows, svc.master.source, svc.master.kind]
            elif what == "submit":
                got = svc.submit(a[0], a[1], a[2], *a[3])
            elif what in ("prepare", "targets"):
                fn = {"prepare": ApiRoutes._all_size_prepare, "targets": ApiRoutes._all_size_print_targets}[what]
                got = fn(mock.Mock(wf=mock.Mock(all_size=svc)), {"comboText": a[0]})
            else:
                got = {"drift": svc.kataban_drift, "sheet": svc.get_sheet, "state": svc.load_state, "refresh": svc.refresh}[what](*a)
            steps.append([op, placed(enc(got), w)])
        store.close()
        runs.append({"db": bool(where[1]), "steps": steps})
    areas = [[t, list(A.blocks_in_area(t))] for t in ("$A$1:$BJ$186", "a1:bj93", "$A$94:$BJ$186", "", "x")]
    return {"runs": runs, "areas": areas}


def pena_workflow(rng, many):
    """サイズを選ぶ → 重量反映 → 風袋計算・羅列計算 → 印刷・記録 の流れ。"""
    from common import source_copy
    from common import source_db as shared_db
    from modules.packing_details.meisai import config as MC
    from modules.packing_material_calculation.coil_tool import config as CC
    from modules.packing_pena_label.app import config as C
    from modules.packing_pena_label.app.repositories.material_repo import MaterialRepository
    from modules.packing_pena_label.app.repositories.sqlite_store import Store
    from modules.packing_pena_label.app.routes.api import ApiRoutes
    from modules.packing_pena_label.app.services import coil_outer, work_record as WR
    from modules.packing_pena_label.app.services.size_master import SizeMaster
    from modules.packing_pena_label.app.services.workflow import Workflow
    pick = rng.choice
    data = ROOT / "modules" / "packing_pena_label" / "data"
    csv_text = (data / "資材重量.csv").read_text(encoding="utf-8-sig")
    rows = [r.split(",") for r in csv_text.split("\n")[1:] if r.strip()]
    base = [['CREATE TABLE "資材重量" ("管理番号" INTEGER, "梱包資材名" TEXT, "単位質量" TEXT, "係数" TEXT)'], *[['INSERT INTO "資材重量" VALUES (?,?,?,?)', int(r[0]), *(c.strip() for c in r[1:4])] for r in rows],
            ['CREATE TABLE "ラベル台紙一覧" ("管理番号" INTEGER, "シート名" TEXT, "型番" TEXT)'], ['INSERT INTO "ラベル台紙一覧" VALUES (1, \'1.0mm×73mm　丈1\', \'K-1\')'],
            ['CREATE TABLE "ペナラベル追加サイズ" ("管理番号" INTEGER, "サイズ名" TEXT, "巾" REAL, "型番" TEXT, "記号" TEXT, "備考" TEXT, "登録日時" TEXT)'],
            *[['INSERT INTO "ペナラベル追加サイズ" VALUES (?,?,?,?,?,?,?)', *r] for r in [(15, "1.2mm×45.0mm", {"f": "45.0"}, "EX", "x", "", "前"), (17, "0.8mm×53.5mm-B", {"f": "53.5"}, "EY", "y", "b", "前")]],
            ['CREATE TABLE "型番" ("サイズ名" TEXT, "記号" TEXT, "型番" TEXT, "備考" TEXT)'], ['INSERT INTO "型番" VALUES (\'2.0×100\', \'z\', \'KT\', \'\')']]
    cols = ["ﾛｯﾄ番号", "検査番号", "BOX設計_縦割数", "BOX設計_横割数", "BOX実績_作業開始_日付", "BOX実績_ｺｲﾙ内径", "BOX実績_ｺｲﾙ肉厚"]
    slips = [[f"CREATE TABLE \"仕掛\" ({', '.join(chr(34) + c + chr(34) for c in cols)})"],
             *[['INSERT INTO "仕掛" VALUES (?,?,?,?,?,?,?)', *r] for r in [("N6X0945", "K1", 1, 1, "2026/01/05", 508, 221), ("H5Z1404", "H670129", 1, 1, "2026/01/05", 508, 180), ("L3", "0000", 1, 1, "", None, 1), ("H670129", "", 1, 1, "", 400, 250)]]]
    edits = [["UPDATE \"資材重量\" SET \"単位質量\" = '0.4' WHERE \"管理番号\" = 1"], ["UPDATE \"資材重量\" SET \"係数\" = '1.1' WHERE \"管理番号\" IN (2, 3)"], ["UPDATE \"資材重量\" SET \"単位質量\" = '9', \"係数\" = '2'"],
             ["DELETE FROM \"資材重量\" WHERE \"管理番号\" = 21"], ["UPDATE \"資材重量\" SET \"単位質量\" = '重い' WHERE \"管理番号\" IN (4, 7)"], ["DELETE FROM \"資材重量\""], ["DROP TABLE \"資材重量\""],
             ["UPDATE \"ラベル台紙一覧\" SET \"型番\" = 'K-9', \"シート名\" = '1.0mm×73mm　丈1'"], ["UPDATE \"ラベル台紙一覧\" SET \"型番\" = ''"], ["DELETE FROM \"ペナラベル追加サイズ\" WHERE \"管理番号\" = 15"], ["DELETE FROM \"ペナラベル追加サイズ\""],
             ["UPDATE \"型番\" SET \"型番\" = 'KU'"]]
    obs, kens = [1, 2, 3, 5, 6, 8, 11, 13, 14, 15, 16, 17, 99], ["N6X0945", "h670129", "TA1234", "", "x", "N6X0945"]

    def current(good):
        d = {"selectedOb": 0, "selectedCb": 0, "namedCb": False, "tip": pick(["TIP1000", "TIP950", "TIP820"]), "kensaNo": pick(["N6X0945", "H670129"]), "weight1": pick(["1000", "980.5"]), "weight2": pick(["1000", "870"]),
             "coilH": {str(i): pick(["", "4", "12", "20"]) for i in range(1, 5)}}
        how = rng.random()
        if how < 0.55:
            d["selectedOb"] = pick(obs)
        elif how < 0.85:
            d["selectedCb"] = pick([1, 2, 3, 5, 6, 8])
        elif how < 0.95:
            d["namedCb"] = True
        if not good:
            d.update({k: v for k, v in {"tip": pick(["", None, "x"]), "kensaNo": pick(kens), "weight1": pick(["", "-", "0", "1,000"]), "weight2": pick(["", "-", "abc"]), "coilH": pick([None, {}, {"1": "x", "3": " 7 "}, {"2": "0"}])}.items() if rng.random() < 0.4})
        return d

    def flow():
        cur = current(True)
        prints = [["print", p, q, False, ""] for p, q in (("/labels/print", [["ob", f"{cur['selectedOb'] or 1}"], ["ob", "2,x, 7"]]), ("/tare/print", []), ("/list", []), ("/tare", [["a", "b"]]))]
        chosen = ["size", cur["selectedOb"], cur] if cur["selectedOb"] else ["check", cur["selectedCb"], cur["namedCb"], cur]
        view = [["view", cur["selectedOb"] or 5], ["stale"], pick(prints)]
        return [chosen, ["weight", cur], ["tare", cur], *view, ["targets", cur], ["list", cur], pick(prints), ["quick", cur, pick([{"f": "4.0"}, {"f": "0.0"}, {"f": "12.5"}])],
                pick([["edit", pick(edits)], ["weight", dict(cur, kensaNo=pick(kens))], ["lot", cur, pick(["N6X0945", " h5z1404 ", "L3", "無い", ""])], ["gone"], ["state"]]), *view, ["tare", cur], ["list", cur], ["back"]]

    def odd():
        cur = pick([None, {}, current(False), current(True)])
        return pick([["size", pick(obs), cur], ["check", pick([1, 3, 6, 8, 9, 40]), rng.random() < 0.2, cur], ["weight", cur], ["weight", cur], ["tare", cur], ["tare", cur], ["list", cur], ["clear", cur], ["targets", cur], ["quick", cur, {"f": "3.0"}],
                     ["lot", cur, pick(["N6X0945", "H5Z1404", "L3"])], ["view", pick(obs)], ["stale"], ["refresh"], ["edit", pick(edits)], ["gone"], ["back"], ["put", {k: pick(["", "1", "x"]) for k in ("tip", "lblWeight1", "kensaNo")}],
                     ["print", pick(["/labels/print", "/labels/sheet", "/tare", "/list/print", "/all-size/print", "/x"]), [["ob", pick(["1", "13,14", "", "15"])], ["combo", "2.0×100"]], rng.random() < 0.5, pick(["", "理由"])],
                     ["all", "2.0×100", "N6X0945", pick([True, False]), ["100", "", "5", ""]]])
    runs = []
    for n in range(36 if many else 9):
        w = Path(tempfile.mkdtemp(dir=_WORK)).resolve()
        test_mode, fmt = n % 3 == 1, ["csv", "both", "jsonl"][n % 3]
        source = pick(["db", "db", "db", "csv", "both"]) if n else "db"
        ops = [["state"], *(op for _ in range(2) for op in flow())] if n % 2 == 0 else [odd() for _ in range(26)]
        for d in ("台帳", "梱包課", "アプリ"):
            (w / d).mkdir()
        make_db(w / "梱包課" / "LS4LOT.sqlite3", slips)
        make_db(w / "m.sqlite3", base)
        plant(w, {"m.csv": csv_text, f"local/{PENA_LOCAL}/config/local.json": json.dumps({
            "material_db_file": "" if source == "csv" else str(w / "m.sqlite3"), "material_csv_file": "" if source == "db" else str(w / "m.csv"), "kataban_csv_file": str(w / "k.csv"), "line_name": " L1 ", "test_mode": test_mode,
            "record_dir": str(w / "記録"), "record_format": fmt, "quick_height_width_override": {"73.0": 80}, "material_refresh_sec": 0, "prefer_access": False}, ensure_ascii=False)})
        results = [["梱包課", "LS4LOT"], None]
        steps, before = [], {}
        with mock.patch.object(MC, "APP_DIR", w / "アプリ"), mock.patch.object(MC, "lot_db_dir", lambda: w / "台帳"), mock.patch.object(MC, "konpo_db_dir", lambda: w / "梱包課"), \
                mock.patch.object(MC, "konpo_db_files", lambda: {"仕掛当工程": "LS4LOT.sqlite3"}), mock.patch.object(MC, "lot_db_dir2", lambda: None), \
                mock.patch.object(CC, "konpo_db_dir", lambda: w / "梱包課"), mock.patch.object(CC, "konpo_db_file", lambda: "LS4LOT"), mock.patch.object(CC, "lot_db_dirs", lambda: [w / "台帳"]), \
                mock.patch.object(coil_outer, "SOURCES_TTL_SEC", 0), mock.patch.object(shared_db, "LOCATE_WAIT_SEC", 0), mock.patch.object(shared_db, "LOCATE_REMEMBER_SEC", 0), \
                mock.patch.object(C, "local_app_dir", lambda *_: str(w / "local" / PENA_LOCAL)), mock.patch.object(WR, "versions", lambda: {"pena": "P", "app": "A", "stamp": "S"}), \
                mock.patch.object(WR, "pc_name", lambda: "PC-A"), mock.patch.object(WR, "user_name", lambda: "U"), \
                mock.patch.dict(os.environ, {k: v for k, v in os.environ.items() if not k.startswith("PPL_")}, clear=True):
            cfg = C.load_config()
            store = Store(str(w / "state.sqlite3"))
            repo = MaterialRepository(accdb_dir=cfg.aim_ref_path, csv_path=cfg.material_csv_file, prefer_access=cfg.prefer_access, timeout_sec=5, refresh_sec=0, db_path=cfg.material_db_file)
            wf = Workflow(store, SizeMaster(cfg.size_master_path), repo, cfg)
            api = ApiRoutes.__new__(ApiRoutes)
            api.wf = wf
            for op in ops:
                what, a = op[0], [dec(x) if isinstance(x, dict) and set(x) == {"f"} else x for x in op[1:]]
                st = lambda cur: api._state_from({"current": cur})      # noqa: E731,B023
                if what == "edit" or what in ("gone", "back"):
                    here, away = w / "m.sqlite3", w / "m.away"
                    if what == "edit" and here.exists():
                        conn = sqlite3.connect(here)
                        try:
                            conn.execute(*a[0])
                        except sqlite3.OperationalError:
                            pass
                        conn.commit()
                        conn.close()
                    elif what == "gone" and here.exists():
                        here.rename(away)
                    elif what == "back" and away.exists():
                        away.rename(here)
                    got = None
                else:
                    try:
                        got = {"state": lambda: wf.load_state().to_dict(), "put": lambda: store.set_kv("form_state", dict(wf.load_state().to_dict(), **a[0])),     # noqa: B023
                               "size": lambda: wf.select_size(st(a[1]), a[0]).to_dict(), "check": lambda: wf.select_checkbox(st(a[2]), a[0], named=a[1]).to_dict(),    # noqa: B023
                               "weight": lambda: wf.apply_weight(st(a[0])).to_dict(), "tare": lambda: wf.calc_tare(st(a[0])).to_dict(), "list": lambda: wf.calc_list(st(a[0])).to_dict(),    # noqa: B023
                               "clear": lambda: wf.clear_all(st(a[0])).to_dict(), "targets": lambda: wf.print_targets(st(a[0])).to_dict(), "quick": lambda: wf.quick_height(st(a[0]), a[1]).to_dict(),   # noqa: B023
                               "lot": lambda: wf.lookup_lot(st(a[0]), a[1]).to_dict(), "view": lambda: wf.label_view(a[0]), "stale": lambda: [wf.calc_stale_info(), wf.tare_stale_info(), wf.list_stale_info()],     # noqa: B023
                               "refresh": lambda: wf.refresh_label_sheets(True), "all": lambda: wf.all_size.submit(a[0], a[1], a[2], *a[3])["message"],    # noqa: B023
                               "print": lambda: wf.record_print(a[0], {k: [v for kk, v in a[1] if kk == k] for k, _ in a[1]}, a[2], a[3]).to_dict()}[what]()    # noqa: B023
                    except Exception:           # noqa: BLE001
                        got = {"err": True}
                if what in ("list", "view") and isinstance(got, dict) and len(str(got)) > 3000:
                    got = {"digest": digest(placed(got, w))}
                conn = sqlite3.connect(w / "state.sqlite3")
                now = {t: placed([list(r) for r in conn.execute(f"SELECT * FROM {t} ORDER BY 1, 2, 3")], w) for t in ("sheet_state", "sheet_cell", "tare_result", "kv_store", "work_log")}
                conn.close()
                steps.append([op, placed(got, w), {t: digest(v) for t, v in now.items() if v != before.get(t)}, [r[1:4] for r in now["work_log"][len(before.get("work_log", [])):]]])
                before = now
            store.close()
        files = {f"{d}/{k}": v for d in ("local", "記録") for k, v in tree(w / d).items() if "ペナラベル記録" in k}
        runs.append({"config": [source, test_mode, fmt], "steps": steps, "files": placed({re.sub(r"_20\d\d-\d\d", "", k): v for k, v in files.items()}, w)})
        source_copy.forget()
    return {"base": base, "slips": slips, "csv": csv_text, "runs": runs}


def shell_end(rng, many):
    """統2 の終わりの判断: 誰も見ていないか・保存していない入力・閉じてよいかの問い・管理者以外停止・控え。時計は手で進める。"""
    import re
    from unittest import mock

    from common import close_ask, control_state, idle_exit, remote_stop, stop_keep
    pick, now = rng.choice, [1000.0]
    clock = mock.patch("time.monotonic", lambda: now[0])
    clients = ["", "外枠-1", "shell-a", "印刷 b/c", "x" * 70, "shell-a"]
    steps_of = (lambda n, make: [make() for _ in range(n * (4 if many else 1))])
    hidden = lambda: pick([None, False, False, True])                                            # noqa: E731
    go = lambda: pick([0.5, 2.0, 2.0, 2.0, 5.0, 8.5, 20.0, 76.0, 121.0, 181.0, 700.0, 43201.0])   # noqa: E731

    few = lambda v: [v[0], len(v[1]), v[1][-2:]]                                                  # noqa: E731  値は数と終わりの2つだけ(見本を小さく)

    # ---- 誰も見ていないか
    idle = []
    for _ in range(60 if many else 12):
        now[0], wall, rows = 1000.0, 50000.0, []
        watch = idle_exit._watch = idle_exit.IdleWatch(lambda: None, lambda: False)
        with clock:
            for act in steps_of(40, lambda: ["tick", pick([2.0] * 6 + [1.0, 9.0, 16.0, 17.5, 90.0]), pick([0, 0, 0, 0, 14.0, 300.0])] if rng.random() < 0.6 else
                                ["signal", pick(clients), rng.random() < 0.25, hidden(), pick(["", "", "", *clients])]):
                if act[0] == "tick":
                    now[0], wall = now[0] + act[1], wall + act[1] + act[2]
                    got = [watch.check_wake(wall=wall, mono=now[0]), watch.overdue()]
                else:
                    idle_exit.signal(client=act[1], leaving=act[2], hidden=act[3], replaces=act[4])
                    got = None
                rows.append([enc(act), enc(got)])
        idle.append(rows)
    idle_exit._watch = None
    # 覚える数の上限と、静かに待ち続ける場面(表3分・裏12時間)
    now[0], rows = 1000.0, []
    watch = idle_exit._watch = idle_exit.IdleWatch(lambda: None, lambda: False, tick_sec=2.0)
    with clock:
        for act in ([["signal", f"s{i}", False, i % 2 == 0, ""] for i in range(70)] + [["tick", 2.0, 0]] * 100
                    + [["signal", f"s{i}", True, None, ""] for i in range(70)] + [["tick", 2.0, 0]] * 8):
            if act[0] == "tick":
                now[0] += 2.0
                got = [watch.check_wake(wall=now[0], mono=now[0]), watch.overdue()]
            else:
                now[0] += 0.01
                got = idle_exit.signal(client=act[1], leaving=act[2], hidden=act[3], replaces=act[4]) and None
            rows.append([enc(act), enc(got)])
    idle.append(rows)
    idle_exit._watch = None

    # ---- 保存していない入力
    labels = [None, None, [], ["計算の入力"], ["計算の入力", 5, "計算の入力"], ["重量1", "重量2"], [None, True, "あ" * 210], ["欄"] * 51]
    fields = [None, [], [{"screen": "梱包明細", "label": "重量1", "value": 12.5}], ["x", {"label": None, "value": "い" * 400}], [{}] * 201]
    pages = []
    for _ in range(60 if many else 12):
        now[0], wall, rows = 1000.0, 50000.0, []
        with mock.patch.multiple(control_state, _pages={}, _closed={}, _ever=False, _last_tick=None), clock:
            for act in steps_of(25, lambda: ["sleep", pick([2.0, 10.0, 15.0, 400.0]), pick([0, 0, 20.0])] if rng.random() < 0.25 else
                                ["page", go(), pick(clients), hidden(), rng.random() < 0.2, pick(["", "", "shell-a"]), pick(labels), pick(fields)]):
                now[0] += act[1]
                wall += act[1]
                if act[0] == "sleep":
                    wall += act[2]
                    got = control_state.skip_sleep(wall, now[0])
                else:
                    control_state.page(act[2], hidden=act[3], leaving=act[4], replaces=act[5], labels=act[6], fields=act[7])
                    got = None
                rows.append([enc(act), enc([got, control_state.unsaved(), control_state.unsaved(live_only=False), few(control_state.values()),
                                            control_state.live_pages(), control_state._ever])])
        pages.append(rows)

    # ---- 閉じてよいかの問い
    asks = []
    for _ in range(60 if many else 12):
        now[0], rows, it = 1000.0, [], close_ask.CloseAsk()
        with clock:
            for act in steps_of(30, lambda: [pick(["seen", "seen", "gone", "ask", "ask", "answer", "answer", "answer", "done"]), go(), pick(clients),
                                             pick([0, 0, 0, 1]), pick(["ok", "ok", "refused", "asking"])]):
                what, sec, client, off, state = act
                now[0] += sec / 4
                got = {"seen": lambda: it.seen(client), "gone": lambda: it.gone(client), "ask": it.ask, "done": it.done,
                       "answer": lambda: it.answer(client, it._seq + off, state)}[what]()
                live = it.live()
                rows.append([enc(act), enc([got, live, it.pending(client), it.verdict(live), it.verdict(["shell-a", "無い画面"])])])
        asks.append(rows)

    # ---- 管理者以外停止(受ける側)
    def said(value):
        text = json.dumps(value, ensure_ascii=False)
        return json.loads(re.sub(r"\d\d:\d\d", "<時>", re.sub(r"\d\d/\d\d \d\d:\d\d", "<いつ>", text)))
    far = 4102444800.0                                                                            # 2100年。期限は来ない
    orders_ = [{"active": True, "id": i, "by_pc": pc, "by_login": "u1", "reason": why, "created_at": far - 3600, "grace_sec": g, "expires_at": far}
               for i, pc, why, g in (("A", "PC-管理", "更新のため", 300), ("B", "pc-line1", "", 300), ("C", None, None, "60"), ("D", "PC-管理", "停電", 0), ("E", "PC-管理", "x", "bad"))]
    orders_ += [{**orders_[0], "active": False}, {**orders_[0], "created_at": 1000000000.0, "expires_at": 1000003600.0}, None, "{壊れている", [1]]
    remote = []
    for n in range(40 if many else 12):
        share, rows, at = Path(tempfile.mkdtemp(dir=_WORK)), [], [5000.0]
        now[0], jobs, kept, stops = 1000.0, [], [], []
        quick = mock.patch.multiple(remote_stop, master_dir=lambda s=share: s, READ_RETRY_SEC=(), _notes=[], _expired_ids=set(), _pages={}, _reports={},
                                    _version=lambda: "9.9.9", identity=lambda: ("PC-LINE1", "u2"))
        with quick, clock:
            w = remote_stop.Watcher(lambda s=stops: s.append(1), remote_stop.screens_left, lambda: jobs, kind="browser", mode="rust",
                                    before_force=lambda: kept, clock=lambda: at[0])
            acts = steps_of(40, lambda: pick([["tick", pick([5.0, 5.0, 31.0, 61.0, 120.0, 300.0]), pick([[], [], [], ["資材計算: 取り込み"]]), pick([[], ["画面の入力"]])]] * 5
                                             + [["seen", pick(clients)], ["gone", pick(clients)], ["order", rng.randrange(len(orders_))], ["notes_seen"],
                                                ["report", pick(clients), pick(labels[2:]), pick(fields[1:])], ["report", "shell-a", [], []]]))
            for act in [["order", n % 5], *acts, ["leave"]]:
                got = None
                if act[0] == "tick":
                    at[0], now[0], jobs, kept = at[0] + act[1], now[0] + act[1], act[2], act[3]
                    before = len(stops)
                    w.tick()
                    got = len(stops) > before
                elif act[0] == "order":
                    path, data = remote_stop.request_path(), orders_[act[1]]
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.unlink(missing_ok=True)
                    if data is not None:
                        path.write_text(data if isinstance(data, str) else json.dumps(data), encoding="utf-8")
                        if isinstance(data, dict) and data["expires_at"] < far:
                            os.utime(path, (1000000000, 1000000000))
                elif act[0] == "notes_seen":
                    remote_stop.notes_seen(remote_stop.notes())
                elif act[0] == "leave":
                    w.leave()
                else:
                    {"seen": remote_stop.page_seen, "gone": remote_stop.page_gone, "report": remote_stop.report}[act[0]](*act[1:])
                band = w.screen_state()
                if band:
                    band.update(deadline_ms=0, now_ms=0)
                mine = json.loads(w.presence_path().read_text(encoding="utf-8")) if w.presence_path().exists() else None
                if mine:
                    mine.update(pid=0, started_at=0, beat_at=0 if act[0] == "leave" else mine["beat_at"])
                rows.append([enc(act), enc(said([got, band, remote_stop.screens_left(), few(remote_stop.screen_values()), remote_stop.notes(), mine]))])
        remote.append(rows)

    # ---- 控え(強制で止める前に書き、次の起動で知らせる)
    work = {"LOT": " NAB123 ", "order": {"受注番号": "J-1"}, "flags": ["b", "a"]}
    keeps, put = [], {"done": ("を戻しました(まだチェックリストへ積んでいません)。資材計算の画面で確かめてください。要らなければ「はじめから」で消してください。", True),
                      "busy": ("の控えがありますが、いま別の作業があるので戻しませんでした(次の起動でもう一度ためします)。", False),
                      "notyet": ("の控えがありますが、まだ戻せていません(次の起動でもう一度ためします)。", False),
                      "broken": ("を戻せませんでした(控えが読めません)。", True)}
    for i in range(300 if many else 60):
        names = pick([[], [], ["計算の入力"], ["計算の入力", remote_stop.WAITING_SCREEN], [remote_stop.WAITING_SCREEN]])
        values = pick([[], [], [{"screen": "梱包明細", "label": "重量1", "value": "12.5"}], [{"screen": "", "label": " ", "value": ""}] * 33])
        material = pick([None, None, work, {"LOT": "L2", "order": None}, {"LOT": "", "order": {"受注番号": "J-9"}}, "読めない"])
        how = pick(list(put))
        place = Path(tempfile.mkdtemp(dir=_WORK))

        def state(m=material):
            if m == "読めない":
                raise ValueError("x")
            return m if m and m["LOT"].strip() else None
        with mock.patch.multiple(stop_keep, keep_dir=lambda p=place: p, _material_state=state, _shown={},
                                 _restore_material=lambda d, when, h=how: (f"{when} に管理者の停止で保存できなかった{stop_keep._material_label(d)}{put[h][0]}", put[h][1])), \
                mock.patch.object(remote_stop, "screen_values", lambda: (names, values)), mock.patch.object(control_state, "values", lambda: ([], [])):
            saved = stop_keep.save()
            if i % 10 == 0:
                (place / "控え-00000000-000000.json").write_text(pick(["{壊れ", "[1]", '{"saved_at": "x", "screens": [1, null], "fields": ["y", {"value": 3}]}', "{}"]), encoding="utf-8")
            start = tree(place)
            notes = stop_keep.restore()
            after = tree(place)
            stop_keep.acknowledge(["ほかの知らせ", *notes])
            keeps.append([enc([names, values, material, how, {k: v for k, v in start.items() if "00000000-000000" in k}]),
                          [enc(saved), *(_keep_marks(x) for x in (start, notes, after, tree(place)))]])
    # ---- アクセス権限(お願いを出せる端末か)
    who = [None, "", " ", "u1", "U1 ", "ｕ１", "pc-1", "PC-1", "ＰＣ-1", "ほか", 1, 1.0, "Straße"]
    marks = ["Administrator", "administrator", "ＡＤＭＩＮＩＳＴＲＡＴＯＲ", "Administrator、L-1", "L-1／Administrator", "L-1;Administrator2", "", None, "L-1\u3000Administrator", "a|Administrator\n", 1]
    rights = []
    for _ in range(20000 if many else 300):
        row = {"ログインID": pick(who), "PC名": pick(who), "権限": pick(marks), "有効": pick([1, 1, "1", "有効", True, 0, 0.0, 0.5, None, "", "0", "No", "ＯＦＦ", "無効", "いいえ", "False "])}
        rights.append([enc(row), [remote_stop.rule_matches(row, pc := pick(["PC-1", "pc-1", ""]), login := pick(["u1", "U1", "", "STRASSE"])), remote_stop.has_administrator([row["権限"]])], pc, login])
    return {"rights": rights, "idle": idle, "pages": pages, "asks": asks, "orders": orders_, "remote": remote, "keeps": keeps}


def _keep_marks(value):
    """控えの名前と時刻は、書いた時で変わる。"""
    import re
    text = json.dumps(value, ensure_ascii=False)
    text = re.sub(r"控え-(?!0{8})\d{8}-\d{6}", "控え-<時刻>", text)
    text = re.sub(r'((?:saved|restored)_at\\": )[\d.]+', r"\1 0", text)
    return json.loads(re.sub(r"\d\d/\d\d \d\d:\d\d", "<いつ>", text))


PARTS = {"土1_丸め.json": rounding, "土2_取り込み元.json": sources, "土3_手元.json": local_store, "土4_ログ.json": logs, "土5_設定.json": settings,
         "資1_員数.json": material, "資1_受注.json": orders, "ペ2_ラベル.json": pena_labels,
         "ペ1_マスタ.json": pena_master,
         "ペ3_状態.json": pena_state, "ペ3_引き当て.json": pena_lookup, "ペ3_全サイズ.json": pena_all_size, "ペ3_流れ.json": pena_workflow, "ペ4_設定.json": pena_settings,
         "統2_終わり.json": shell_end}


def text_of(data) -> str:
    """1件1行(直したときに差が見えるように)。"""
    def block(value, depth):
        if isinstance(value, dict) and depth < 2 and set(value) - {"f", "b", "err"}:
            return "{\n" + ",\n".join(json.dumps(k, ensure_ascii=False) + ": " + block(v, depth + 1)
                                      for k, v in value.items()) + "\n}"
        if isinstance(value, list) and len(value) > 40:
            return "[\n" + ",\n".join(json.dumps(v, ensure_ascii=False, separators=(",", ":")) for v in value) + "\n]"
        return json.dumps(value, ensure_ascii=False, separators=(",", ":"))
    return block(data, 0) + "\n"


def build(many: bool) -> dict:
    return {name: text_of(fn(random.Random(f"{name}:{'many' if many else 'golden'}"), many))
            for name, fn in PARTS.items()}


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--check", action="store_true")
    ap.add_argument("--many", action="store_true")
    ap.add_argument("--out", type=Path, default=OUT)
    args = ap.parse_args()
    if args.many and args.out == OUT:
        ap.error("--many は --out で別のフォルダに作ってください")
    try:
        texts = build(args.many)
    finally:
        shutil.rmtree(_WORK, ignore_errors=True)
    if args.check:
        stale = [n for n, t in texts.items()
                 if not (args.out / n).is_file() or (args.out / n).read_text(encoding="utf-8") != t]
        for n in stale:
            old = (args.out / n).read_text(encoding="utf-8") if (args.out / n).is_file() else ""
            at = next((i for i, (a, b) in enumerate(zip(old, texts[n])) if a != b), min(len(old), len(texts[n])))
            print(f"{n} の {at} 文字目から\n  見本   {old[max(0, at - 80):at + 80]!r}\n  Python {texts[n][max(0, at - 80):at + 80]!r}")
        print("見本と Python の答えが違います: " + "・".join(stale) if stale else f"見本 {len(texts)} 本は Python の答えと同じです")
        return 1 if stale else 0
    args.out.mkdir(parents=True, exist_ok=True)
    for name, text in texts.items():
        (args.out / name).write_text(text, encoding="utf-8", newline="\n")
        print(f"{name}: {len(text.encode('utf-8')) // 1024} KB")
    return 0


if __name__ == "__main__":
    sys.stdout.reconfigure(errors="replace")
    sys.exit(main())
