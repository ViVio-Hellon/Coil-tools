//! 資材重量の表1枚(元: `repositories/material_repo.py` の `MaterialTable`)。読み方(SQLite・Access・CSV)は ペ1

use serde_json::json;
use sha2::{Digest, Sha256};

use crate::pynum::Value;

pub const MAT_PIN: &str = "テスラピン";
pub const MAT_SUT: &str = "ストレッチフィルム";
pub const MAT_ESA: &str = "エサフォーム";
pub const MAT_POR: &str = "ポリシート";
pub const MAT_PET: &str = "PETバンド";
pub const MAT_PAR: &str = "樹脂パレット";
pub const MAT_DRY: &str = "EX-DRY";
pub const MAT_HB: &str = "ハードボード";
pub const MAT_HB_OCT: &str = "八角ハードボード";
pub const MAT_HB590: &str = "HB590*2000";
pub const MAT_HB530: &str = "HB530*2000";

pub const FLD_KANRI: &str = "管理番号";
pub const FLD_NAME: &str = "梱包資材名";
pub const FLD_MASS: &str = "単位質量";
pub const FLD_COEF: &str = "係数";

/// チップボールの選択 → 資材名
pub fn tip_material(tip: &str) -> Option<&'static str> {
    match tip {
        "TIP1000" => Some("チップボール1000ф"),
        "TIP950" => Some("チップボール950ф"),
        "TIP820" => Some("チップボール820ф"),
        _ => None,
    }
}

fn plain(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(v) => v.py_str(),
    }
}

/// `資材重量` の表1枚
#[derive(Clone, Debug, Default)]
pub struct MaterialTable {
    pub fields: Vec<String>,
    pub records: Vec<Vec<Value>>,
    pub source: String,
    /// 資材名 → (単位質量, 係数)。マスタの文字のまま・表の順。同じ名前は最初の行
    units: Vec<(String, String, String)>,
}

impl MaterialTable {
    pub fn new(fields: Vec<String>, records: Vec<Vec<Value>>, source: &str) -> Self {
        let mut t = Self { fields, records, source: source.into(), units: vec![] };
        if let Some(name) = t.index(FLD_NAME) {
            let (mass, coef) = (t.index(FLD_MASS), t.index(FLD_COEF));
            let mut seen = std::collections::HashSet::new();
            for row in &t.records {
                let Some(cell) = row.get(name) else { continue };
                let key = plain(Some(cell));
                if seen.insert(key.clone()) {
                    t.units.push((key, plain(mass.and_then(|i| row.get(i))), plain(coef.and_then(|i| row.get(i)))));
                }
            }
        }
        t
    }

    pub fn index(&self, field: &str) -> Option<usize> {
        self.fields.iter().position(|f| f == field)
    }

    /// (単位質量, 係数)。無ければ ("", "")(計算では 0 になる)
    pub fn unit_of(&self, name: &str) -> (&str, &str) {
        self.units.iter().find(|u| u.0 == name).map_or(("", ""), |u| (&u.1, &u.2))
    }

    pub fn units(&self) -> &[(String, String, String)] {
        &self.units
    }

    /// 画面の一覧(資材名・単位質量)。同じ名前の行も全部
    pub fn as_rows(&self) -> Vec<(String, String)> {
        let (name, mass) = (self.index(FLD_NAME), self.index(FLD_MASS));
        self.records.iter().map(|r| (plain(name.and_then(|i| r.get(i))), plain(mass.and_then(|i| r.get(i))))).collect()
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty() || self.fields.is_empty()
    }

    /// 計算に使う中身の指紋。計算のあとに資材重量が変わったかを見る
    pub fn content_hash(&self) -> String {
        let mut rows: Vec<_> = self.units.iter().collect();
        rows.sort();
        let list: Vec<_> = rows.iter().map(|(n, m, c)| json!([n, [m, c]])).collect();
        let sum = Sha256::digest(crate::pyjson::dumps(&json!(list)).as_bytes());
        sum[..8].iter().map(|b| format!("{b:02x}")).collect()
    }
}
