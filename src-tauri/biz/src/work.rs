//! 梱包明細の作業(明4。元: `meisai/session.py` `history_repo.py` `meisai_service.py` と `slip_history.py` の手元側)。
//!
//! ```text
//! 画面 ─▶ Session(いまの盤面。アプリに1つ) ─▶ 手元DB(ここだけが作業の表に書く)
//!                                              明細出力・副番履歴・明細スナップショット・明細出力状態・明細履歴
//! ```
//! 途中経過は、条番号表示・廃棄の増減・出力のたびに書く(画面を閉じるとプロセスが終わるため)。
//! 出力は、明細・履歴・副番・連番を**ひとまとまり**で書く。

use std::collections::{BTreeSet, HashSet};

use chrono::NaiveDate;
use rusqlite::Connection;
use serde_json::{json, Value as J};
use unicode_normalization::UnicodeNormalization;

use crate::local_db::{int, row, rows_strict, set_state, state_row, transaction, write, Done, Stop};
use crate::log;
use crate::lot_repo::{search, Lot, Order};
use crate::pyjson;
use crate::pynum::{digit, py_float, strip, Value};
use crate::report::{parse_key, Slip};
use crate::slip_history::cutoff;
use crate::sqlite_toolkit::{now_db_string, sanitize_for_db, Row};
use crate::strand::{add_once, refused, Board, Refused, JOUSU_MAX};

const SESSION: &str = "meisai.session";
const REPO: &str = "meisai.history_repo";
const SERVICE: &str = "meisai.meisai_service";
/// 1枚に載る行数
pub const SHEET_ROWS: usize = 15;
/// 途中経過を残すロットの数
const SNAPSHOT_KEEP: i64 = 5;
/// 書き足しの1欄の文字数(紙の上で入り切る長さ)
const HAND_MAX: usize = 20;
const REPLACED: &str = "作り直し";
const CANCELLED: &str = "取り消し";

fn text(s: &str) -> Value {
    Value::Text(s.into())
}
fn join<T: ToString>(items: &[T]) -> String {
    items.iter().map(T::to_string).collect::<Vec<_>>().join(",")
}
fn marks(n: usize) -> String {
    vec!["?"; n].join(", ")
}

/// Python の `int(文字)`(前後の空白・符号・全角の数字・間の `_` を読む)
pub fn py_int(s: &str) -> Option<i64> {
    let s = strip(s);
    let (sign, body) = match s.chars().next()? {
        '-' => ("-", &s[1..]),
        '+' => ("", &s[1..]),
        _ => ("", s),
    };
    let mut out = String::from(sign);
    let mut last = '_';
    for c in body.chars() {
        match digit(c) {
            Some(d) => out.push((b'0' + d) as char),
            None if c == '_' && last != '_' => {}
            None => return None,
        }
        last = c;
    }
    if last == '_' { None } else { out.parse().ok() }
}

// ------------------------------------------------------------------ 出力状態
pub fn current_lot(conn: &Connection) -> Done<String> {
    Ok(state_row(conn)?.get("現在ロット番号").text_or_empty())
}
pub fn current_seq(conn: &Connection) -> Done<i64> {
    Ok(int(state_row(conn)?.get("現在連番")))
}
pub fn is_printed(conn: &Connection) -> Done<bool> {
    Ok(int(state_row(conn)?.get("印刷済")) == 1)
}
pub fn set_printed(conn: &Connection, printed: bool) -> Done<()> {
    set_state(conn, "印刷済", Value::Int(printed.into()))
}

/// 連番を1つ進めて返す。読んだときの値のままのときだけ書く
fn next_seq(conn: &Connection) -> Done<i64> {
    loop {
        let now = current_seq(conn)?;
        let sql = "UPDATE 明細出力状態 SET 現在連番 = ? WHERE ID = 1 AND 現在連番 = ?";
        if write(conn, sql, &[Value::Int(now + 1), Value::Int(now)], "連番の採番")? == 1 {
            return Ok(now + 1);
        }
        log::info(REPO, &format!("next_seq: 連番が競合したので採り直します ({now})"));
    }
}

// ------------------------------------------------------------------ 副番履歴
pub fn fuban_count(conn: &Connection) -> i64 {
    row(conn, "SELECT COUNT(*) AS c FROM 副番履歴", &[], "history_repo.fuban_count").map_or(0, |r| int(r.get("c")))
}

/// これから出す副番のうち、出力済みのもの(積み上げ順のまま)
fn duplicates(conn: &Connection, lot: &str, keys: &[String]) -> Done<Vec<String>> {
    if keys.is_empty() {
        return Ok(vec![]);
    }
    let full: Vec<Value> = keys.iter().map(|k| Value::Text(format!("{lot}-{k}"))).collect();
    let sql = format!("SELECT 副番キー FROM 副番履歴 WHERE 副番キー IN ({})", marks(full.len()));
    let found: HashSet<String> = rows_strict(conn, &sql, &full, "history_repo.duplicates")?.iter().map(|r| r.get("副番キー").py_str()).collect();
    Ok(keys.iter().filter(|k| found.contains(&format!("{lot}-{k}"))).cloned().collect())
}

