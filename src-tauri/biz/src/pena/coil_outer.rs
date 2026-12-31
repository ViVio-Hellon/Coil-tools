//! コイル外径から、近いチップボールを選ぶ(ペ3。元: `services/coil_outer.py`)。外径 = 内径 + 2 × 肉厚

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use super::{tip_diameter, TIP_DIAMETER};
use crate::data_sync::{same_file, Sources};
use crate::log;
use crate::lot_lookup::{self, Lookup};
use crate::ls4_source::{choose_table, is_results_name, missing_required, outer_diameter, pick_rows, COL_INNER, COL_LOT, COL_THICK};
use crate::pynum::{format_g, strip, Value};
use crate::source_copy::{file_name, Stamp};
use crate::source_db::{file_stamp, find_named, read_table, table_columns, table_names};
use crate::sqlite_toolkit::Row;

const LOG: &str = "modules.packing_pena_label.app.services.coil_outer";

/// 資材計算の仕掛パス(フォルダ, ファイル名)。第1パスと、あれば第2パス。設定の持ち主は資材計算
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Results {
    pub first: (PathBuf, String),
    pub second: Option<(PathBuf, String)>,
    /// 探した結果を覚える間(届かない共有を、重量反映のたびに探して待たせない)
    pub keep: Duration,
}
pub const KEEP: Duration = Duration::from_secs(60);
static FOUND: Mutex<Option<(Instant, Results, Vec<PathBuf>)>> = Mutex::new(None);

impl Results {
    /// 実績の形式を読む設定か(名前が LS4LOT 以外)
    fn wanted(&self) -> bool {
        self.places().next().is_some()
    }
    fn places(&self) -> impl Iterator<Item = &(PathBuf, String)> {
        std::iter::once(&self.first).chain(&self.second).filter(|(_, name)| is_results_name(name))
    }
    fn files(&self) -> Vec<PathBuf> {
        let held = || FOUND.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, _, files)) = held().as_ref().filter(|(at, of, _)| at.elapsed() < self.keep && of == self) {
            return files.clone();
        }
        let mut out: Vec<PathBuf> = vec![];
        for path in self.places().filter_map(|(dir, name)| find_named(dir, name)) {
            if !out.iter().any(|p| same_file(p, &path)) {
                out.push(path);
            }
        }
        *held() = Some((Instant::now(), self.clone(), out.clone()));
        out
    }
}

type ByLot = HashMap<String, Row>;
static CACHE: LazyLock<Mutex<HashMap<PathBuf, (Stamp, ByLot)>>> = LazyLock::new(Mutex::default);

/// 実績の形式のファイルの、ロットごとのいちばん新しい行
pub fn read_results(path: &Path) -> Result<ByLot, String> {
    let names = table_names(path)?;
    let tables = names.into_iter().map(|t| table_columns(path, &t).map(|c| (t, c))).collect::<Result<Vec<_>, _>>()?;
    let Some(picked) = choose_table(&tables, "仕掛") else {
        let best = tables.iter().find(|t| t.0 == "仕掛" && !t.1.is_empty()).or(tables.first()).map_or(&[][..], |t| &t.1);
        return Err(format!("{} に実績の形式の列がありません: {}", file_name(path), missing_required(best).join(", ")));
    };
    let rows = read_table(path, picked)?;
    Ok(pick_rows(&rows, None).into_iter().map(|r| (strip(&r.get(COL_LOT).text_or_empty()).to_string(), r.clone())).collect())
}

fn row_of(path: &Path, lot: &str) -> Result<Option<Row>, String> {
    let cache = || CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let stamp = file_stamp(path).ok_or_else(|| format!("ファイルが見つかりません: {}", path.display()))?;
    if let Some((_, rows)) = cache().get(path).filter(|(s, _)| *s == stamp) {
        return Ok(rows.get(lot).cloned());
    }
    let rows = read_results(path)?;
    let hit = rows.get(lot).cloned();
    cache().insert(path.into(), (stamp, rows));
    Ok(hit)
}

pub struct Outer {
    pub outer: f64,
    pub inner: Value,
    pub thick: Value,
}

/// そのロットのコイル外径。先に梱包明細が読む仕掛、出せなければ資材計算の設定(実績の形式)
pub fn lookup(src: &Sources, results: &Results, lot: &str) -> Result<Outer, String> {
    let first: Lookup = lot_lookup::lookup(src, lot, true);
    if let Some(outer) = first.outer {
        return Ok(Outer { outer, inner: first.inner, thick: first.thick });
    }
    if !results.wanted() {
        let said = if first.reason.is_empty() { first.notes.join("・") } else { first.reason };
        return Err(if said.is_empty() { "外径を出せません".into() } else { said });
    }
    let files = results.files();
    if files.is_empty() {
        return Err("仕掛ファイル(実績の形式)が見つかりません".into());
    }
    let (mut reasons, mut empty) = (vec![], false);
    for path in &files {
        match row_of(path, lot) {
            Err(why) => {
                log::warn(LOG, &format!("仕掛ファイルを読めません: {}: {why}", path.display()));
                reasons.push(format!("{} を読めません({why})", file_name(path)));
            }
            Ok(None) => {}
            Ok(Some(row)) => match outer_diameter(&row) {
                Some(outer) => return Ok(Outer { outer, inner: row.get(COL_INNER).clone(), thick: row.get(COL_THICK).clone() }),
                None => empty = true,   // 第2パスの同じロットも探す
            },
        }
    }
    Err(if empty {
        format!("ロット {lot} の内径・肉厚が入っていません{}", if files.len() > 1 { "(第2パスにもありません)" } else { "" })
    } else if reasons.is_empty() {
        format!("仕掛ファイルにロット {lot} がありません")
    } else {
        reasons.join("・")
    })
}

/// コイル外径にいちばん近いチップボール(同じ近さなら大きいほう)
pub fn nearest_tip(outer: f64) -> &'static str {
    let far = |d: i64| (d as f64 - outer).abs();
    TIP_DIAMETER.iter().min_by(|a, b| far(a.1).total_cmp(&far(b.1)).then(b.1.cmp(&a.1))).map_or("", |t| t.0)
}
pub fn tip_label(tip: &str) -> String {
    tip.replace("TIP", "チップボール ")
}

/// ロット番号から近いチップボールを選ぶ。(選んだもの(変えないなら None), 知らせる文)
pub fn choose(src: &Sources, results: &Results, lot: &str, current: &str) -> (Option<&'static str>, String) {
    let lot = strip(lot);
    if lot.is_empty() {
        return (None, String::new());
    }
    let now = if tip_diameter(current).is_some() { tip_label(current) } else { "未選択".into() };
    let hit = match lookup(src, results, lot) {
        Ok(hit) => hit,
        Err(why) => return (None, format!("チップボールは自動で選んでいません({why})。いまの選択: {now}")),
    };
    let tip = nearest_tip(hit.outer);
    let basis = format!("コイル外径 {}mm(内径 {} + 2 × 肉厚 {}) → いちばん近いのは {}(外径 {}mm として計算)", format_g(hit.outer, 6),
                        hit.inner.py_str(), hit.thick.py_str(), tip_label(tip), tip_diameter(tip).map_or(0, |d| d.0));
    if tip == current {
        return (None, format!("{basis}。選んであるとおりです"));
    }
    (Some(tip), format!("{basis}。{}を選びました(前: {now})。違うときは選び直してください", tip_label(tip)))
}
