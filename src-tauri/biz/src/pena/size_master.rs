//! サイズ構成(元: `services/size_master.py`)。
//!
//! 台紙番号(obIdx)は奇数 = 丈1・偶数 = 丈2。1〜14 は同梱、15〜 はあとから足したサイズ(共有マスタの表)。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::SystemTime;

use regex::Regex;
use serde_json::{json, Value as J};

use super::{py_float_of, size_extra::ExtraSize};
use crate::pyjson::py_str;
use crate::pynum::strip;
use crate::vba_compat::val;

const LOG: &str = "modules.packing_pena_label.app.services.size_master";
/// サイズ名と丈のつなぎ(半角・全角の空白)
const SHEET_NAME_JOINER: &str = " \u{3000}丈";

pub const LABEL_BASE_ROWS: [i64; 16] = [8, 18, 28, 38, 48, 57, 66, 75, 97, 106, 115, 124, 133, 142, 151, 160];
pub const OFS_BC_KATA: i64 = -1;
pub const OFS_COIL: i64 = 0;
pub const OFS_KATABAN: i64 = 1;
pub const OFS_WEIGHT: i64 = 2;
pub const OFS_BC_KEN: i64 = 3;

/// ラベル1枚の列
pub struct Columns {
    pub coil: i64,
    pub kataban: i64,
    pub weight: i64,
    pub bc_kata: i64,
    pub bc_ken: i64,
}
pub const LEFT: Columns = Columns { coil: 7, kataban: 4, weight: 4, bc_kata: 9, bc_ken: 2 };
pub const RIGHT: Columns = Columns { coil: 39, kataban: 36, weight: 36, bc_kata: 41, bc_ken: 34 };

pub const HDR_ROW1: i64 = 3;
pub const HDR_ROW2: i64 = 92;
pub const HDR_KEN_COL: i64 = 22;
pub const HDR_WT_COL: i64 = 37;
pub const COL_COILH: i64 = 43;
pub const COL_TA: i64 = 48;
pub const COL_NW: i64 = 53;
pub const COL_GW: i64 = 59;

/// 「丈1・丈2 同時」の番号 → 台紙番号の組
pub const CB_TO_PAIR: [(i64, (i64, i64)); 6] = [(1, (7, 8)), (2, (9, 10)), (3, (1, 2)), (4, (3, 4)), (5, (5, 6)), (6, (11, 12))];
pub const NAMED_CB_KEY: &str = "ck_08_53";
pub const NAMED_CB_PAIR: (i64, i64) = (13, 14);
/// この巾のサイズは、選んだときに本数・NW・GW・高さを消す
const CLEAR_ON_SELECT_WIDTH_MM: f64 = 53.5;
/// 足したサイズの台紙番号と「同時」の番号の始まり
pub const FIRST_EXTRA_OB: i64 = 15;
const EXTRA_CB_BASE: i64 = 100;

/// サイズ名の書き方をそろえる(`1.0mm×73mm` → `1.0mm×73.0mm`)。桁は削らない
pub fn normalize_size_name(name: &str) -> String {
    static NUM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d+(?:\.\d+)?)mm").unwrap());
    NUM.replace_all(name, |c: &regex::Captures| format!("{}{}mm", &c[1], if c[1].contains('.') { "" } else { ".0" })).into_owned()
}

/// 丈1か丈2か
pub fn take_of(ob_idx: i64) -> i64 {
    if ob_idx.rem_euclid(2) == 1 { 1 } else { 2 }
}

/// 足したサイズの「同時」の番号
pub fn extra_cb_index(ob1: i64) -> i64 {
    EXTRA_CB_BASE + (ob1 + 1).div_euclid(2)
}

/// 選んでいるのが足したサイズか
pub fn is_extra_selection(cb_key: &str, ob_idx: i64) -> bool {
    ob_idx >= FIRST_EXTRA_OB
        || cb_key.strip_prefix("CheckBox").filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            .is_some_and(|n| n.parse::<i64>().map_or(true, |n| n >= EXTRA_CB_BASE))
}