/// まだ無い副番だけ足す
fn register(conn: &Connection, lot: &str, keys: &[String]) -> Done<()> {
    for key in keys {
        let full = format!("{lot}-{key}");
        if rows_strict(conn, "SELECT 1 FROM 副番履歴 WHERE 副番キー = ? LIMIT 1", &[text(&full)], "history_repo.is_duplicate")?.is_empty() {
            write(conn, "INSERT INTO 副番履歴 (副番キー, 登録日時) VALUES (?, ?)", &[text(&full), text(&now_db_string())], "副番の登録")?;
        }
    }
    Ok(())
}

// ------------------------------------------------------------------ 途中経過
struct Snapshot {
    zen_kotei: i64,
    jou_su: i64,
    weights: Vec<i64>,
    strands: Vec<i64>,
    used: Vec<String>,
    discarded: Vec<String>,
}

fn load_snapshot(conn: &Connection, lot: &str) -> Option<Snapshot> {
    let r = row(conn, "SELECT * FROM 明細スナップショット WHERE ロット番号 = ?", &[text(lot)], "history_repo.load_snapshot")?;
    let parts = |k: &str| -> Vec<String> {
        r.get(k).text_or_empty().split(',').map(|p| strip(p).to_string()).filter(|p| !p.is_empty()).collect()
    };
    // 読めない要素は0(VBA の Val)
    let ints = |k: &str| parts(k).iter().map(|p| py_float(p).map_or(0, |v| v as i64)).collect();
    Some(Snapshot { zen_kotei: int(r.get("前工程実績数")), jou_su: int(r.get("丈数")), weights: ints("重量"), strands: ints("条数"),
                    used: parts("使用済"), discarded: parts("廃棄") })
}

// ------------------------------------------------------------------ 出力済みの紙
#[derive(Debug, Clone, Default)]
pub struct Output {
    pub slip: Slip,
    pub weights: Vec<i64>,
    pub at: String,
    /// 行の番号(`管理番号`)。出し直すと変わるので、古い紙面からの書き足しを断る目印になる
    pub row_id: i64,
    pub history_id: String,
}

impl Output {
    /// 紙面を作ったときの身元。出し直し・全クリアのあとは見つからなくなる
    pub fn identity(&self) -> String {
        if self.row_id == 0 { String::new() } else { format!("{}:{}", self.row_id, self.history_id) }
    }
}

fn to_output(r: &Row) -> Output {
    let parts = |k: &str| -> Vec<String> { r.get(k).text_or_empty().split(',').map(str::to_string).collect() };
    let weights: Vec<i64> = parts("重量").iter().filter(|w| !strip(w).is_empty()).map(|w| py_float(w).map_or(0, |v| v as i64)).collect();
    Output {
        slip: Slip {
            lot: r.get("ロット番号").py_str(),
            no: int(r.get("No")),
            keys: parts("副番の並び").into_iter().filter(|k| !k.is_empty()).collect(),
            weights: weights.iter().map(|w| *w as f64).collect(),
            hand_size: r.get("手入力サイズ").text_or_empty(),
            hand_lotno: r.get("手入力ロット番号").text_or_empty(),
        },
        weights,
        at: r.get("出力日時").text_or_empty(),
        row_id: int(r.get("管理番号")),
        history_id: r.get("履歴ID").text_or_empty(),
    }
}

pub fn list_outputs(conn: &Connection, lot: &str) -> Done<Vec<Output>> {
    let sql = "SELECT * FROM 明細出力 WHERE ロット番号 = ? ORDER BY No";
    Ok(rows_strict(conn, sql, &[text(lot)], "meisai_service.list_outputs")?.iter().map(to_output).collect())
}
pub fn find_output(conn: &Connection, lot: &str, no: i64) -> Option<Output> {
    let sql = "SELECT * FROM 明細出力 WHERE ロット番号 = ? AND No = ?";
    row(conn, sql, &[text(lot), Value::Int(no)], "meisai_service.find_output").as_ref().map(to_output)
}
/// 出力済みに載っているコイル(`except` の No を除く)
pub fn output_keys(conn: &Connection, lot: &str, except: i64) -> Done<BTreeSet<String>> {
    Ok(list_outputs(conn, lot)?.into_iter().filter(|o| o.slip.no != except).flat_map(|o| o.slip.keys).collect())
}

// ------------------------------------------------------------------ 明細の履歴(手元側)
/// 履歴に残す「どの PC の・どの版の」
#[derive(Debug, Clone, Default)]
pub struct Who {
    pub pc: String,
    pub login: String,
    pub version: String,
    pub test_mode: bool,
}

