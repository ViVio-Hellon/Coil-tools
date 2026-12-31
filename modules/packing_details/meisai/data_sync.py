"""取り込み元 (共有フォルダの sqlite3) → 手元のSQLite

移植元 `python-web-tools` の `data_sync.py` と同じ4段で動く。

    1. 置き場所を引く      config.lot_db_dir() / konpo_db_dir()
    2. ファイルを探す      find_sources()
    3. 対応表で総入れ替え   import_table()
    4. 手元を引く          lot_repo(以降はここだけを見る)

【共有フォルダへ触るのは取り込みのときだけ】
画面も業務ロジックも手元のテーブルしか見ない。共有への往復が
1回の操作ごとに起きると、ネットワークの調子がそのまま操作の
待ち時間になる。

【取り込みは総入れ替え】
取り込み元はキーを持たないスナップショットで、差分を出す手掛かりが
無い。1テーブルずつ `DELETE` してから入れ直す。**1テーブルが失敗
しても他は続ける** ── 現場では「全部止まる」より「入るものは入る」
ほうが役に立つ。
"""
from __future__ import annotations

import json
import sqlite3
import threading
from dataclasses import dataclass, field
from datetime import datetime
from pathlib import Path
from typing import Any, Callable, Iterable, Optional

from common import ls4_source, rust_link

from . import config, import_specs, source_db
from .logging_utils import get_logger

log = get_logger("data_sync")

# 進捗の通知先。`(パーセント, 文言, 成功したか)`
Progress = Callable[..., None]


def _noop_progress(_pct: int, _msg: str, ok: bool = True) -> None:
    return None


class SyncError(RuntimeError):
    """取り込みに失敗した。"""


class SourceEmpty(SyncError):
    """実績の形式の元の表が空(手元は前の中身のまま)。"""


# ==================================================================
# 探す
# ==================================================================
def find_sources(lot_dir: Optional[Path] = None,
                 konpo_dir: Optional[Path] = None) -> dict[str, Path]:
    """4ファイルを探す。**見つかったものだけ**返す。

    第1パスは、仕掛台帳(3ファイル。名前は固定)と梱包課共有(LS4LOT。名前も設定できる)の
    2つのフォルダ。第1パスに無いファイルは第2パス(4ファイル共通のフォルダ)から読む。
    共有に届かない端末もあるので、どちらもアプリの起動フォルダに
    置かれた写しを次点で探す。

    見つからないファイルを例外にしないのは、**届いた分だけは最新に
    したい**から。LS4LOTだけ届かない端末でも、ロット情報は引ける
    (前工程実績数を手で入れれば作業は進む)。
    """
    return locate_sources(lot_dir, konpo_dir)[0]


def locate_sources(lot_dir: Optional[Path] = None,
                   konpo_dir: Optional[Path] = None) -> tuple[dict[str, Path], dict[str, Path]]:
    """`find_sources` と同じ探し方で、(見つかったもの, **第1パスに届かなかった表 → 第1パスのフォルダ**)。

    第1パスは**3回見てから**「無い」と決める(`source_db.locate`。統合 1.2.83・現場の指示)。
    - 3回とも、フォルダに届いてファイルが無い … 第2パス → アプリのフォルダの写し
    - 3回とも、フォルダに届かない          … 代わりのファイルを返すが、2つ目の戻り値に載せる。
      取り込みは `held_back` が、前に第1パスから取り込んでいれば手元を前の中身のまま保つ
    """
    found: dict[str, Path] = {}
    unreachable: dict[str, Path] = {}
    konpo_names = config.konpo_db_files()
    pairs = (
        (config.LOT_DB_FILES, lot_dir if lot_dir is not None else config.lot_db_dir()),
        (konpo_names, konpo_dir if konpo_dir is not None else config.konpo_db_dir()),
    )
    # 第2パス(設定していれば)。第1パスに無いファイルだけ、第2パスの名前で読む。
    # フォルダを明示されたとき(試験・設定画面の確かめ)は第1パスだけ
    second = find_second_lots() if lot_dir is None and konpo_dir is None else {}
    for files, primary in pairs:
        for table, filename in files.items():
            # LS4LOT は名前を変えられる(拡張子まで書けばその名前そのもの)
            located = source_db.locate(primary, filename, named=files is konpo_names)
            first = located.path
            if located.unreachable:
                unreachable[table] = Path(primary)
            path = first or second.get(table)
            # 次点はアプリのフォルダ(統合アプリの根)。共有に届かない端末は
            # そこに写しを置く(統合版で直した: 機能のフォルダを見ていた)
            path = path or source_db.find(config.APP_DIR, filename)
            if path is not None:
                found[table] = path
    return found, unreachable


def _primary_dir(table: str, lot_dir: Optional[Path] = None,
                 konpo_dir: Optional[Path] = None) -> Path:
    """その表の第1パスのフォルダ(仕掛台帳の3つ → 仕掛台帳のフォルダ、LS4LOT → 梱包課共有)。"""
    if table in config.konpo_db_files():
        return Path(konpo_dir if konpo_dir is not None else config.konpo_db_dir())
    return Path(lot_dir if lot_dir is not None else config.lot_db_dir())


def _last_source(conn: sqlite3.Connection, table: str) -> Optional[Path]:
    """前に取り込んだファイル(取り込み記録)。無ければ None。"""
    try:
        row = conn.execute("SELECT ファイル FROM 取り込み記録 WHERE テーブル = ?", (table,)).fetchone()
    except sqlite3.Error:
        return None
    return Path(str(row[0])) if row and row[0] else None