/// 台紙1枚ぶんのサイズ
#[derive(Clone, Debug, PartialEq)]
pub struct SizeConfig {
    pub ob_idx: i64,
    pub base_name: String,
    pub kataban: String,
    pub symbol: String,
    pub data_row: i64,
    pub extra_row: i64,
    pub width_mm: f64,
    pub cb_key: String,
    pub ob_key: String,
    /// 印刷の見出しに出す文字
    pub size_cell_label: String,
}

impl SizeConfig {
    pub fn take_type(&self) -> i64 {
        take_of(self.ob_idx)
    }

    pub fn clears_coil_on_select(&self) -> bool {
        (self.width_mm - CLEAR_ON_SELECT_WIDTH_MM).abs() < 1e-6
    }

    pub fn sheet_name(&self) -> String {
        label_of(&self.base_name, self.ob_idx)
    }

    pub fn to_json(&self) -> J {
        json!({
            "obIdx": self.ob_idx, "baseName": self.base_name, "kataban": self.kataban, "symbol": self.symbol,
            "dataRow": self.data_row, "extraRow": self.extra_row, "widthMm": self.width_mm, "cbKey": self.cb_key,
            "obKey": self.ob_key, "takeType": self.take_type(), "sheetName": self.sheet_name(),
            "sizeCellLabel": self.size_cell_label,
        })
    }
}

fn label_of(base: &str, ob: i64) -> String {
    format!("{base}{SHEET_NAME_JOINER}{}", take_of(ob))
}

/// (丈1の台紙番号, サイズ名, 型番, 記号, データ行, 追加行, 巾, 同時の名前)。JSON が無いとき
const BUILTIN: [(i64, &str, &str, &str, i64, i64, f64, &str); 7] = [
    (1, "1.0mm×73mm", "BJB7604000QR", "c", 3, 0, 73.0, "CheckBox3"),
    (3, "0.6mm×82.5mm", "BJB7604200QR", "e", 3, 0, 82.5, "CheckBox4"),
    (5, "1.0mm×53.5mm", "BJB7606500QR", "d", 3, 92, 53.5, "CheckBox5"),
    (7, "1.0mm×40.0mm", "BJB7604300QR", "b", 3, 92, 40.0, "CheckBox1"),
    (9, "1.0mm×33.0mm", "BJB7603900QR", "a", 3, 92, 33.0, "CheckBox2"),
    (11, "1.0mm×63.0mm", "BJB7605900QR", "f", 92, 0, 63.0, "CheckBox6"),
    (13, "0.8mm×53.5mm", "BJB7610400QR", "g", 3, 92, 53.5, NAMED_CB_KEY),
];

fn ob_key(ob: i64) -> String {
    match ob {
        13 => "lblSpec_08_53_1".into(),
        14 => "lblSpec_08_53_2".into(),
        n => format!("OptionButton{n}"),
    }
}

/// ファイルの印。**読む前**に取る
fn stamp(path: &Path) -> Option<(u64, SystemTime)> {
    let m = std::fs::metadata(path).ok()?;
    Some((m.len(), m.modified().ok()?))
}

/// 台紙番号 → (シート名, 型番)
pub type Overlay = BTreeMap<i64, (String, String)>;

/// サイズ構成。JSON(無ければ内蔵)+ 足したサイズ + ラベル台紙一覧の上書き
#[derive(Clone, Debug, Default)]
pub struct SizeMaster {
    by_ob: BTreeMap<i64, SizeConfig>,
    extra_rows: Vec<ExtraSize>,
    extra_obs: BTreeSet<i64>,
    notes: BTreeMap<String, String>,
    /// 上書きの前の (シート名, 型番)。重ねる前に毎回ここへ戻す
    base_labels: Overlay,
    overlay: Overlay,
    json_path: Option<PathBuf>,
    json_stamp: Option<(u64, SystemTime)>,
}

fn int_of(v: &J) -> Option<i64> {
    match v {
        J::Number(n) => n.as_i64().or(n.as_f64().map(|f| f.trunc() as i64)),
        J::String(s) => strip(s).parse().ok(),
        J::Bool(b) => Some(*b as i64),
        _ => None,
    }
}

impl SizeMaster {
    pub fn new(json_path: Option<&Path>) -> Self {
        let path = json_path.filter(|p| !p.as_os_str().is_empty());
        let mut m = Self { json_path: path.map(Into::into), json_stamp: path.and_then(stamp), ..Default::default() };
        if !path.is_some_and(|p| p.exists() && m.load_json(p).is_ok()) {
            m.load_builtin();
        }
        m
    }