/// 出力した1枚を履歴に書く。出力と同じまとまりの中で呼ぶ。戻り値は送信ID
fn record_output(conn: &Connection, s: &Session, who: &Who, no: i64, keys: &[String], hand: (&str, &str)) -> Done<String> {
    let board = s.board.as_ref().expect("盤面");
    let id = uuid::Uuid::new_v4().simple().to_string();
    // 読めない副番は、丈・条・重量を0にして残す
    let coils: Vec<(i64, i64, f64)> = keys.iter().map(|k| parse_key(k).map_or((0, 0, 0.0), |(jou, suji)| (jou, suji, board.weight_of(k) as f64))).collect();
    let none = Lot::default();
    let lot = s.lot.as_ref().unwrap_or(&none);
    let orders = |of: fn(&Order) -> &String| s.orders.iter().map(of).filter(|t| !t.is_empty()).cloned().collect::<Vec<_>>().join(",");
    let now = now_db_string();
    let values: Vec<(&str, Value)> = vec![
        ("送信ID", text(&id)), ("ロット番号", text(&board.lot_no)), ("No", Value::Int(no)), ("出力日時", text(&now)),
        ("本数", Value::Int(coils.len() as i64)), ("重量合計", Value::Float(coils.iter().map(|c| c.2).sum())),
        ("用途名", text(&lot.yoto_name)), ("製造材質", text(&lot.zaishitsu)), ("製造調質", text(&lot.choshitsu)),
        ("製造板厚", Value::Float(lot.seizou_thickness)), ("製造板幅", Value::Float(lot.seizou_width)),
        ("設計_設備コース", text(&lot.sekkei_course)), ("実績_設備コース", text(&lot.jisseki_course)),
        ("受注番号", Value::Text(orders(|o| &o.order_no))), ("包装仕様NO", Value::Text(orders(|o| &o.spec_no))),
        ("出力PC", text(&who.pc)), ("ログインID", text(&who.login)), ("版", text(&who.version)), ("更新日時", text(&now)),
        ("モード", text(if who.test_mode { "テストモード" } else { "" })),
        ("手入力サイズ", text(hand.0)), ("手入力ロット番号", text(hand.1)),
    ];
    let cols: Vec<&str> = values.iter().map(|v| v.0).collect();
    let params: Vec<Value> = values.iter().map(|v| v.1.clone()).collect();
    write(conn, &format!("INSERT INTO 明細履歴 ({}) VALUES ({})", cols.join(", "), marks(cols.len())), &params, "明細の履歴")?;
    for (i, (key, (jou, suji, weight))) in keys.iter().zip(coils).enumerate() {
        write(conn, "INSERT INTO 明細履歴_副番 (送信ID, 順, ロット番号, 副番, 丈, 条, 重量) VALUES (?, ?, ?, ?, ?, ?, ?)",
              &[text(&id), Value::Int(i as i64 + 1), text(&board.lot_no), text(key), Value::Int(jou), Value::Int(suji), Value::Float(weight)], "明細の履歴")?;
    }
    Ok(id)
}

/// 手元の履歴を書き換えて、送り直す印を付ける
fn touch(conn: &Connection, ids: &[String], sets: &str, values: &[Value], name: &str) -> Done<i64> {
    let ids: Vec<Value> = ids.iter().filter(|i| !i.is_empty()).map(|i| text(i)).collect();
    if ids.is_empty() {
        return Ok(0);
    }
    let sql = format!("UPDATE 明細履歴 SET {sets}, 更新日時 = ?, 要送信 = 1, 変更回数 = 変更回数 + 1 WHERE 送信ID IN ({})", marks(ids.len()));
    let params: Vec<Value> = values.iter().cloned().chain([text(&now_db_string())]).chain(ids).collect();
    write(conn, &sql, &params, name)
}
/// 紙が使えなくなった印。履歴は消さない(刷って現場へ出た紙を追えるように)
fn mark_state(conn: &Connection, ids: &[String], state: &str) -> Done<i64> {
    touch(conn, ids, "状態 = ?, 作り直し日時 = ?", &[text(state), text(&now_db_string())], &format!("明細の履歴({state})"))
}
/// 紙面を開いた。そのとき刷られる右上の文字も残す
pub fn note_opened(conn: &Connection, ids: &[String], qa: &str) -> Done<()> {
    touch(conn, ids, "紙面を開いた回数 = 紙面を開いた回数 + 1, 最後に紙面を開いた日時 = ?, 右上の文字 = ?",
          &[text(&now_db_string()), text(qa)], "明細の履歴(紙面)").map(drop)
}