def held_back(conn: sqlite3.Connection, table: str, path: Path,
              lot_dir: Optional[Path] = None, konpo_dir: Optional[Path] = None) -> str:
    """第1パスに**届かない**ので、代わりのファイル(第2パス・アプリのフォルダの写し)で入れ替えないときの理由。

    統合 1.2.61。別のツールで、共有ファイルが読めなかったのを「表が無い」と取り違えて手元の実績を送り直し、
    重複を大量に作った事案があった。ここでは以前、第1パスのフォルダに一瞬届かないと「ファイルが無い」とみなし、
    第2パス(実績の形式なら今月の行だけ・割数だけ)やアプリのフォルダの古い写しで**手元の表を総入れ替え**していた。

    見送るのは「前は第1パスから取り込んでいた」かつ「いま第1パスのフォルダに届かない」とき。フォルダに届いて
    ファイルだけ無いとき、前から代わりのファイルを使っている端末(共有に届かない端末の写し)は、いままでどおり。
    """
    primary = _primary_dir(table, lot_dir, konpo_dir)
    if _same_file(Path(path).parent, primary):
        return ""
    last = _last_source(conn, table)
    if last is None or _same_file(last, path) or not _same_file(last.parent, primary):
        return ""
    # 第1パスを3回見て「届くが無い」と決まったときだけ移る(統合 1.2.83)。届かない・いまは見つかる(取り違えの途中)は見送る
    names = {**config.LOT_DB_FILES, **config.konpo_db_files()}
    located = source_db.locate(primary, names.get(table, Path(path).name),
                               named=table in config.konpo_db_files())
    if located.absent:
        return ""
    if located.path is not None:
        return (f"{table}: 第1パス({primary})のファイルが見つかったので、{Path(path).name} では入れ替えず、"
                "次の取り込みで第1パスから読みます")
    return (f"{table}: 第1パス({primary})に届かないので、手元は前の中身のままにしました"
            f"({Path(path).name} で入れ替えていません。届くようになったら取り込み直します)")


def find_second_lots() -> dict[str, Path]:
    """**第2パス**のファイル(手元の表名 → 場所。4ファイル)。第2パスを設定していなければ空。

    第2パスのフォルダでは**第2パスのファイル名だけ**を探す(`config.lot_db2_files`)。名前を変えて
    いれば、第2パスに SIKALOT.sqlite3 があっても読まない(取り違えを防ぐ)。
    **第1パスと同じファイル**(同じフォルダ・同じ名前)は第2パスとしては数えない(2度読まない)。
    """
    second = config.lot_db_dir2()
    if second is None:
        return {}
    firsts = {
        **{t: source_db.find(config.lot_db_dir(), n) for t, n in config.LOT_DB_FILES.items()},
        **{t: source_db.find_named(config.konpo_db_dir(), n)
           for t, n in config.konpo_db_files().items()},
    }
    found: dict[str, Path] = {}
    for table, name in config.lot_db2_files().items():
        path = source_db.find_named(second, name)
        if path is None or _same_file(path, firsts.get(table)):
            continue
        found[table] = path
    return found


def _same_file(a: Optional[Path], b: Optional[Path]) -> bool:
    if a is None or b is None:
        return False
    import os
    return os.path.normcase(os.path.abspath(a)) == os.path.normcase(os.path.abspath(b))


def is_results_file(table: str, path: Path) -> bool:
    """仕掛当工程を**実績の形式**で読むファイルか(名前が LS4LOT 以外。`common/ls4_source.py`)。"""
    return table == "仕掛当工程" and ls4_source.is_results_name(Path(path).name)


def _results_tables(path: Path) -> dict[str, list[str]]:
    """実績のファイルの表と列。"""
    return {t: source_db.columns(Path(path), t) for t in source_db.list_tables(Path(path))}


def second_missing_columns(path: Path, table: str) -> list[str]:
    """2つ目のファイルに**足りない列**(取り込み元の列名)。現場の約束「名前は変えても、
    中身の要る列は必ずそろえる」を設定画面で確かめるため。読めなければ空。

    仕掛当工程を実績の形式で読むファイルなら、実績の形式の要る列で見る(統合 1.2.29)。"""
    try:
        if is_results_file(table, path):
            tables = _results_tables(Path(path))
            if not tables or ls4_source.choose_table(tables, import_specs.SOURCE_TABLE):
                return []
            best = tables.get(import_specs.SOURCE_TABLE) or next(iter(tables.values()))
            return ls4_source.missing_required(best)
        have = set(source_db.columns(Path(path), import_specs.SOURCE_TABLE))
    except (source_db.SourceError, OSError):
        return []
    if not have:
        return []
    return [src for _col, src, _conv in import_specs.IMPORT_SPECS[table] if src not in have]