    fn put(&mut self, cfg: SizeConfig) {
        self.base_labels.insert(cfg.ob_idx, (cfg.size_cell_label.clone(), cfg.kataban.clone()));
        self.by_ob.insert(cfg.ob_idx, cfg);
    }

    fn load_builtin(&mut self) {
        for (ob1, name, kataban, symbol, data_row, extra_row, width_mm, cb) in BUILTIN {
            let base = normalize_size_name(name);
            for ob in [ob1, ob1 + 1] {
                self.put(SizeConfig {
                    ob_idx: ob, base_name: base.clone(), kataban: kataban.into(), symbol: symbol.into(), data_row, extra_row,
                    width_mm, cb_key: cb.into(), ob_key: ob_key(ob), size_cell_label: label_of(&base, ob),
                });
            }
        }
    }

    fn load_json(&mut self, path: &Path) -> Result<(), String> {
        let text = std::fs::read_to_string(path).map_err(|e| crate::pyos::os_error(&e, path))?;
        let data: J = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        let bad = |what: &str| format!("{what} を読めません");
        for row in data["sizes"].as_array().ok_or(bad("sizes"))? {
            let get = |k: &str| row.get(k).ok_or(bad(k));
            let int = |k: &str| get(k).and_then(|v| int_of(v).ok_or(bad(k)));
            let base = normalize_size_name(&py_str(get("baseName")?));
            for ob in get("obIdx")?.as_array().ok_or(bad("obIdx"))? {
                let ob = ob.as_i64().ok_or(bad("obIdx"))?;
                let label = row.get("sizeCellLabel").and_then(|l| l.get(ob.to_string())).map(py_str);
                self.put(SizeConfig {
                    ob_idx: ob, base_name: base.clone(), kataban: py_str(get("kataban")?), symbol: py_str(get("symbol")?),
                    data_row: int("dataRow")?, extra_row: int("extraRow")?,
                    width_mm: py_float_of(get("widthMm")?).ok_or(bad("widthMm"))?, cb_key: py_str(get("cbKey")?),
                    ob_key: ob_key(ob), size_cell_label: label.unwrap_or_else(|| label_of(&base, ob)),
                });
            }
        }
        if self.by_ob.is_empty() { Err("size_master.json にサイズ定義がありません".into()) } else { Ok(()) }
    }

    /// 足したサイズを入れ替える。同梱にある番号・寸法は足さない。足した数を返す
    pub fn apply_extra(&mut self, rows: Vec<ExtraSize>) -> usize {
        for ob in std::mem::take(&mut self.extra_obs) {
            self.by_ob.remove(&ob);
        }
        let mut names: BTreeSet<String> = self.by_ob.values().map(|c| c.base_name.clone()).collect();
        let mut n = 0;
        for r in &rows {
            let base = normalize_size_name(&r.base_name);
            if self.by_ob.contains_key(&r.ob_idx) || self.by_ob.contains_key(&(r.ob_idx + 1)) || names.contains(&base) {
                continue;
            }
            for ob in [r.ob_idx, r.ob_idx + 1] {
                self.put(SizeConfig {
                    ob_idx: ob, base_name: base.clone(), kataban: r.kataban.clone(), symbol: r.symbol.clone(),
                    data_row: 3, extra_row: 92, width_mm: r.width_mm, cb_key: format!("CheckBox{}", extra_cb_index(r.ob_idx)),
                    ob_key: format!("OptionButton{ob}"), size_cell_label: label_of(&base, ob),
                });
                self.extra_obs.insert(ob);
            }
            self.notes.insert(base.clone(), r.note.clone());
            names.insert(base);
            n += 1;
        }
        self.extra_rows = rows;
        if !self.overlay.is_empty() {
            self.apply_label_overlay(self.overlay.clone());
        }
        n
    }
    pub fn extra_rows(&self) -> &[ExtraSize] {
        &self.extra_rows
    }

    pub fn is_extra(&self, ob: i64) -> bool {
        self.extra_obs.contains(&ob)
    }