/// 共有へ送れた紙に印を付け、手元の3年より前を整理する(1日1回・送り終えた分だけ)。
/// 読んだあとに変わった行は、送れたことにしない
pub fn mark_sent(conn: &Connection, rows: &[(String, i64)], today: NaiveDate, purged_on: &mut Option<NaiveDate>) -> Done<()> {
    transaction(conn, "履歴を送った印", || {
        for (id, changed) in rows {
            write(conn, "UPDATE 明細履歴 SET 要送信 = 0, 送信日時 = ? WHERE 送信ID = ? AND 変更回数 = ?",
                  &[text(&now_db_string()), text(id), Value::Int(*changed)], "履歴を送った印")?;
        }
        Ok(())
    })?;
    if *purged_on == Some(today) {
        return Ok(());
    }
    let limit = [Value::Text(cutoff(today))];
    let stale: i64 = transaction(conn, "手元の履歴の整理", || {
        let stale = conn.query_row("SELECT COUNT(*) FROM 明細履歴 WHERE 出力日時 < ? AND 要送信 = 1", rusqlite::params_from_iter(&limit), |r| r.get(0))?;
        write(conn, "DELETE FROM 明細履歴_副番 WHERE 送信ID IN (SELECT 送信ID FROM 明細履歴 WHERE 出力日時 < ? AND 要送信 = 0)", &limit, "手元の履歴の整理")?;
        write(conn, "DELETE FROM 明細履歴 WHERE 出力日時 < ? AND 要送信 = 0", &limit, "手元の履歴の整理")?;
        Ok(stale)
    })?;
    if stale > 0 {
        log::warn("meisai.slip_history", &format!("3年より前でまだ送れていない履歴が{stale}枚あります(送れるまで消しません)"));
    }
    *purged_on = Some(today);
    Ok(())
}

// ------------------------------------------------------------------ いまの作業
#[derive(Debug, Clone, Default)]
pub struct Session {
    pub board: Option<Board>,
    pub lot: Option<Lot>,
    pub orders: Vec<Order>,
    /// 途中経過から戻した直後か(条番号を作り直す前に確かめる)
    pub restored: bool,
    /// 途中経過から丈数・前工程実績数を戻したか(ロットを開いている間は残る)
    from_snapshot: bool,
}

impl Session {
    pub fn clear(&mut self) {
        *self = Session::default();
    }

    /// ロットを開く。`Ok(Err(文))` は見つからなかった(作業は空になる)
    pub fn open(&mut self, conn: &Connection, lot_no: &str) -> Done<Result<(), String>> {
        let (lot, orders) = match search(conn, lot_no) {
            Ok(found) => found,
            Err(why) => {
                self.clear();
                return Ok(Err(why));
            }
        };
        let mut board = Board { lot_no: lot.lot_no.clone(), zen_kotei: lot.zen_kotei(), ..Board::default() };
        // 丈数は縦割数(1〜20 のときだけ)
        if (1..=JOUSU_MAX).contains(&lot.tate_wari) {
            board.jou_su = lot.tate_wari;
            board.weights = vec![0; lot.tate_wari as usize];
        }
        let lot_no = lot.lot_no.clone();
        *self = Session { board: Some(board), lot: Some(lot), orders, ..Session::default() };
        self.restore(conn)?;
        set_state(conn, "現在ロット番号", Value::Text(lot_no))?;
        Ok(Ok(()))
    }

    /// 前回の途中経過を戻す。数は台帳より途中経過を優先する(作業中の数を勝手に変えない)
    fn restore(&mut self, conn: &Connection) -> Done<()> {
        let board = self.board.as_mut().expect("盤面");
        let Some(snap) = load_snapshot(conn, &board.lot_no) else { return Ok(()) };
        if snap.strands.len() as i64 != snap.jou_su {
            log::info(SESSION, &format!("_restore: 条数データ不整合のためスキップ ({})", board.lot_no));
            return Ok(());
        }
        if !(1..=JOUSU_MAX).contains(&snap.jou_su) {
            log::info(SESSION, &format!("_restore: 丈数が範囲外 jou_su={}", snap.jou_su));
            return Ok(());
        }
        board.zen_kotei = snap.zen_kotei;
        board.jou_su = snap.jou_su;
        board.strands = snap.strands;
        board.weights = snap.weights;
        let want = board.weights.len().max(snap.jou_su as usize);
        board.weights.resize(want, 0);
        board.discarded = snap.discarded.into_iter().filter(|k| board.knows(k) && !snap.used.contains(k)).collect();
        // 積み条数は入れ直してもらうので、使用済みはスロットの外に置く
        board.stack_max = 0;
        board.slots.clear();
        board.restored_used = snap.used.into_iter().filter(|k| board.knows(k)).collect();
        // 紙に載っているコイルは、途中経過が古くても使用済み(正は明細出力)
        for key in output_keys(conn, &board.lot_no, 0)? {
            if board.knows(&key) {
                add_once(&mut board.restored_used, &key);
            }
        }
        self.restored = true;
        self.from_snapshot = true;
        log::info(SESSION, &format!("_restore: 復元 {} 丈数={} 合計={}条 使用済={} 廃棄={}", board.lot_no, board.jou_su,
                                    board.strands.iter().sum::<i64>(), board.restored_used.len(), board.discarded.len()));
        Ok(())
    }

