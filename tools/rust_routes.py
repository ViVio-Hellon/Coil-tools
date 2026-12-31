# -*- coding: utf-8 -*-
"""Rust に切り替えた画面の道が、Python と同じ答えを返すか(docs/Rust移行台帳.md)

    python tools/rust_routes.py            exe を2つ(Python に戻した形・Rust の形)同時に起こし、同じ要求を順に送って全部比べる
    python tools/rust_routes.py --write    Python の答えを見本(tools/golden_routes/<区切り>.json)に固め直す
    python tools/rust_routes.py --only 明1 その区切りだけ

比べるのは、番号・見出し・本文の全部の文字と、書き出したファイルの中身。1回ごとに変わるもの(合言葉・時刻・
試験のフォルダ・ポート)だけを印に置き換える。Rust の形では、本当に Rust が答えたか(X-Answered-By)も見る。
共有フォルダ・この PC の設定には触らない(使い捨てのフォルダだけ)。
"""
from __future__ import annotations

import argparse
import json
import re
import shutil
import sqlite3
import sys
import tempfile
import threading
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path[:0] = [str(ROOT / "tools"), str(ROOT / "scripts")]
import exe_shell  # noqa: E402
from desktop_smoke import isolated_env  # noqa: E402

GOLDEN = ROOT / "tools" / "golden_routes"
SCREEN = "くらべる画面".encode().hex()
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
class Step:
    def __init__(self, part, method, path, body=None, headers=None, live=False, ours=True, before=None):
        self.part, self.method, self.path, self.body = part, method, path, body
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
    out = [Step("準備", "POST", "/details/api/screen/claim", {"screen": SCREEN}, ours=False)]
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
            get("明1", browse, before=to(' "<W>/details/share/" ')), get("明1", browse, before=to("<W>/details/./x/../share")),
            get("明1", browse, before=to("相対の/無い所")), get("明1", browse, before=to("  ")),
            get("明1", browse, before=lambda w: (w / "空のフォルダ").mkdir() or setting(w, str(w / "空のフォルダ"))),
            post("明1", export, {"table": "品"})]

    def broken(world):
        (world / "壊れた").mkdir()
        (world / "壊れた" / "梱包資材マスタ.db").write_bytes(b"not a database" * 9)
        setting(world, str(world / "壊れた"))

    out += [get("明1", browse, before=broken), post("明1", export, {"table": "品"}),
            get("明1", browse, before=lambda w: (w / "details" / "user_config.json").write_text("{壊れ", encoding="utf-8"))]
    # 履歴は、明2 で一緒に切り替えるまで Python が答える
    out += [get("明1", browse, query={"source": "history"}, ours=False)]
    return out


# ------------------------------------------------------------------ 送って集める
class Side:
    def __init__(self, label: str, settings: dict) -> None:
        self.label = label
        self.world = Path(tempfile.mkdtemp(prefix="cpt-routes-")).resolve()
        (self.world / "local").mkdir()
        (self.world / "local" / "settings.json").write_text(json.dumps(settings), encoding="utf-8")
        self.env = dict(isolated_env(self.world),
                        PACKING_DETAILS_EXPORT_DIR=str(self.world / "export"),
                        PACKING_DETAILS_LOT_DB_DIR=str(self.world / "lot"), PACKING_DETAILS_KONPO_DB_DIR=str(self.world / "konpo"))
        master_db(self.world / "details" / "share")
        self.run = None
        self.answers: dict = {}
        self.error = ""

    def normal(self, text: str) -> str:
        world = str(self.world)
        for form in (world.replace("\\", "\\\\\\\\"), world.replace("\\", "\\\\"), world):
            text = text.replace(form, "<W>")
        root = str(ROOT)
        for form in (root.replace("\\", "\\\\"), root):
            text = text.replace(form, "<アプリ>")
        text = text.replace(self.token, "<合言葉>").replace(str(self.run.url).rstrip("/"), "<入口>")
        text = re.sub(r"\d{8}-\d{6}(?=\.csv)", "<時刻>", text)
        return re.sub(r"E\d{8}-\d{6}-\w+", "<番号>", text)

    def send(self, step: Step) -> dict:
        headers = {"X-Tool-Token": self.token, "X-Tool-Screen": SCREEN, "Content-Type": "application/json", **step.headers}
        data = json.dumps(step.body).encode() if step.method == "POST" else None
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

    def go(self, plan: list) -> None:
        try:
            self.run = exe_shell.Running(self.env, self.world)
            if self.run.wait_for("ready", "error").get("event") != "ready":
                raise RuntimeError(f"起動できません: {self.run.events}")
            self.token = exe_shell.page_token(self.run.url)
            for i, step in enumerate(plan):
                if step.before:
                    step.before(self.world)
                self.answers[i] = (self.send(step), self.by_rust)
        except Exception as exc:                    # noqa: BLE001 - 別のスレッドなので、理由を持ち帰る
            self.error = f"{type(exc).__name__}: {exc}"
        finally:
            exe_shell.call(self.env, self.world, "--stop", "--force")
            self.run.proc.wait(timeout=60)
            self.log = self.normal("".join(p.read_text(encoding="utf-8", errors="replace") for p in (self.world / "logs").rglob("*.log")))
            shutil.rmtree(self.world, ignore_errors=True)