def read_source(table: str, path: Path) -> tuple[list[dict[str, Any]], list, str]:
    """取り込み元の行と、使う対応表と、知らせ(空でよい)。

    仕掛当工程のファイル名が LS4LOT 以外なら**実績の形式**で読む(統合 1.2.29・現場の指示):
    要る列をそろえた表を探し、ロットごとに作業開始がいちばん新しい1行にして返す
    (`common/ls4_source.pick_rows`。統合 1.2.80 から月を問わない。以前はいまの年月の行だけ)。
    """
    if not is_results_file(table, path):
        return read_table(path), import_specs.IMPORT_SPECS[table], ""
    try:
        tables = _results_tables(Path(path))
        picked = ls4_source.choose_table(tables, import_specs.SOURCE_TABLE)
        if picked is None:
            best = tables.get(import_specs.SOURCE_TABLE) or (next(iter(tables.values())) if tables else [])
            raise SyncError(f"{Path(path).name} に実績の形式の列がありません: "
                            f"{', '.join(ls4_source.missing_required(best))}"
                            "(名前が LS4LOT 以外のファイルは実績の形式で読みます)")
        rows = source_db.read_table(Path(path), picked)
    except source_db.SourceError as exc:
        raise SyncError(str(exc)) from exc
    if not rows:
        # 元の表が**空**(変換ツールが書き直している途中・途中で切れたファイル)。今月の行が無いのとは別で、
        # 手元を空にしない(統合 1.2.61。読めない・空を「今月は無い」と取り違えて消さない)
        raise SourceEmpty(f"{Path(path).name} の表が空です(書き直し中かもしれません)")
    kept = ls4_source.pick_rows(rows)
    note = (f"仕掛当工程: {Path(path).name} は実績の形式で読みました"
            f"({ls4_source.period_text()} {len(kept):,}ロット / 全 {len(rows):,}行)")
    return kept, import_specs.RESULTS_SPEC, note


def missing_sources(found: dict[str, Path]) -> dict[str, str]:
    """見つからなかったファイル。`{手元の表名: ファイル名}`。"""
    return {table: name for table, name in config.source_files().items()
            if table not in found}


# ==================================================================
# 結果
# ==================================================================
@dataclass
class ImportResult:
    """1回の取り込みの結果。画面に出すためのまとめ。"""

    imported: dict[str, int] = field(default_factory=dict)
    skipped: dict[str, int] = field(default_factory=dict)
    errors: list[str] = field(default_factory=list)
    # 知らせ(失敗ではない)。仕掛台帳の2つ目から足した件数など
    notes: list[str] = field(default_factory=list)

    @property
    def total(self) -> int:
        return sum(self.imported.values())

    @property
    def ok(self) -> bool:
        return not self.errors

    def merge(self, other: "ImportResult") -> "ImportResult":
        self.imported.update(other.imported)
        self.skipped.update(other.skipped)
        self.errors.extend(other.errors)
        self.notes.extend(other.notes)
        return self

    def summary(self) -> str:
        """一行で言う。"""
        if not self.imported and self.errors:
            return "取り込めませんでした"
        parts = [f"{t} {n:,}件" for t, n in self.imported.items()]
        text = " / ".join(parts) if parts else "0件"
        if self.errors:
            text += f"（{len(self.errors)}件の問題あり）"
        return text


# ==================================================================
# 読む
# ==================================================================
def read_table(path: Path, table: str = import_specs.SOURCE_TABLE) -> list[dict[str, Any]]:
    """取り込み元の1表を丸ごと読む。**読み取り専用で開く。**"""
    try:
        return source_db.read_table(path, table)
    except source_db.SourceError as exc:
        raise SyncError(str(exc)) from exc


def source_created_at(path: Path) -> str:
    """取り込み元の `_更新情報` にある作成日時。

    `SIKALOT` / `SIKAHIKI` / `SIKAODR` はこの表を持っていて、
    `作成日時` `RNE` `件数` が入っている。画面に「いつ時点の台帳か」を
    出すために使う。**LS4LOT には無い**ので、その場合は空を返す
    (呼び出し側はファイルの更新時刻へ落とす)。
    """
    try:
        rows = source_db.read_table(path, "_更新情報")
    except source_db.SourceError:
        return ""
    for row in rows:
        if str(row.get("項目", "")).strip() == "作成日時":
            return str(row.get("値", "") or "").strip()
    return ""