    /// 途中経過から戻した数が、いまの台帳と違えば一言
    pub fn ledger_note(&self) -> String {
        let (Some(board), Some(lot), true) = (&self.board, &self.lot, self.from_snapshot) else { return String::new() };
        let (tate, zen) = (lot.tate_wari, lot.zen_kotei());
        if tate < 1 || zen <= 0 || (board.jou_su == tate && board.zen_kotei == zen) {
            return String::new();
        }
        format!("台帳は丈{tate}・前工程{zen}に変わっています(いまは途中経過の丈{}・前工程{}で戻しています。全クリアで台帳の値になります)。",
                board.jou_su, board.zen_kotei)
    }

    /// 台帳を入れ替えたあと、開いているロットは古いままだと断る文。開いていなければ空
    pub fn stale_note(&self, conn: &Connection) -> String {
        let Some(board) = self.board.as_ref().filter(|b| !b.lot_no.is_empty()) else { return String::new() };
        let how = if load_snapshot(conn, &board.lot_no).is_some() {
            "（途中経過があるので、丈数・前工程実績数は途中経過の値に戻ります。台帳の値にするには「全クリア」してください）。"
        } else {
            "（手で直した前工程実績数は台帳の値に戻ります）。"
        };
        format!("ロット {} は取り込み前の内容のままです。新しい台帳で引き直すには、ロット番号を入れ直してください{how}", board.lot_no)
    }

    /// 途中経過を書く。直近5ロットだけ残す
    pub fn save(&self, conn: &Connection) -> Done<()> {
        let Some(board) = self.board.as_ref().filter(|b| !b.strands.is_empty()) else { return Ok(()) };
        // 修正中の重量はその No のもの。入る前の値を残す
        let weights = if board.editing() { &board.edit_weights_before } else { &board.weights };
        let mut used: Vec<&str> = board.committed_used().into_iter().collect();
        used.sort_by_key(|k| (parse_key(k).unwrap_or((0, 0)), *k));
        transaction(conn, "途中経過の保存", || {
            write(conn, "INSERT INTO 明細スナップショット (ロット番号, 前工程実績数, 丈数, 重量, 条数, 使用済, 廃棄, 更新日時) \
                         VALUES (?, ?, ?, ?, ?, ?, ?, ?) ON CONFLICT(ロット番号) DO UPDATE SET \
                         前工程実績数=excluded.前工程実績数, 丈数=excluded.丈数, 重量=excluded.重量, 条数=excluded.条数, \
                         使用済=excluded.使用済, 廃棄=excluded.廃棄, 更新日時=excluded.更新日時",
                  &[text(&board.lot_no), Value::Int(board.zen_kotei), Value::Int(board.jou_su), Value::Text(join(weights)),
                    Value::Text(join(&board.strands)), Value::Text(join(&used)), Value::Text(join(&board.discarded)), text(&now_db_string())],
                  "途中経過の保存")?;
            write(conn, "DELETE FROM 明細スナップショット WHERE ロット番号 NOT IN (SELECT ロット番号 FROM 明細スナップショット \
                         ORDER BY 更新日時 DESC, ロット番号 DESC LIMIT ?)", &[Value::Int(SNAPSHOT_KEEP)], "古い途中経過の整理").map(drop)
        })
    }

    /// そのロットで積み上げを始めたか。始めたら、条番号の配り直しにつながる数は変えさせない
    pub fn started(&self, conn: &Connection) -> Done<bool> {
        let Some(board) = &self.board else { return Ok(false) };
        Ok(board.slots.iter().any(Option::is_some) || !board.restored_used.is_empty()
            || (!board.lot_no.is_empty() && !list_outputs(conn, &board.lot_no)?.is_empty()))
    }

    /// 出力済みの1枚を積み直しに入る
    pub fn begin_edit(&mut self, conn: &Connection, no: i64) -> Done<()> {
        let board = self.board.as_mut().expect("盤面");
        let Some(found) = find_output(conn, &board.lot_no, no) else {
            return Ok(refused("no_output", format!("No{no}の出力はありません。"))?);
        };
        if board.strands.is_empty() {
            refused("no_output", "条番号が表示されていません。先に「条番号表示」を押してください。")?;
        }
        board.begin_edit(no, &found.slip.keys, &found.weights)?;
        // ほかの No のコイルは使用済みのまま
        for key in output_keys(conn, &board.lot_no, no)? {
            if board.knows(&key) && !board.slots.contains(&Some(key.clone())) {
                add_once(&mut board.restored_used, &key);
            }
        }
        Ok(())
    }

