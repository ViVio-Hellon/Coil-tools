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
    num = {
        "vba.round_half_even": whole(vba.round_half_even), "vba.round_up": whole(vba.round_up),
        "vba.round_down": whole(vba.round_down), "vba.to_single": vba.to_single,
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


PARTS = {"土1_丸め.json": rounding, "資1_員数.json": material, "資1_受注.json": orders}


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