# ==================================================================
# 取り込む
# ==================================================================
def import_table(conn: sqlite3.Connection, table: str, source_path: Path, *,
                 result: Optional[ImportResult] = None) -> ImportResult:
    """1つの表を総入れ替えで取り込む。

    **元に無い列があれば先に言う。** `row.get()` は無い列を None に
    するので、上流が列名を変えても取り込み自体は「成功」してしまい、
    中身だけが空になる。鍵の列が無いなら**入れない** ── 空の鍵で
    総入れ替えすると、それまで使えていたデータまで消える。
    """
    result = result or ImportResult()

    # **目印は読む前に取る**(統合 1.2.49・現場の指摘)。読み終えてから取ると、読んでいる間・
    # 読み終えた直後に上流が書いた分を「取り込んだ」と覚えて、次から読まなくなる。
    # 作成日時も同じ間に読む(読み終えたあとで目印が変わっていれば、次の取り込みで読み直す)
    stamp = source_db.file_stamp(source_path)
    created_at = source_created_at(source_path)
    try:
        rows, spec, note = read_source(table, source_path)
    except SourceEmpty as exc:
        kept = _local_count(conn, table)
        result.imported[table] = 0
        result.notes.append(f"{table}: {exc}。手元は前の中身のまま({kept:,}件)です。入れ替えていません")
        log.warning("%s: %s(手元は前の中身のまま)", table, exc)
        return result
    except SyncError as exc:
        log.warning("%s: 読み取り失敗 %s", table, exc)
        result.errors.append(f"{table}: {exc}")
        return result
    if source_db.file_stamp(source_path) != stamp:
        log.info("%s: 読んでいる間に元が書き換わりました。次の取り込みで読み直します", table)
    results_format = spec is import_specs.RESULTS_SPEC
    if note:
        result.notes.append(note)

    # 実績の形式は、行が無ければ**空にする**(統合 1.2.80 から月を問わずいちばん新しい行。以前は今月の行だけ)
    if not rows and not results_format:
        # **動きは変えない**(元が空なら入れ替えない ── 空の台帳で手元を消さない)。ただ
        # 「0件」だけだと空にしたように見えるので、前の中身のままだと書き添える(統合 1.2.49)
        result.imported[table] = 0
        kept = _local_count(conn, table)
        if kept:
            result.notes.append(f"{table}: 元の表が空なので、手元は前の中身のまま"
                                f"({kept:,}件)です。入れ替えていません")
        # この形の元は見た、とだけ覚える(「新しい台帳があります」を出し続けない)
        _note_seen(conn, table, source_path, stamp)
        return result

    present = set(rows[0].keys()) if rows else {src for _c, src, _v in spec}
    missing = [src for _col, src, _conv in spec if src not in present]
    if missing:
        keys = {src for col, src, _conv in spec
                if col in import_specs.REQUIRED_KEY_COLUMNS.get(table, ())}
        lost = [m for m in missing if m in keys]
        note = f"{table}: 元のファイルに無い列があります: {', '.join(missing)}"
        if lost:
            result.errors.append(
                note + f" ── {', '.join(lost)} が無いので取り込みません")
            log.warning("%s: 鍵の列が無いため取り込みを見送りました: %s", table, lost)
            return result
        result.errors.append(note + " ── その列は空で取り込みます")
        log.warning("%s: 元に無い列: %s", table, missing)

    columns = [c[0] for c in spec]
    col_list = ", ".join(f'"{c}"' for c in columns)
    placeholders = ", ".join("?" for _ in columns)
    required = import_specs.REQUIRED_KEY_COLUMNS.get(table, ())
    blanks = import_specs.BLANK_IS_MISSING.get(table, ())
    fallbacks = import_specs.NULL_FALLBACKS

    imported = skipped = 0
    try:
        with conn:
            conn.execute(f'DELETE FROM "{table}"')
            for row in rows:
                values = {col: conv(row.get(src)) for col, src, conv in spec}
                if any(values[k] is None for k in required):
                    skipped += 1
                    continue
                if any(str(values[k] or "").strip() == "" for k in blanks):
                    skipped += 1
                    continue
                conn.execute(
                    f'INSERT INTO "{table}" ({col_list}) VALUES ({placeholders})',
                    [values[col] if values[col] is not None else fallbacks.get(conv)
                     for col, _src, conv in spec])
                imported += 1
    except sqlite3.Error as exc:
        log.exception("%s: 取り込み中にエラー", table)
        result.errors.append(f"{table}: {exc}")
        return result

    result.imported[table] = imported
    if skipped:
        result.skipped[table] = skipped
    _note_imported(conn, table, source_path, imported, stamp=stamp, created_at=created_at)
    log.info("%s: %s件取り込み(%s件スキップ)", table, imported, skipped)
    return result


#: 取り込みは同時に1つ(「取り込み」ボタン・起動時の自動取り込み・15 分おきの見回り。統合 1.2.77)
_import_lock = threading.Lock()


def is_importing() -> bool:
    """いま取り込んでいるか。"""
    return _import_lock.locked()


#: 起動時の自動取り込みのあいだ立っている(`modules/packing_details/__init__.py` が立てて下ろす)
_boot_import = threading.Event()


def boot_importing() -> bool:
    """起動時の自動取り込みが、まだ終わっていないか。"""
    return _boot_import.is_set()


#: 起動時の取り込みを Rust(明3)に頼んだとき、終わったら立てる(`_start_auto_import`)
_boot_done: Optional[threading.Event] = None


def ask_boot_import(done: threading.Event) -> None:
    """起動時の取り込みを Rust に頼む。終わったら `boot_import_done` が呼ばれる。"""
    global _boot_done
    _boot_done = done
    _boot_import.set()
    rust_link.kick("details.boot_import")


def boot_import_done() -> None:
    _boot_import.clear()
    if _boot_done is not None:
        _boot_done.set()


def import_all(conn: sqlite3.Connection, *,
               lot_dir: Optional[Path] = None,
               konpo_dir: Optional[Path] = None,
               progress: Optional[Progress] = None,
               force: bool = False,
               only: Optional[Iterable[str]] = None) -> ImportResult:
    """4ファイルまとめて取り込む(同時に1つ。ほかが取り込み中なら終わるのを待つ)。"""
    with _import_lock:
        return _import_all(conn, lot_dir=lot_dir, konpo_dir=konpo_dir, progress=progress,
                           force=force, only=only)