    /// 明細を1枚出す。修正中なら、その No を積み直した並びで出し直す。盤面は変えない
    pub fn output(&self, conn: &Connection, who: &Who, confirm: bool) -> Done<Written> {
        let board = self.board.as_ref().expect("盤面");
        if board.editing() { self.output_edit(conn, board, who, confirm) } else { self.output_new(conn, board, who, confirm) }
    }

    fn output_new(&self, conn: &Connection, board: &Board, who: &Who, confirm: bool) -> Done<Written> {
        let keys = sheet_keys(board)?;
        let dup = duplicates(conn, &board.lot_no, &keys)?;
        if !dup.is_empty() && !confirm {
            return Ok(Written::Ask { kind: "duplicate", message: "以下の副番はすでに出力済みです。このまま出力しますか？".into(), detail: dup });
        }
        let no = transaction(conn, "明細の出力", || {
            let no = next_seq(conn)?;
            let id = record_output(conn, self, who, no, &keys, ("", ""))?;
            write(conn, "INSERT INTO 明細出力 (ロット番号, No, 副番の並び, 重量, 出力日時, 履歴ID) VALUES (?, ?, ?, ?, ?, ?)",
                  &[text(&board.lot_no), Value::Int(no), Value::Text(join(&keys)), Value::Text(join(&board.weights)), text(&now_db_string()), text(&id)],
                  "明細の出力")?;
            register(conn, &board.lot_no, &keys)?;
            set_printed(conn, false)?;
            Ok(no)
        })?;
        log::info(SERVICE, &format!("output: {}-No{no} を出力しました ({}行)", board.lot_no, keys.len()));
        Ok(Written::Done { no, message: format!("出力しました。No{no}を確認してください。") })
    }

    fn output_edit(&self, conn: &Connection, board: &Board, who: &Who, confirm: bool) -> Done<Written> {
        let (lot, no) = (&board.lot_no, board.edit_no);
        let Some(old) = find_output(conn, lot, no) else {
            return Ok(refused("no_output", format!("No{no}の出力はもうありません。修正をやめてください。"))?);
        };
        let keys = sheet_keys(board)?;
        let others = output_keys(conn, lot, no)?;
        let clash: Vec<String> = keys.iter().filter(|k| others.contains(*k)).cloned().collect();
        if !clash.is_empty() {
            refused("used_elsewhere", format!("ほかのNoで使っているコイルは積めません: {}", clash.join("、")))?;
        }
        let before = &old.slip.keys;
        let only = |a: &[String], b: &[String]| a.iter().filter(|k| !b.contains(k)).cloned().collect::<Vec<_>>();
        let (removed, added) = (only(before, &keys), only(&keys, before));
        if !confirm {
            let mut detail = vec![format!("前: {}", before.join(" ")), format!("後: {}", keys.join(" "))];
            if !removed.is_empty() {
                detail.push(format!("外すコイル: {}", removed.join("、")));
            }
            if !added.is_empty() {
                detail.push(format!("加えるコイル: {}", added.join("、")));
            }
            return Ok(Written::Ask { kind: "edit", detail, message: format!(
                "No{no}を積み直した並びで出し直します。前の No{no} の紙は使えなくなります(刷り直してください)。よろしいですか？") });
        }
        transaction(conn, "出力済みの修正", || {
            mark_state(conn, std::slice::from_ref(&old.history_id), REPLACED)?;
            let hand = (old.slip.hand_size.as_str(), old.slip.hand_lotno.as_str());
            let id = record_output(conn, self, who, no, &keys, hand)?;
            // 行は作り直す(`管理番号` が変わり、古い紙面からの書き足しを断れる)
            write(conn, "DELETE FROM 明細出力 WHERE ロット番号 = ? AND No = ?", &[text(lot), Value::Int(no)], "出力済みの修正")?;
            write(conn, "INSERT INTO 明細出力 (ロット番号, No, 副番の並び, 重量, 出力日時, 履歴ID, 手入力サイズ, 手入力ロット番号) \
                         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                  &[text(lot), Value::Int(no), Value::Text(join(&keys)), Value::Text(join(&board.weights)), text(&now_db_string()), text(&id),
                    text(hand.0), text(hand.1)], "出力済みの修正")?;
            for key in removed.iter().filter(|k| !others.contains(*k)) {
                write(conn, "DELETE FROM 副番履歴 WHERE 副番キー = ?", &[Value::Text(format!("{lot}-{key}"))], "副番の取り消し")?;
            }
            register(conn, lot, &keys)?;
            set_printed(conn, false)
        })?;
        log::info(SERVICE, &format!("output_edit: {lot}-No{no} を積み直しました ({}行)", keys.len()));
        Ok(Written::Done { no, message: format!("No{no}を修正しました。刷り直してください(印刷)。") })
    }
}

