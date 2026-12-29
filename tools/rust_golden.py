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
import shutil
import sqlite3
import sys
import tempfile
from pathlib import Path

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
    """入力の {"b": 16進} をバイト列に。"""
    return bytes.fromhex(value["b"]) if isinstance(value, dict) else value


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


PARTS = {"土1_丸め.json": rounding, "土2_取り込み元.json": sources, "土3_手元.json": local_store, "土4_ログ.json": logs, "土5_設定.json": settings,
         "資1_員数.json": material, "資1_受注.json": orders}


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