def _import_all(conn: sqlite3.Connection, *,
                lot_dir: Optional[Path] = None,
                konpo_dir: Optional[Path] = None,
                progress: Optional[Progress] = None,
                force: bool = False,
                only: Optional[Iterable[str]] = None) -> ImportResult:
    """4ファイルまとめて取り込む。画面の「取り込み」ボタン用。

    `force` が偽なら、**元が前回から変わっていないファイルは飛ばす**。
    仕掛台帳は日々更新されるので結果的にほぼ毎回読み、変わっていない
    ものだけが省かれる。

    `only` は取り込む表(手元の表名)。設定画面で**置き場所を変えた欄の分だけ**
    取り込むときに使う(仕掛台帳の3つ / 梱包課共有の LS4LOT)。
    """
    result = ImportResult()
    notify = progress or _noop_progress
    wanted = set(only) if only is not None else set(config.source_files())
    if force:
        source_db.forget_located()                 # 押したときは「無い・届かない」を覚えたままにしない
    found = {t: p for t, p in find_sources(lot_dir, konpo_dir).items() if t in wanted}

    if not found:
        places = []
        if wanted & set(config.LOT_DB_FILES):
            places.append(f"{config.lot_db_dir()} に "
                          f"{', '.join(n for t, n in config.LOT_DB_FILES.items() if t in wanted)} を")
        konpo_names = config.konpo_db_files()
        if wanted & set(konpo_names):
            places.append(f"{config.konpo_db_dir()} に "
                          f"{', '.join(n for t, n in konpo_names.items() if t in wanted)} を")
        second_dir = config.lot_db_dir2()
        if second_dir is not None and lot_dir is None and konpo_dir is None:
            # 第2パスは第2パスの名前で探した(見つからない文もその名前で言う)
            places.append(f"(第2パスは {second_dir} に "
                          f"{', '.join(n for t, n in config.lot_db2_files().items() if t in wanted)})")
        result.errors.append(f"取り込み元が見つかりません。{'、'.join(places)}置いてください。")
        notify(100, "取り込み元が見つかりません", False)
        return result

    items = list(found.items())
    second = find_second_lots() if lot_dir is None and konpo_dir is None else {}
    for index, (table, path) in enumerate(items):
        pct = 100 * index // len(items)
        notify(pct, f"{table} を読み込み中...（{index + 1}/{len(items)}）")
        # 1つ目にファイルがあり、2つ目にも同じ表のファイルがあれば、あとで足す
        extra = second.get(table)
        extra = extra if extra is not None and extra != path else None
        if (not force and not needs_import(conn, path)
                and (extra is None or not needs_import(conn, extra))):
            log.info("%s: 元が変わっていないので飛ばします (%s)", table, path.name)
            continue
        why = held_back(conn, table, path, lot_dir, konpo_dir)
        if why:
            log.warning(why)
            result.errors.append(why)
            continue
        import_table(conn, table, path, result=result)
        if extra is not None and table in result.imported:
            merge_second(conn, table, extra, result)
        if result.errors and table in [e.split(":")[0] for e in result.errors]:
            notify(pct, f"{table} を読み込み中...", False)

    if "仕掛当工程" in wanted:
        results = [p for p in (found.get("仕掛当工程"), second.get("仕掛当工程"))
                   if p is not None and is_results_file("仕掛当工程", p)]
        if results and (force or _results_lots_need(conn, results)):
            import_results_lots(conn, results, result)

    for table, filename in missing_sources(found).items():
        if table in wanted:
            result.errors.append(f"{filename} が見つからないため {table} は更新していません")

    notify(100, result.summary(), result.ok)
    return result


# ==================================================================
# 仕掛ロットに無いロットを、実績の形式のファイルから引けるようにする(統合 1.2.78・現場の指摘)
# ==================================================================
#: 手元の表と、取り込み記録の名前
RESULTS_LOT_TABLE = "仕掛ロット_実績"
RESULTS_LOT_NOTE = "仕掛ロット(実績)"


def _results_mark(paths: list[Path]) -> tuple[str, str]:
    """実績のファイル(1つか2つ)の (場所, 目印) を1つの文字列にまとめる。届かないものがあれば目印は空。"""
    stamps = [source_db.file_stamp(Path(p)) for p in paths]
    where = " | ".join(str(p) for p in paths)
    if any(st is None for st in stamps):
        return where, ""
    return where, " | ".join(stamp_text(st) for st in stamps)


def _results_lots_need(conn: sqlite3.Connection, paths: list[Path]) -> bool:
    """実績のファイルが、前に仕掛ロット_実績へ取り込んだときから変わったか(まだなら変わった扱い)。"""
    where, mark = _results_mark(paths)
    if not mark:
        return False                          # 届かない。前の中身のまま
    row = conn.execute("SELECT ファイル, 目印 FROM 取り込み記録 WHERE テーブル = ?",
                       (RESULTS_LOT_NOTE,)).fetchone()
    return row is None or str(row[0]) != where or str(row[1] or "") != mark