/// 出力の答え
#[derive(Debug, Clone, PartialEq)]
pub enum Written {
    /// 先に確かめる(まだ何も書いていない)
    Ask { kind: &'static str, message: String, detail: Vec<String> },
    Done { no: i64, message: String },
}

/// 紙に載せる並び。埋まっていない・多すぎるなら断る
fn sheet_keys(board: &Board) -> Result<Vec<String>, Refused> {
    if !board.is_complete() {
        return refused("incomplete", "積み上げが埋まっていません。");
    }
    let keys = board.stacked_keys();
    if keys.len() > SHEET_ROWS {
        return refused("too_many", format!("1枚に載るのは{SHEET_ROWS}行までです（いま{}行）。", keys.len()));
    }
    Ok(keys)
}

/// 前ロットを片付ける(出力・副番・連番・途中経過を、まとめて)
pub fn close_lot(conn: &Connection, lot: &str) -> Done<()> {
    transaction(conn, "前ロットの片付け", || {
        let n = write(conn, "DELETE FROM 明細出力 WHERE ロット番号 = ?", &[text(lot)], "前ロットの出力の削除")?;
        log::info(SERVICE, &format!("delete_lot_outputs: {lot} の出力を{n}件消しました"));
        write(conn, "DELETE FROM 副番履歴", &[], "副番履歴のクリア")?;
        set_state(conn, "印刷済", Value::Int(1))?;
        log::info(REPO, "clear_fuban: 副番履歴をクリアしました");
        set_state(conn, "現在連番", Value::Int(0))?;
        log::info(REPO, "reset_seq: 連番をリセットしました");
        write(conn, "DELETE FROM 明細スナップショット WHERE ロット番号 = ?", &[text(lot)], "途中経過の削除").map(drop)
    })?;
    log::info(SESSION, &format!("close_lot: {lot} を片付けました"));
    Ok(())
}

/// 全クリア: 紙の履歴に「取り消し」の印を付けて、ロットを片付ける。戻り値は取り消した枚数
pub fn clear_all(conn: &Connection, lot: &str) -> Done<i64> {
    transaction(conn, "全クリア", || {
        let ids: Vec<String> = list_outputs(conn, lot)?.into_iter().map(|o| o.history_id).collect();
        let n = mark_state(conn, &ids, CANCELLED)?;
        close_lot(conn, lot)?;
        Ok(n)
    })
}

/// 重量欄を読む。空・小数・0 は断る(違う数を紙に書かない)
pub fn read_weights(values: &[J], jou_su: i64) -> Result<Vec<i64>, Refused> {
    (0..jou_su.max(0) as usize).map(|i| {
        let raw = values.get(i).filter(|v| !v.is_null()).map_or(String::new(), pyjson::py_str);
        let narrow: String = raw.nfkc().collect();
        let t = strip(&narrow);
        let jou = i + 1;
        if t.is_empty() {
            return refused("no_weight", format!("丈{jou}の重量が未入力です。"));
        }
        let (whole, zeros) = t.split_once('.').unwrap_or((t, ""));
        let number = whole.parse::<i64>().ok().filter(|_| whole.bytes().all(|b| b.is_ascii_digit()) && zeros.bytes().all(|b| b == b'0'));
        match number {
            None => refused("no_weight", format!("丈{jou}の重量は整数(数字だけ)で入力してください: {t}")),
            Some(n) if n <= 0 => refused("no_weight", format!("丈{jou}の重量が0です。")),
            Some(n) => Ok(n),
        }
    }).collect()
}

// ------------------------------------------------------------------ 紙面
/// 紙面の書き足しを覚える(`<管理番号>.size` / `.lotno`)。1枚でも書けなければ1枚も書かない。
/// 断りは (HTTP の番号, 文)
pub fn save_hand_edits(conn: &Connection, lot: &str, edits: Option<&J>) -> Done<Result<usize, (u16, String)>> {
    let Some(edits) = edits.and_then(J::as_object) else { return Ok(Err((400, "書き足した内容が読めませんでした。".into()))) };
    type Fields = Vec<(&'static str, String)>;
    let mut per_row: Vec<(i64, Fields)> = vec![];
    for (name, raw) in edits {
        let (row_text, field) = name.split_once('.').unwrap_or((name, ""));
        let known = match field {
            "size" => Some(("手入力サイズ", "サイズ")),
            "lotno" => Some(("手入力ロット番号", "LOTNO")),
            _ => None,
        };
        let id = row_text.chars().all(|c| digit(c).is_some()).then(|| py_int(row_text)).flatten();
        let (Some((column, label)), Some(id)) = (known, id) else { return Ok(Err((400, format!("知らない欄です: {name}")))) };
        let value = sanitize_for_db(&if raw.is_null() { String::new() } else { pyjson::py_str(raw) });
        let len = value.chars().count();
        if len > HAND_MAX {
            return Ok(Err((400, format!("{label}は{HAND_MAX}文字までです(いま{len}文字)。長いと紙の上で切れて刷られます。"))));
        }
        let at = per_row.iter().position(|r| r.0 == id).unwrap_or_else(|| {
            per_row.push((id, vec![]));
            per_row.len() - 1
        });
        match per_row[at].1.iter_mut().find(|f| f.0 == column) {
            Some(f) => f.1 = value,
            None => per_row[at].1.push((column, value)),
        }
    }
    let gone = "gone";
    let done = transaction(conn, "紙面の書き足し", || {
        for (id, fields) in &per_row {
            let sets: Vec<String> = fields.iter().map(|f| format!("\"{}\" = ?", f.0)).collect();
            let params: Vec<Value> = fields.iter().map(|f| text(&f.1)).chain([Value::Int(*id), text(lot)]).collect();
            let sql = format!("UPDATE 明細出力 SET {} WHERE 管理番号 = ? AND ロット番号 = ?", sets.join(", "));
            if write(conn, &sql, &params, "紙面の書き足し")? != 1 {
                refused(gone, "この明細は作り直されたか、もうありません。紙面を開き直してください。")?;
            }
            let sql = "SELECT 履歴ID, 手入力サイズ, 手入力ロット番号 FROM 明細出力 WHERE 管理番号 = ?";
            if let Some(r) = rows_strict(conn, sql, &[Value::Int(*id)], "紙面の書き足し")?.first() {
                touch(conn, &[r.get("履歴ID").text_or_empty()], "手入力サイズ = ?, 手入力ロット番号 = ?",
                      &[r.get("手入力サイズ").clone(), r.get("手入力ロット番号").clone()], "明細の履歴(書き足し)")?;
            }
        }
        Ok(())
    });
    match done {
        Err(Stop::Refused(r)) if r.reason == gone => return Ok(Err((409, r.message))),
        other => other?,
    }
    log::info(SERVICE, &format!("save_hand_edits: {lot} {}枚", per_row.len()));
    Ok(Ok(per_row.len()))
}

/// 開いたままの紙面が、まだそのまま刷ってよいか。`items` は紙面の身元(`<管理番号>:<履歴ID>`)
pub fn check_slips(conn: &Connection, items: &[&str]) -> Done<J> {
    let get = |sql: &str, key: Value| rows_strict(conn, sql, &[key], "meisai_service.check_slips").map(|r| r.into_iter().next());
    let mut gone: Vec<(String, String)> = vec![];
    for item in items {
        let (row_text, id) = strip(item).split_once(':').unwrap_or((strip(item), ""));
        if row_text.is_empty() || !row_text.chars().all(|c| digit(c).is_some()) {
            continue;
        }
        let now = match py_int(row_text) {
            Some(n) => get("SELECT 履歴ID FROM 明細出力 WHERE 管理番号 = ?", Value::Int(n))?,
            None => None,
        };
        if now.is_some_and(|r| id.is_empty() || r.get("履歴ID").text_or_empty() == id) {
            continue;
        }
        let past = if id.is_empty() { None } else { get("SELECT ロット番号, No, 状態 FROM 明細履歴 WHERE 送信ID = ?", text(id))? };
        gone.push(past.map_or_else(Default::default, |r| {
            (format!("{}-No{}", r.get("ロット番号").py_str(), r.get("No").py_str()), r.get("状態").text_or_empty())
        }));
    }
    if gone.is_empty() {
        return Ok(json!({"valid": true, "title": "", "detail": ""}));
    }
    let names: Vec<&str> = gone.iter().map(|g| g.0.as_str()).filter(|n| !n.is_empty()).collect();
    let names = if names.is_empty() { "この紙".into() } else { names.join("・") };
    let all = |state: &str| gone.iter().all(|g| g.1 == state);
    let (title, detail) = if all(REPLACED) {
        ("この紙は作り直されました。開き直してください",
         "は「出力済み修正」で積み直されました。この画面は前の中身なので刷れません。出力済みの一覧から選んで「印刷」で開き直してください。")
    } else if all(CANCELLED) {
        ("この紙は取り消されました", "は「全クリア」で取り消されました。この紙は刷りません。")
    } else {
        ("この紙は作り直されました(または取り消されました)。開き直してください",
         "は作り直し・取り消し・ロットの切り替えで、もうありません。この画面は前の中身なので刷れません。")
    };
    log::info(SERVICE, &format!("check_slips: 古い紙面を止めました ({names})"));
    Ok(json!({"valid": false, "title": title, "detail": format!("{names} {detail}")}))
}