    /// 足したサイズの備考
    pub fn note_of(&self, base_name: &str) -> &str {
        self.notes.get(base_name).map_or("", String::as_str)
    }

    /// ラベル台紙一覧でシート名・型番を上書きする。空の欄は上書きしない。変えた数を返す
    pub fn apply_label_overlay(&mut self, rows: Overlay) -> usize {
        self.overlay = rows;
        for (ob, cfg) in &mut self.by_ob {
            if let Some(base) = self.base_labels.get(ob) {
                (cfg.size_cell_label, cfg.kataban) = base.clone();
            }
        }
        let mut n = 0;
        for (ob, (sheet, kataban)) in &self.overlay {
            let Some(cfg) = self.by_ob.get_mut(ob) else { continue };
            let mut changed = false;
            for (new, at) in [(strip(sheet), &mut cfg.size_cell_label), (strip(kataban), &mut cfg.kataban)] {
                if !new.is_empty() && new != at {
                    *at = new.into();
                    changed = true;
                }
            }
            n += changed as usize;
        }
        if n > 0 {
            crate::log::info(LOG, &format!("ラベル台紙一覧で {n} 件を上書きしました"));
        }
        n
    }

    /// 読み直す。読めなければ**いまの内容のまま** false
    pub fn reload(&mut self, json_path: Option<&Path>) -> bool {
        let path = json_path.filter(|p| !p.as_os_str().is_empty()).map(PathBuf::from);
        self.json_stamp = path.as_deref().and_then(stamp);
        self.json_path = path.clone();
        let mut new = Self {
            json_path: path.clone(), json_stamp: self.json_stamp, notes: self.notes.clone(), overlay: self.overlay.clone(), ..Default::default()
        };
        let loaded = match &path {
            None => {
                new.load_builtin();
                Ok(())
            }
            // 見えないとき、同梱の定義へ黙って戻さない
            Some(p) if !p.exists() => Err(format!("サイズ構成マスタが見えません: {}", p.display())),
            Some(p) => new.load_json(p),
        };
        if let Err(why) = loaded {
            crate::log::warn(LOG, &format!("サイズ構成マスタを読み直せません（従来の内容を維持）: {why}"));
            return false;
        }
        new.apply_extra(std::mem::take(&mut self.extra_rows));
        *self = new;
        true
    }

    /// JSON が外で直されていたら読み直す。読み直したか
    pub fn refresh_if_changed(&mut self) -> bool {
        let Some(path) = self.json_path.clone() else { return false };
        if stamp(&path) == self.json_stamp {
            return false;
        }
        let ok = self.reload(Some(&path));
        if ok {
            crate::log::info(LOG, &format!("size_master.json が直されたので読み直しました: {}", path.display()));
        }
        ok
    }

    pub fn get(&self, ob: i64) -> Option<&SizeConfig> {
        self.by_ob.get(&ob)
    }

    /// 台紙番号の順
    pub fn all(&self) -> impl Iterator<Item = &SizeConfig> {
        self.by_ob.values()
    }

    pub fn display_name(&self, ob: i64) -> &str {
        self.get(ob).map_or("", |c| &c.base_name)
    }

    pub fn sheet_name(&self, ob: i64) -> String {
        self.get(ob).map_or(String::new(), SizeConfig::sheet_name)
    }

    /// 「同時」の番号 → 台紙番号の組。無ければ (0, 0)
    pub fn cb_to_pair(&self, cb: i64) -> (i64, i64) {
        if let Some(p) = CB_TO_PAIR.iter().find(|p| p.0 == cb) {
            return p.1;
        }
        let key = format!("CheckBox{cb}");
        let mut obs = self.by_ob.values().filter(|c| c.cb_key == key).map(|c| c.ob_idx);
        match (obs.next(), obs.next()) {
            (Some(a), Some(b)) => (a, b),
            _ => (0, 0),
        }
    }

    pub fn width_of(&self, ob: i64) -> f64 {
        self.get(ob).map_or(0.0, |c| c.width_mm)
    }

    /// サイズ名の `×` の後ろの数
    pub fn width_from_sheet_name(&self, ob: i64) -> f64 {
        self.get(ob).and_then(|c| c.base_name.split('×').nth(1)).map_or(0.0, |w| val(&w.replace("mm", "").into()))
    }
}