def import_results_lots(conn: sqlite3.Connection, paths: list[Path],
                        result: ImportResult) -> int:
    """実績の形式のファイル(実績_LS4 など)から、ロットの用途・材質・板厚などを `仕掛ロット_実績` へ入れる。

    現場で起きたこと: 資材計算・ペナラベルは LOTNO を引けるのに、梱包明細だけ「該当するﾛｯﾄ情報が見つかりません」
    (取り込み直しても同じ)。LS4 を通り終えたコイルは**仕掛ロット(SIKALOT)から外れる**が、仕掛引当(SIKAHIKI)と
    実績_LS4 には残る(2026-10 の実ファイルで、実績_LS4 の 912 ロットのうち 899 ロットが SIKALOT に無かった)。
    資材計算は仕掛引当、ペナラベルは仕掛引当・実績から引くので見つかり、梱包明細だけ SIKALOT の行を必ず要った。

    - 列は SIKALOT と同じ名前(用途ｺｰﾄﾞ・用途名・製造材質・製造調質・製造板厚・製造板幅・ｵｰﾀﾞｰ板厚・ｵｰﾀﾞｰ板幅・
      ｵｰﾀﾞｰ板丈・設計_設備ｺｰｽ・実績_設備ｺｰｽ)。ロットごとに作業開始がいちばん新しい行。**月は絞らない**
      (割数も統合 1.2.80 から月を問わない)
    - 総入れ替え。読めない・空なら入れ替えない(前の中身のまま)
    - 引くときは仕掛ロットを先に見て、無いときだけここを見る(`lot_repo.find_lot`。条件は同じ ｵｰﾀﾞｰ板丈 = 0)
    """
    spec = import_specs.IMPORT_SPECS["仕掛ロット"]
    best: dict[str, dict] = {}
    where, mark = _results_mark(paths)                # 目印は読む前に取る(`import_table` と同じ)
    for path in paths:
        try:
            tables = _results_tables(Path(path))
            picked = ls4_source.choose_table(tables, import_specs.SOURCE_TABLE)
            if picked is None:
                continue
            rows = source_db.read_table(Path(path), picked)
        except (source_db.SourceError, OSError) as exc:
            result.errors.append(f"{RESULTS_LOT_NOTE}: {Path(path).name} を読めませんでした({exc})。"
                                 "前の中身のままです")
            log.warning("%s: %s を読めません: %s", RESULTS_LOT_NOTE, path, exc)
            return 0
        for row in rows:
            lot = str(row.get(ls4_source.COL_LOT) or "").strip().upper()
            if not lot:
                continue
            known = best.get(lot)
            start = str(row.get(ls4_source.COL_START) or "")
            if known is None or start > str(known.get(ls4_source.COL_START) or ""):
                best[lot] = row
    if not best:
        log.info("%s: 実績のファイルにロットの行がありません(前の中身のまま)", RESULTS_LOT_NOTE)
        return 0
    columns = [c[0] for c in spec]
    col_list = ", ".join(f'"{c}"' for c in columns)
    placeholders = ", ".join("?" for _ in columns)
    fallbacks = import_specs.NULL_FALLBACKS
    try:
        with conn:
            conn.execute(f'DELETE FROM "{RESULTS_LOT_TABLE}"')
            for lot, row in best.items():
                values = {col: conv(row.get(src)) for col, src, conv in spec}
                values["ロット番号"] = lot
                conn.execute(f'INSERT INTO "{RESULTS_LOT_TABLE}" ({col_list}) VALUES ({placeholders})',
                             [values[col] if values[col] is not None else fallbacks.get(conv)
                              for col, _src, conv in spec])
    except sqlite3.Error as exc:
        log.exception("%s: 取り込み中にエラー", RESULTS_LOT_NOTE)
        result.errors.append(f"{RESULTS_LOT_NOTE}: {exc}")
        return 0
    with conn:
        conn.execute(
            "INSERT INTO 取り込み記録 (テーブル, ファイル, 更新時刻, 取り込み日時, 元作成日時, 件数, 目印)"
            " VALUES (?, ?, 0, ?, '', ?, ?)"
            " ON CONFLICT(テーブル) DO UPDATE SET ファイル=excluded.ファイル,"
            " 取り込み日時=excluded.取り込み日時, 件数=excluded.件数, 目印=excluded.目印",
            (RESULTS_LOT_NOTE, where, datetime.now().strftime("%Y-%m-%d %H:%M:%S"), len(best), mark))
    result.notes.append(f"仕掛ロットに無いロットのために、{', '.join(Path(p).name for p in paths)} から"
                        f" {len(best):,}ロットの用途・材質・板厚を取り込みました")
    log.info("%s: %s ロット取り込み", RESULTS_LOT_NOTE, len(best))
    return len(best)


# 2つ目から足すときの「同じもの」の決め方。この鍵が1つ目に無いものだけ足す
LOT_MERGE_KEYS = {"仕掛ロット": "ロット番号", "仕掛引当": "ロット番号", "仕掛受注": "受注番号",
                  "仕掛当工程": "ロット番号"}
#: 2つ目の取り込みを覚える名前(取り込み記録。表の記録とは別に持つ)
SECOND_NOTE = "{table}(2つ目)"


def merge_second(conn: sqlite3.Connection, table: str, path: Path,
                 result: ImportResult) -> int:
    """**第2パス**のファイルから、**第1パスに無いもの**だけを手元に足す。足した行数(4ファイルとも)。

    1つ目にファイルはあるが、目当てのロット(受注)が入っていないとき、2つ目にあれば
    それを使う(python-web-tools と同じ)。同じロット・受注が両方にあれば1つ目を正とする
    (2つ目の行は足さない)。読めなければ一言残して何もしない(1つ目の分は入っている)。
    """
    key = LOT_MERGE_KEYS[table]
    stamp = source_db.file_stamp(path)        # 読む前に(`import_table` と同じ)
    try:
        rows, spec, _note = read_source(table, path)
    except SyncError as exc:
        result.errors.append(f"{table}: 第2パスのファイルを読めませんでした({exc})")
        log.warning("%s: 2つ目 %s を読めません: %s", table, path, exc)
        return 0
    missing = second_missing_columns(path, table)
    lost = [src for col, src, _conv in spec
            if col in import_specs.REQUIRED_KEY_COLUMNS.get(table, ()) and src in missing]
    if lost:
        result.errors.append(f"{table}: 第2パスのファイル {path.name} に鍵の列がありません"
                             f"({', '.join(lost)})。第2パスからは足していません")
        return 0
    columns = [c[0] for c in spec]
    col_list = ", ".join(f'"{c}"' for c in columns)
    placeholders = ", ".join("?" for _ in columns)
    required = import_specs.REQUIRED_KEY_COLUMNS.get(table, ())
    blanks = import_specs.BLANK_IS_MISSING.get(table, ())
    fallbacks = import_specs.NULL_FALLBACKS
    have = {str(r[0]) for r in conn.execute(f'SELECT DISTINCT "{key}" FROM "{table}"')}
    added = 0
    keys: set[str] = set()
    try:
        with conn:
            for row in rows:
                values = {col: conv(row.get(src)) for col, src, conv in spec}
                if any(values[k] is None for k in required):
                    continue
                if any(str(values[k] or "").strip() == "" for k in blanks):
                    continue
                value = values.get(key)
                if value is None or str(value).strip() == "" or str(value) in have:
                    continue
                conn.execute(
                    f'INSERT INTO "{table}" ({col_list}) VALUES ({placeholders})',
                    [values[col] if values[col] is not None else fallbacks.get(conv)
                     for col, _src, conv in spec])
                added += 1
                keys.add(str(value))
    except sqlite3.Error as exc:
        log.exception("%s: 2つ目から足す途中でエラー", table)
        result.errors.append(f"{table}: 第2パスから足せませんでした({exc})")
        return 0
    _note_imported(conn, SECOND_NOTE.format(table=table), path, added, stamp=stamp)
    if added:
        result.imported[table] = result.imported.get(table, 0) + added
        what = "受注" if key == "受注番号" else "ロット"
        result.notes.append(f"{table}: 第1パスに無い{what} {len(keys):,}件"
                            f"({added:,}行)を第2パス({path.name})から足しました")
    log.info("%s: 2つ目(%s)から %s行 足しました", table, path, added)
    return added