def first_difference(want: str, got: str) -> str:
    at = next((i for i, (a, b) in enumerate(zip(want, got)) if a != b), min(len(want), len(got)))
    return f"{at}文字目\n      Python: …{want[max(0, at - 60):at + 120]!r}\n      こちら: …{got[max(0, at - 60):at + 120]!r}"


def text(answer: dict) -> str:
    return json.dumps(answer, ensure_ascii=False, sort_keys=True)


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
    return out


def log_shape(log: str) -> list:
    """道の行(要求1件ごとの行・断り)の形。時刻・印・掛かった時間を除く。"""
    rows = re.findall(r"\| (coil_packing_tools\.app|meisai\.\S+) \| (\w+) \| (.*?)(?: \[要求 R-\w+\])?$", log, re.M)
    keep = [r for r in rows if re.search(r"^\"|^断り・失敗|^マスタ管理|^画面の色|拒否", r[2]) and "/api/health" not in r[2]]
    return sorted(re.sub(r"[\d.]+(ms|秒\))$|\d{8}-\d{6}", "#", f"{a} {b} {c}") for a, b, c in keep)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--write", action="store_true")
    parser.add_argument("--only", default="")
    args = parser.parse_args()
    plan = [s for s in steps() if args.only in ("", s.part) or s.part == "準備"]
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
        if by_rust:
            problems.append("Python に戻したのに Rust が答えた")
        if by_ours != step.ours:
            problems.append("Rust が答えていない" if step.ours else "まだ Python のはずが Rust が答えた")
        if step.part != "準備" and text(want) != text(got):
            problems.append("Rust が違う: " + first_difference(text(want), text(got)))
        if problems:
            wrong += 1
            if wrong <= 20:
                print(f"  NG {step.part} {step.name}\n     " + "\n     ".join(problems))
    for part, rows in golden.items():
        path = GOLDEN / f"{part}.json"
        data = json.dumps(rows, ensure_ascii=False, indent=0) + "\n"
        if args.write:
            GOLDEN.mkdir(exist_ok=True)
            path.write_text(data, encoding="utf-8", newline="\n")
        elif not path.is_file() or path.read_text(encoding="utf-8") != data:
            old = json.loads(path.read_text(encoding="utf-8")) if path.is_file() else []
            bad = next((f"{n}: {first_difference(text(a), text(b))}" for (n, a), (_, b) in zip(old, rows) if a != b), "件数が違う")
            print(f"  NG {part} 置いてある見本と Python の答えが違う(計算や画面を直したなら --write): {bad}")
            wrong += 1
    a, b = log_shape(python.log), log_shape(rust.log)
    if a != b:
        wrong += 1
        print("  NG ログの行が違う\n     Python だけ: ", [x for x in a if x not in b][:5], "\n     Rust だけ: ", [x for x in b if x not in a][:5])
    print(f"{'NG' if wrong else 'OK'}  比べた要求 {len(plan) - 1}件(違い {wrong})・ログの行 {len(a)}")
    return 1 if wrong else 0


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    raise SystemExit(main())