# ==================================================================
# 更新の検知
# ==================================================================
def stamp_text(stamp: Optional[tuple]) -> str:
    """目印を記録に書く形(文字)にする。"""
    return "" if stamp is None else json.dumps(stamp, separators=(",", ":"))


def needs_import(conn: sqlite3.Connection, path: Path) -> bool:
    """元ファイルが前回の取り込み以降に変わっているか。

    **一度も取り込んでいなければ「要る」と答える。** 分からないのに
    「変わっていない」と答えると、古い台帳を使い続けることになる。

    ファイルを**開かずに**判定する(大きさと更新時刻だけ見る)ので、共有への
    往復は少なくて済む。

    (統合 1.2.49・現場の指摘)比べるのは本体と `-wal` `-journal` の (大きさ, 更新時刻) で、
    **違えば変わった**と見る(`source_db.file_stamp`)。以前は本体の更新時刻だけを `>` と
    1秒の余裕で比べていたので、WAL で `-wal` にだけ書かれた・更新時刻の古いファイルで
    置き換えた・読み終えてから記録を書くまでの間に書き換わった、を取りこぼした。
    """
    stamp = source_db.file_stamp(Path(path))
    if stamp is None:
        return False                       # 届いていない。見に行けない
    row = conn.execute("SELECT 目印 FROM 取り込み記録 WHERE ファイル = ?",
                       (str(path),)).fetchone()
    # 目印が空(この版より前に取り込んだ記録)なら、分からないので「要る」
    return row is None or str(row[0] or "") != stamp_text(stamp)


def _note_imported(conn: sqlite3.Connection, table: str, path: Path,
                   count: int, *, stamp: Optional[tuple] = None,
                   created_at: Optional[str] = None) -> None:
    """取り込んだ、と覚える。

    `stamp` は**読む前に取った**目印(`import_table`)。省けばいまの目印。
    `created_at` も読んだときのもの。省けばいま読む。
    """
    if stamp is None:
        stamp = source_db.file_stamp(Path(path))
    mtime = stamp[0][1] / 1e9 if stamp else 0.0
    if created_at is None:
        created_at = source_created_at(path)
    with conn:
        conn.execute(
            "INSERT INTO 取り込み記録"
            " (テーブル, ファイル, 更新時刻, 取り込み日時, 元作成日時, 件数, 目印)"
            " VALUES (?, ?, ?, ?, ?, ?, ?)"
            " ON CONFLICT(テーブル) DO UPDATE SET"
            " ファイル=excluded.ファイル, 更新時刻=excluded.更新時刻,"
            " 取り込み日時=excluded.取り込み日時,"
            " 元作成日時=excluded.元作成日時, 件数=excluded.件数, 目印=excluded.目印",
            (table, str(path), mtime, datetime.now().strftime("%Y-%m-%d %H:%M:%S"),
             created_at, count, stamp_text(stamp)))


def _note_seen(conn: sqlite3.Connection, table: str, path: Path,
               stamp: Optional[tuple]) -> None:
    """元を見たが入れ替えなかった(元が空)。**前に同じ元から取り込んだ記録の目印だけ**新しくする。

    件数・取り込み日時は前のまま(手元の中身は前のまま)。記録が無ければ何もしない。
    """
    if stamp is None:
        return
    with conn:
        conn.execute("UPDATE 取り込み記録 SET 目印 = ?, 更新時刻 = ?"
                     " WHERE テーブル = ? AND ファイル = ?",
                     (stamp_text(stamp), stamp[0][1] / 1e9, table, str(path)))


def _local_count(conn: sqlite3.Connection, table: str) -> int:
    try:
        row = conn.execute(f'SELECT COUNT(*) FROM "{table}"').fetchone()
    except sqlite3.Error:
        return 0
    return int(row[0]) if row else 0


def source_marks(found: Optional[dict[str, Path]] = None
                 ) -> dict[str, list[tuple[str, Path, Optional[tuple]]]]:
    """取り込み元の目印。`{手元の表名: [(記録の名前, 場所, 目印), ...]}`。

    **ファイルの大きさと更新時刻を見るだけ**で、中身は読まない(共有が遅いときは、呼び手が
    別のスレッドで待つ時間を区切る)。第2パスから足している表は、2つ目も並べる。
    """
    if found is None:
        found = find_sources()
    second = find_second_lots()
    out: dict[str, list[tuple[str, Path, Optional[tuple]]]] = {}
    for table, path in found.items():
        items = [(table, path, source_db.file_stamp(path))]
        extra = second.get(table)
        if extra is not None and extra != path:
            items.append((SECOND_NOTE.format(table=table), extra, source_db.file_stamp(extra)))
        out[table] = items
    return out


def newer_sources(conn: sqlite3.Connection,
                  marks: Optional[dict[str, list[tuple[str, Path, Optional[tuple]]]]] = None
                  ) -> list[str]:
    """**前に取り込んだあと、元が変わった**表(手元の表名)。画面の上の帯に
    「新しい台帳があります」と出すため(統合 1.2.49・現場の指摘)。

    `marks` は `source_marks()` の結果(省けばいま見る)。手元の記録と比べるだけ。
    一度も取り込んでいない表は入れない(「まだ取り込まれていません」の案内が別にある)。
    取り込んだ場所と違うファイルを見ているときも「変わった」とする。
    """
    if marks is None:
        marks = source_marks()
    out: list[str] = []
    for table, items in marks.items():
        for name, path, stamp in items:
            if stamp is None:
                continue                         # いまは届かない
            row = conn.execute("SELECT ファイル, 目印 FROM 取り込み記録 WHERE テーブル = ?",
                               (name,)).fetchone()
            if row is None:
                continue                         # 取り込んでいない(2つ目は足していない)
            if str(row[0]) != str(path) or str(row[1] or "") != stamp_text(stamp):
                out.append(table)
                break
    return out


@dataclass(frozen=True)
class SourceStamp:
    """取り込み元1つの鮮度。画面に出す。"""

    table: str
    filename: str
    found: Optional[bool]       # None = 見に行っていない(`stamps(check=False)`)
    created_at: str = ""        # 元の `_更新情報` にある作成日時
    imported_at: str = ""       # こちらが取り込んだ日時
    count: int = 0

    @property
    def imported(self) -> bool:
        """一度でも取り込めているか。**いま元が届くかとは別。**"""
        return bool(self.imported_at)

    @property
    def as_of(self) -> str:
        """「いつ時点の台帳か」。元が名乗る作成日時を優先する。"""
        if not self.imported:
            return "未取込"
        return self.created_at or self.imported_at

    @property
    def as_of_short(self) -> str:
        """上の帯に出す短い形。`2026-09-14T09:00:26` → `2026-09-14 09:00`。

        **年は落とさない。** 秒と `T` は読むときに要らないが、年まで
        削ると去年の台帳が今朝のものに見える。4つ並べても折り返さない
        だけの幅は、これで足りる。
        """
        v = self.as_of
        if len(v) >= 16 and v[4] == "-" and v[10] in "T ":
            return v[:10] + " " + v[11:16]
        return v

    def to_dict(self) -> dict[str, Any]:
        """画面へ渡す形。**導き出した値もここに入れる。**

        `__dict__` をそのまま渡すと `as_of` と `imported` が落ちて、
        受け取った側が `found` から組み立て直すことになる ── そして
        「届かない」と「取り込んでいない」を取り違える(実際そうなって
        いた)。判断はここ1か所に置く。
        """
        return {"table": self.table, "filename": self.filename,
                "found": self.found, "created_at": self.created_at,
                "imported_at": self.imported_at, "count": self.count,
                "imported": self.imported, "as_of": self.as_of,
                "as_of_short": self.as_of_short}


def stamps(conn: sqlite3.Connection, *, check: bool = True,
           found: Optional[dict[str, Path]] = None) -> list[SourceStamp]:
    """取り込み元それぞれの鮮度。設定画面と画面上部の断り書きに使う。

    `check` が偽なら**取り込み元を見に行かない**(`found` は None)。いつ時点の
    ものが入っているかは手元の記録だけで分かる ── 画面を開くたびに共有へ
    問い合わせると、届かない・遅い共有のぶんだけ画面が出るのが遅れる。
    `found` を渡せば、見に行った結果としてそれを使う(時間を区切って探した結果)。
    """
    if found is None and check:
        found = find_sources()
    out: list[SourceStamp] = []
    for table, filename in config.source_files().items():
        # **取り込んだ実績はテーブル名で引く。** 置き場所(パス)で引くと、
        # 共有に届かない端末では「取り込んであるのに未取込と出る」。
        # いま元が届くか(`found`)と、いつ時点のものが入っているか
        # (`imported_at`)は別の話なので、別々に持つ
        row = conn.execute(
            "SELECT 取り込み日時, 元作成日時, 件数 FROM 取り込み記録"
            " WHERE テーブル = ?", (table,)).fetchone()
        out.append(SourceStamp(
            table, filename, found=(table in found) if found is not None else None,
            created_at=str(row["元作成日時"]) if row else "",
            imported_at=str(row["取り込み日時"]) if row else "",
            count=int(row["件数"]) if row else 0))
    return out


def has_lot_data(conn: sqlite3.Connection) -> bool:
    """仕掛台帳が取り込まれているか。未取り込みなら画面で案内を出す。"""
    row = conn.execute("SELECT COUNT(*) AS c FROM 仕掛ロット").fetchone()
    return bool(row and row["c"])
