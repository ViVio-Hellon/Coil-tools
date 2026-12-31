//! ペナラベルの業務の流れ(ペ3。元: `services/workflow.py`)。サイズを選ぶ・重量反映・LOTNO・風袋計算・羅列計算・印刷・その記録

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
use std::time::{Duration, Instant};

use chrono::Local;
use serde_json::{json, Map, Value as J};

use super::all_size::AllSize;
use super::coil_outer::{self, Results};
use super::config::Config;
use super::form::{check_weight_inputs, filter_alnum_upper, normalize_kensa_no, validate_kensa_no, validate_settings, weight_number, Four, FormState};
use super::label_layout::{build_coil_info_cells, build_label_cells, build_label_rows, clear_coil_info_cells, weight_text, CoilInfo};
use super::label_sheet_master::LabelSheetMaster;
use super::list_calc::{build_list, quick_height};
use super::material_repo::MaterialRepo;
use super::material_table::MaterialTable;
use super::size_extra::SizeExtra;
use super::size_master::{self as SM, SizeConfig, SizeMaster};
use super::store::Store;
use super::tare_calc::{block_of, calculate_materials, form_values, parse_label_weight, tare_payload, Pack};
use super::{record, tip_diameter, truthy};
use crate::data_sync::Sources;
use crate::log;
use crate::lot_lookup;
use crate::pyjson::py_str;
use crate::pynum::{digit, strip, Value};
use crate::vba_compat::{fmt, val, ws_roundup};

const LOG: &str = "modules.packing_pena_label.app.services.workflow";

// 状態DB の鍵
const FORM: &str = "form_state";
/// ラベルの本数・高さ・NW・GW を計算したときの入力。クリアで消す
const CALC_INPUTS: &str = "tare_inputs";
/// 風袋計算の結果を出したときの入力。**クリアでは消さない**(結果も残るので)
pub(super) const TARE_INPUTS: &str = "tare_result_inputs";
pub(super) const TARE_MATERIAL: &str = "tare_material";
const LIST: &str = "list_result";
const SNAPSHOT: &str = "material_snapshot";

// 記録の種類
const KIND_CALC: &str = "計算";
/// 印刷の画面を開いて閉じた。**刷った証拠にはならない**
pub(super) const KIND_PRINT: &str = "印刷画面";
pub(super) const KIND_STOPPED: &str = "止めた印刷";
pub(super) const KIND_MATERIAL: &str = "資材重量の変化";
const PRINT_KINDS: [(&str, &str); 7] = [
    ("/labels/print", "小ラベル"), ("/labels/sheet", "ラベル台紙"), ("/tare/print", "風袋計算"), ("/tare", "風袋計算"),
    ("/list/print", "羅列計算"), ("/list", "羅列計算"), ("/all-size/print", "全サイズ"),
];

/// 引けないものは理由(500 にする)
pub type Done = Result<J, String>;
/// ロットを引くファイルの場所(梱包明細・資材計算の設定)
pub type Lots = Box<dyn Fn() -> Result<(Sources, Results), String> + Send + Sync>;

/// `{"ok", "message", "level", …中身}`
pub fn said(ok: bool, message: impl Into<String>, level: &str, data: J) -> J {
    let mut out = json!({"ok": ok, "message": message.into(), "level": level});
    if let (Some(out), J::Object(data)) = (out.as_object_mut(), data) {
        out.extend(data);
    }
    out
}
fn no(message: impl Into<String>) -> Done {
    Ok(said(false, message, "warn", J::Null))
}
fn now() -> String {
    Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}
fn text(v: &J, key: &str) -> String {
    v.get(key).filter(|v| !v.is_null()).map_or(String::new(), py_str)
}
fn n0(v: f64, pattern: &str) -> Result<String, String> {
    Ok(fmt(&Value::Float(v), pattern)?)
}

/// 時間のかかる計算の、何段目まで済んだか(画面が聞く)
#[derive(Default)]
struct Progress {
    active: bool,
    title: String,
    step: usize,
    total: usize,
    text: String,
    started: Option<Instant>,
}

/// サイズ構成と、それに重ねるもの
#[derive(Default)]
struct Sizes {
    master: Arc<SizeMaster>,
    extra: SizeExtra,
    sheets: LabelSheetMaster,
}

/// 印刷・表示が、いまの入力・いまの資材マスタのものか
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stale {
    pub stale: bool,
    pub input: bool,
    /// 資材重量が変わった知らせ
    pub material: String,
}

pub struct Workflow {
    pub store: Arc<Store>,
    pub cfg: RwLock<Config>,
    pub materials: Mutex<MaterialRepo>,
    pub all_size: AllSize,
    sizes: Mutex<Sizes>,
    progress: Mutex<Progress>,
    lots: Lots,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// 秒の設定
pub(super) fn secs(cfg: &Config, key: &str) -> Duration {
    Duration::from_secs(cfg.int(key).max(0) as u64)
}

impl Workflow {
    pub fn new(store: Arc<Store>, master: SizeMaster, materials: MaterialRepo, cfg: Config, lots: Lots) -> Self {
        let all_size = AllSize::new(&cfg.kataban_csv_path().display().to_string(), cfg.text("material_db_file"));
        let sizes = Sizes { master: Arc::new(master), ..Sizes::default() };
        let wf = Self { store, cfg: RwLock::new(cfg), materials: Mutex::new(materials), all_size, sizes: Mutex::new(sizes), progress: Mutex::default(), lots };
        wf.refresh_label_sheets(false);
        wf
    }
    pub fn cfg(&self) -> Config {
        self.cfg.read().unwrap_or_else(|e| e.into_inner()).clone()
    }
    /// いまのサイズ構成(写し)
    pub fn master(&self) -> Arc<SizeMaster> {
        lock(&self.sizes).master.clone()
    }
    pub fn db_path(&self) -> String {
        lock(&self.materials).db_path().into()
    }

    // ============================================================ サイズ構成
    /// 足したサイズと、外で直された size_master.json を読み直す。読み直したら、ラベル台紙一覧を掛け直す
    pub fn refresh_sizes(&self, force: bool) {
        let db = self.db_path();
        let mut changed = false;
        {
            let s = &mut *lock(&self.sizes);
            let mut overlay = |s: &mut Sizes| {
                s.sheets.invalidate();
                s.sheets.apply_to(Arc::make_mut(&mut s.master), Path::new(&db), true);
                changed = true;
            };
            if Arc::make_mut(&mut s.master).refresh_if_changed() {
                overlay(s);
            }
            let rows = s.extra.load(Path::new(&db), force);
            if rows != s.master.extra_rows() {
                let rows = rows.to_vec();
                Arc::make_mut(&mut s.master).apply_extra(rows);
                overlay(s);
            }
        }
        if changed {
            if let Err(why) = self.drop_vanished_selection() {
                log::warn(LOG, &format!("足したサイズを読み込めません: {why}"));
            }
        }
    }

    /// 選んでいたサイズが消えていたら、選択と現状値を外す
    fn drop_vanished_selection(&self) -> Result<(), String> {
        let (mut st, master) = (self.load_state()?, self.master());
        let gone_ob = st.selected_ob != 0 && master.get(st.selected_ob).is_none();
        let key = format!("CheckBox{}", st.selected_cb);
        let gone_cb = st.selected_cb != 0 && !master.all().any(|c| c.cb_key == key);
        if !gone_ob && !gone_cb {
            return Ok(());
        }
        if gone_ob {
            st.selected_ob = 0;
        }
        if gone_cb {
            st.selected_cb = 0;
        }
        clear_labels(&mut st);
        self.save_state(&st)?;
        log::info(LOG, "選んでいたサイズが消えたので、選択を外しました");
        Ok(())
    }

    /// 共有マスタの「ラベル台紙一覧」(シート名・型番)を重ね直す。変えた数
    pub fn refresh_label_sheets(&self, force: bool) -> usize {
        self.refresh_sizes(force);
        let db = self.db_path();
        let s = &mut *lock(&self.sizes);
        s.sheets.apply_to(Arc::make_mut(&mut s.master), Path::new(&db), force)
    }

    /// 足したサイズを確かめられていないなら、その理由
    pub(super) fn sizes_unread(&self) -> Option<String> {
        let s = lock(&self.sizes);
        (!s.extra.ok).then(|| s.extra.last_error.clone())
    }

    /// 設定が変わった。動いているものへ反映して、反映したものの名前を返す
    pub(super) fn adopt(&self, cfg: Config) -> Vec<&'static str> {
        let (sizes, csv, db) = (cfg.size_master_path(), cfg.kataban_csv_path().display().to_string(), cfg.text("material_db_file").to_string());
        let idle = cfg.int("db_idle_close_sec").max(0) as u64;
        self.materials().reconfigure(cfg.places(), secs(&cfg, "access_timeout_sec"), secs(&cfg, "material_refresh_sec"));
        *self.cfg.write().unwrap_or_else(|e| e.into_inner()) = cfg;
        let mut applied = vec!["資材マスタの参照先"];
        if Arc::make_mut(&mut lock(&self.sizes).master).reload(Some(&sizes)) {
            applied.push("サイズ構成マスタ");
        }
        self.refresh_label_sheets(true);
        if self.all_size.reload(&csv, &db) {
            applied.push("型番マスタ");
        }
        self.store.set_idle_close_sec(idle);
        applied.push("状態DB のアイドル解放");
        applied
    }

    // ============================================================ 状態
    pub fn load_state(&self) -> Result<FormState, String> {
        Ok(FormState::from_json(&self.store.kv(FORM)?))
    }
    pub fn save_state(&self, st: &FormState) -> Result<(), String> {
        self.store.set_kv(FORM, &st.to_json())
    }

    // ============================================================ 選ぶ
    pub fn select_size(&self, st: &mut FormState, ob: i64) -> Done {
        let master = self.master();
        let Some(cfg) = master.get(ob) else {
            return Ok(said(false, format!("サイズ定義が見つかりません（obIdx={ob}）"), "error", J::Null));
        };
        let take = cfg.take_type();
        (st.selected_cb, st.named_cb, st.selected_ob) = (0, false, ob);
        if take == 1 { st.weight2.clear() } else { st.weight1.clear() }
        clear_labels(st);
        st.lbl_kensa_no = self.show_sheet(st, cfg, take)?;
        // 巾 53.5mm のサイズだけ、選んだ丈の本数・NW・GW・高さを消す
        if cfg.clears_coil_on_select() {
            for i in if take == 1 { [0, 1] } else { [2, 3] } {
                for four in [&mut st.coil_h, &mut st.nw, &mut st.gw, &mut st.ta] {
                    four[i].clear();
                }
            }
        }
        self.save_state(st)?;
        Ok(said(true, "", "info", json!({"state": st.to_json()})))
    }

    /// 台紙に書いてある重量とサイズを、丈 `take` の現状値へ。戻り値は検査番号
    fn show_sheet(&self, st: &mut FormState, cfg: &SizeConfig, take: i64) -> Result<String, String> {
        let weight = self.store.cell(cfg.ob_idx, cfg.data_row, SM::HDR_WT_COL)?;
        let shown = if weight.is_empty() { weight } else { weight + "kg" };
        self.show(st, cfg, take, shown);
        self.store.cell(cfg.ob_idx, cfg.data_row, SM::HDR_KEN_COL)
    }
    fn show(&self, st: &mut FormState, cfg: &SizeConfig, take: i64, weight: String) {
        let size = cfg.size_cell_label.clone();
        if take == 1 {
            (st.lbl_weight1, st.lbl_size1) = (weight, size);
        } else {
            (st.lbl_weight2, st.lbl_size2) = (weight, size);
        }
    }

    /// 「同時」の2枚
    fn pair<'a>(&self, st: &FormState, master: &'a SizeMaster) -> Result<[&'a SizeConfig; 2], String> {
        let (a, b) = if st.named_cb { SM::NAMED_CB_PAIR } else { master.cb_to_pair(st.selected_cb) };
        let of = |ob| master.get(ob).ok_or_else(|| format!("サイズ定義が見つかりません（cbIdx={}）", st.selected_cb));
        Ok([of(a)?, of(b)?])
    }

    pub fn select_checkbox(&self, st: &mut FormState, cb: i64, named: bool) -> Done {
        let master = self.master();
        if !named && master.cb_to_pair(cb).0 == 0 {
            return Ok(said(false, format!("CheckBox 定義が見つかりません（cbIdx={cb}）"), "error", J::Null));
        }
        (st.selected_cb, st.named_cb, st.selected_ob) = (if named { 0 } else { cb }, named, 0);
        clear_labels(st);
        let [one, two] = self.pair(st, &master)?;
        st.lbl_kensa_no = self.show_sheet(st, one, 1)?;
        self.show_sheet(st, two, 2)?;
        log::info(LOG, &format!("[SelectCheckBox] ob1={} ob2={}", one.ob_idx, two.ob_idx));
        self.save_state(st)?;
        Ok(said(true, "", "info", json!({"state": st.to_json(), "ob1": one.ob_idx, "ob2": two.ob_idx})))
    }

    // ============================================================ 重量反映
    pub fn apply_weight(&self, st: &mut FormState) -> Done {
        let ken = normalize_kensa_no(&st.kensa_no);
        if let Some(why) = validate_kensa_no(&ken).or_else(|| check_weight_inputs(st)) {
            return no(why);
        }
        // 前に計算したときと違う検番なら、前のロットの NW・GW・高さと台紙の本数欄を消す(書くと決まってから)
        let saved = text(&self.store.kv(CALC_INPUTS)?, "kensaNo");
        let lot_changed = !saved.is_empty() && saved != ken;
        let master = self.master();
        let mut todo = vec![];
        if st.is_cb_mode() {
            let pair = self.pair(st, &master);
            if pair.is_err() && lot_changed {
                self.clear(st)?;
            }
            let [one, two] = pair?;
            log::info(LOG, &format!("[チェック入力] ob1={} ob2={}", one.ob_idx, two.ob_idx));
            todo.extend([(one, 1), (two, 2)]);
        } else if st.is_ob_mode() {
            let Some(cfg) = master.get(st.selected_ob) else {
                return no("選んだサイズの定義が見つかりません。サイズを選び直してください");
            };
            todo.push((cfg, cfg.take_type()));
        } else {
            return Ok(said(true, "サイズが選択されていません（転記なし）", "warn", json!({"state": st.to_json(), "written": []})));
        }
        if lot_changed {
            self.clear(st)?;
        }
        let mut written = vec![];
        for (cfg, take) in todo {
            let weight = if take == 1 { st.weight1.clone() } else { st.weight2.clone() };
            written.push(self.write_sheet(cfg, &ken, &weight, take)?);
            self.show(st, cfg, take, weight + "kg");
        }
        st.lbl_kensa_no = ken.clone();
        // LOTNO で引いた検査番号なら、その LOTNO で外径を引く。無ければ検査番号をロット番号として引く
        let key = if !st.lot_no.is_empty() && st.lot_kensa == ken { st.lot_no.clone() } else { ken.clone() };
        st.kensa_no = ken;
        let note = self.choose_tip(st, &key);
        self.save_state(st)?;
        let mut message = "重量を反映しました".to_string();
        if lot_changed {
            message += "\n検査番号が変わったので、前のロットの NW・GW・高さと台紙の本数欄を消しました";
        }
        if !note.is_empty() {
            message = message + "\n" + &note;
        }
        Ok(said(true, message, "info", json!({"state": st.to_json(), "written": written})))
    }

    /// コイル外径からチップボールを選ぶ。選べなくても止めない。戻り値は知らせる文
    fn choose_tip(&self, st: &mut FormState, lot: &str) -> String {
        let (tip, note) = match (self.lots)() {
            Ok((src, results)) => coil_outer::choose(&src, &results, lot, &st.tip),
            Err(why) => {
                log::warn(LOG, &format!("コイル外径からチップボールを選べませんでした: {why}"));
                (None, String::new())
            }
        };
        if let Some(tip) = tip {
            st.tip = tip.into();
        }
        st.tip_note = note.clone();
        note
    }

    /// LOTNO から新検番とチップボールを決める(重量反映はまだしない)
    pub fn lookup_lot(&self, st: &mut FormState, lot: &str) -> Done {
        let lot = filter_alnum_upper(lot);
        let bad = |st: &FormState, why: String| Ok(said(false, why, "warn", json!({"state": st.to_json()})));
        if lot.is_empty() {
            return bad(st, "LOTNO を入れてください".into());
        }
        let hit = match (self.lots)() {
            Ok((src, _)) => lot_lookup::lookup(&src, &lot, true),
            Err(why) => lot_lookup::Lookup { reason: format!("仕掛のファイルを読めません: {why}"), ..Default::default() },
        };
        if !hit.found {
            return bad(st, format!("LOTNO {lot} が見つかりません({})", hit.reason));
        }
        st.lot_no = lot.clone();
        st.lot_kensa = hit.kensa.clone();
        let mut lines = vec![];
        if !hit.kensa.is_empty() {
            st.kensa_no = hit.kensa.clone();
            lines.push(format!("LOTNO {lot} の検査番号 {} を新検番に入れました", hit.kensa));
        }
        let note = self.choose_tip(st, &lot);
        lines.extend(hit.notes);
        if !note.is_empty() {
            lines.push(note);
        }
        self.save_state(st)?;
        let message = if lines.is_empty() { format!("LOTNO {lot} を見つけました") } else { lines.join("\n") };
        let level = if hit.kensa.is_empty() { "warn" } else { "info" };
        Ok(said(true, message, level, json!({"state": st.to_json(), "kensa": hit.kensa, "outer": hit.outer})))
    }

    fn write_sheet(&self, cfg: &SizeConfig, ken: &str, weight: &str, take: i64) -> Done {
        let cells = build_label_cells(ken, weight, &cfg.kataban, take);
        self.store.put_cells(cfg.ob_idx, &cells)?;
        self.store.set_header(cfg.ob_idx, ken, weight, &cfg.kataban)?;
        let sheet = cfg.sheet_name();
        log::info(LOG, &format!("[WriteAllToSheet] sheet={sheet} ken={ken} wt={weight} kataban={} take={take}", cfg.kataban));
        Ok(json!({"obIdx": cfg.ob_idx, "sheetName": sheet, "kensaNo": ken, "weight": weight, "kataban": cfg.kataban, "takeType": take, "cellCount": cells.len()}))
    }

    // ============================================================ 進み具合
    fn step(&self, text: &str) {
        let mut p = lock(&self.progress);
        if p.active {
            p.step = (p.step + 1).min(p.total);
            p.text = text.into();
        }
    }
    pub fn progress(&self) -> J {
        let p = lock(&self.progress);
        let Some(started) = p.started else { return json!({"active": false}) };
        json!({"active": p.active, "title": p.title, "step": p.step, "total": p.total, "text": p.text,
               "elapsed": (started.elapsed().as_secs_f64() * 10.0).round() / 10.0})
    }

    // ============================================================ 風袋計算
    pub fn calc_tare(&self, st: &mut FormState) -> Done {
        let total = 3 + (1..=4).filter(|n| !st.coil(*n).is_empty()).count();
        *lock(&self.progress) = Progress { active: true, title: "重量計算".into(), total, started: Some(Instant::now()), ..Progress::default() };
        let done = self.tare(st);
        let mut p = lock(&self.progress);
        (p.active, p.step, p.text) = (false, p.total, "済みました".into());
        done
    }

    /// 止めるときは何も消さない(前の計算結果のまま)。だから、確かめと計算を済ませてから消して書く
    fn tare(&self, st: &mut FormState) -> Done {
        let with = |st: &FormState, ok: bool, message: String, level: &str| Ok(said(ok, message, level, json!({"state": st.to_json()})));
        if st.all_coil_empty() {
            return with(st, true, "本数が入力されていません".into(), "warn");
        }
        if let Some(why) = weight_problem(st, true).or_else(|| validate_settings(st).map(String::from)) {
            return with(st, false, why, "warn");
        }
        self.step("資材マスタを確かめています");
        let table = match self.fresh_materials() {
            Ok(t) => t,
            Err(why) => return with(st, false, why, "error"),
        };
        let master = self.master();
        let (cb_key, ob_idx) = selection_keys(st);
        let base = Pack {
            coils: 0.0, coil_no: 0, width_mm: selected_width(st, &master), tip: &st.tip.clone(), cb_key: &cb_key, ob_idx,
            t1: parse_label_weight(&st.lbl_weight1), t2: parse_label_weight(&st.lbl_weight2), take1: st.take1_visible(), take2: st.take2_visible(),
        };
        let (mut missing, mut computed) = (Vec::<String>::new(), vec![]);
        // 隠れている丈の梱包は計算しない(本数の欄は、丈を切り替えても残っている)
        for n in st.visible_slots().into_iter().rev().filter(|n| !st.coil(*n).is_empty()) {
            let pack = Pack { coils: val(&st.coil(n).into()), coil_no: n as i64, ..base.clone() };
            self.step(&format!("{} を計算しています", block_of(n as i64).1.trim_end_matches(':')));
            let m = calculate_materials(&table, &pack)?;
            for name in &m.missing {
                if !missing.contains(name) {
                    missing.push(name.clone());
                }
            }
            computed.push((n, pack, m));
        }
        if computed.is_empty() {
            return with(st, false, "表示中の丈に本数が入力されていません".into(), "warn");
        }
        if !missing.is_empty() {
            let message = missing_message(&missing, &self.material());
            return Ok(said(false, message, "error", json!({"state": st.to_json(), "missing": missing})));
        }

        self.clear(st)?;
        self.store.clear_tare()?;
        let mut results = Map::new();
        for (n, pack, m) in &computed {
            (st.nw[n - 1], st.gw[n - 1]) = form_values(m)?;
            st.ta[n - 1] = n0(ws_roundup(m.KTA, -1)?, "0.0")?;
            let payload = tare_payload(m, pack)?;
            self.store.set_tare(*n as i64, &payload)?;
            results.insert(n.to_string(), payload);
        }
        self.step("ラベルへ写しています");
        let transferred = self.transfer(st, &master)?;

        self.step("保存しています");
        // どの入力・どの資材重量で計算したか(印刷のときに、いまのものと比べる)
        let mut used = fingerprint(st);
        used["material"] = material_print(&table);
        self.store.set_kv(CALC_INPUTS, &used)?;
        self.store.set_kv(TARE_INPUTS, &used)?;
        let mut material = self.material();
        material["calcAt"] = json!(now());
        self.store.set_kv(TARE_MATERIAL, &material)?;
        self.save_state(st)?;
        let coils = (1..=4).filter(|n| !st.coil(*n).is_empty()).map(|n| (n, json!({"本数": st.coil_h[n - 1], "NW": st.nw[n - 1], "GW": st.gw[n - 1]})));
        let (on, off) = split_coils(coils, &st.visible_slots());
        let some = |a: &String, b: &String| [a, b].into_iter().filter(|t| !t.is_empty()).cloned().collect::<Vec<_>>();
        self.log(KIND_CALC, "風袋計算", json!({
            "kensaNo": st.lbl_kensa_no, "sizes": some(&st.lbl_size1, &st.lbl_size2), "weights": some(&st.lbl_weight1, &st.lbl_weight2),
            "coils": on, "notOnLabel": off, "material": material,
        }));
        let caution = material_caution(&material);
        Ok(said(true, with_caution("計算しました", &caution), if caution.is_empty() { "info" } else { "warn" }, json!({
            "state": st.to_json(), "tare": results, "transferred": transferred, "missing": missing, "materialSource": material["source"],
        })))
    }

    /// 計算を押したときは、間隔に関わらず必ずマスタを確かめる
    fn fresh_materials(&self) -> Result<Arc<MaterialTable>, String> {
        let table = lock(&self.materials).load(true).map_err(|why| format!("資材重量なし\n{why}"))?;
        self.note_material_changes(&table);
        if table.is_empty() { Err("資材重量なし".into()) } else { Ok(table) }
    }
    /// いま使っている資材重量の素性
    pub fn material(&self) -> J {
        lock(&self.materials).describe()
    }

    /// 本数・高さ・NW・GW を台紙へ
    fn transfer(&self, st: &FormState, master: &SizeMaster) -> Result<Vec<J>, String> {
        let mut out = vec![];
        if st.is_cb_mode() {
            // 組の無い「同時」は、台紙へは書かない
            let Ok([one, two]) = self.pair(st, master) else { return Ok(out) };
            out.extend([self.put_coils(one, st, [1, 2])?, self.put_coils(two, st, [3, 4])?]);
        } else if st.is_ob_mode() {
            // 定義の消えたサイズは「計算しました」と言わずに止める
            let cfg = master.get(st.selected_ob).ok_or_else(|| format!("サイズ定義が見つかりません（obIdx={}）", st.selected_ob))?;
            out.push(self.put_coils(cfg, st, if cfg.take_type() == 1 { [1, 2] } else { [3, 4] })?);
        }
        Ok(out)
    }
    fn put_coils(&self, cfg: &SizeConfig, st: &FormState, slots: [usize; 2]) -> Done {
        let [a, b] = slots.map(|n| {
            let of = |four: &Four| four[n - 1].clone();
            CoilInfo { coil_h: of(&st.coil_h), ta: of(&st.ta), nw: of(&st.nw), gw: of(&st.gw) }
        });
        let cells = build_coil_info_cells(cfg.data_row, cfg.extra_row, [&a, &b]);
        self.store.put_cells(cfg.ob_idx, &cells)?;
        Ok(json!({"obIdx": cfg.ob_idx, "sheetName": cfg.sheet_name(), "slots": slots, "cellCount": cells.len()}))
    }

    // ============================================================ クリア
    /// 画面の NW・GW・高さと、全部の台紙の本数の欄。計算済みの控えも消す
    fn clear(&self, st: &mut FormState) -> Result<(), String> {
        (st.nw, st.gw, st.ta) = Default::default();
        for cfg in self.master().all() {
            self.store.clear_cells(cfg.ob_idx, &clear_coil_info_cells(cfg.data_row, cfg.extra_row))?;
        }
        self.store.set_kv(CALC_INPUTS, &J::Null)
    }
    pub fn clear_all(&self, st: &mut FormState) -> Done {
        self.clear(st)?;
        self.save_state(st)?;
        Ok(said(true, "クリアしました", "info", json!({"state": st.to_json()})))
    }

    // ============================================================ 羅列計算
    pub fn calc_list(&self, st: &FormState) -> Done {
        if !st.any_size_selected() {
            return no("コイルサイズが選択されていません");
        }
        if tip_diameter(&st.tip).is_none() {
            return no("チップボールチェックがありません");
        }
        if let Some(why) = weight_problem(st, false) {
            return no(why);
        }
        let table = match self.fresh_materials() {
            Ok(t) => t,
            Err(why) => return Ok(said(false, why, "error", J::Null)),
        };
        let master = self.master();
        let width = if st.selected_ob != 0 {
            master.width_from_sheet_name(st.selected_ob)
        } else if st.selected_cb != 0 {
            master.width_from_sheet_name(master.cb_to_pair(st.selected_cb).0)
        } else {
            53.5                                     // 名前付きの「同時」(0.8mm×53.5mm)
        };
        let (cb_key, ob_idx) = selection_keys(st);
        let mut data = build_list(&table, &Pack {
            coils: 0.0, coil_no: 0, width_mm: width, tip: &st.tip, cb_key: &cb_key, ob_idx, t1: parse_label_weight(&st.lbl_weight1),
            t2: parse_label_weight(&st.lbl_weight2), take1: st.take1_visible(), take2: st.take2_visible(),
        })?;
        let mut material = self.material();
        if data["missing"].as_array().is_some_and(|m| !m.is_empty()) {
            let missing: Vec<String> = data["missing"].as_array().into_iter().flatten().map(py_str).collect();
            return Ok(said(false, missing_message(&missing, &material), "error", json!({"missing": missing})));
        }
        material["calcAt"] = json!(now());
        let sizes: Vec<&str> = [&st.lbl_size1, &st.lbl_size2].into_iter().map(String::as_str).filter(|s| !s.is_empty()).collect();
        data["width"] = json!(n0(width, "0.0")?);
        data["footer"] = json!(if sizes.is_empty() { String::new() } else { format!("＊検査番号：{}＊ｺｲﾙｻｲｽﾞ：{}", st.lbl_kensa_no, sizes.join(" ")) });
        data["material"] = material.clone();
        self.log(KIND_CALC, "羅列計算", json!({"width": data["width"], "material": material}));
        data["materialPrint"] = material_print(&table);
        self.store.set_kv(LIST, &data)?;
        let caution = material_caution(&material);
        Ok(said(true, with_caution("羅列計算を作成しました", &caution), if caution.is_empty() { "info" } else { "warn" },
                json!({"list": data, "materialSource": material["source"]})))
    }

    /// 保存した羅列計算。まだなら {}
    pub fn list(&self) -> Done {
        Ok(Some(self.store.kv(LIST)?).filter(truthy).unwrap_or_else(|| json!({})))
    }

    // ============================================================ 印刷の対象
    pub fn print_targets(&self, st: &FormState) -> Done {
        let master = self.master();
        let (targets, name) = if st.is_ob_mode() {
            (vec![st.selected_ob], master.get(st.selected_ob).map_or(String::new(), |c| c.size_cell_label.clone()))
        } else if st.is_cb_mode() {
            let (a, b) = if st.named_cb { SM::NAMED_CB_PAIR } else { master.cb_to_pair(st.selected_cb) };
            (vec![a, b], format!("{} 　丈1,2", master.display_name(a)))
        } else {
            return Ok(said(false, "サイズが選択されていません", "warn", json!({"targets": []})));
        };
        Ok(said(true, format!("{name} を印刷しますか？"), "info", json!({"targets": targets, "displayName": name})))
    }

    // ============================================================ 計算・印刷の記録
    /// 残せなくても計算・印刷は止めない
    fn log(&self, kind: &str, title: &str, mut payload: J) {
        let cfg = self.cfg();
        payload["version"] = record::versions(&cfg);
        payload["who"] = record::who(&cfg);
        if let Err(why) = self.store.add_log(kind, title, &payload) {
            log::error(LOG, &format!("計算・印刷の記録を残せませんでした: {kind} {title}: {why}"));
            return;
        }
        let mut entry = Map::new();
        entry.extend([("at", json!(now())), ("kind", json!(kind)), ("title", json!(title))].map(|(k, v)| (k.to_string(), v)));
        entry.extend(payload.as_object().cloned().unwrap_or_default());
        record::append(&cfg, &entry);
        let m = &payload["material"];
        let label = m.get("label").map_or("-".into(), py_str);
        log::info(LOG, &format!("[記録] {kind} {title} 検番={} 資材重量={label} {}時点{}", text(&payload, "kensaNo"), text(m, "asOf"),
                                if m["stale"] == true { "(古い内容)" } else { "" }));
    }

    /// 資材重量を前に読んだときと比べ、変わっていれば記録に残す(ツールの外で直した分も分かる)
    fn note_material_changes(&self, table: &MaterialTable) {
        let compare = || -> Result<Vec<J>, String> {
            let now = units(table);
            let before = self.store.kv(SNAPSHOT)?;
            self.store.set_kv(SNAPSHOT, &now)?;
            let said = |v: Option<&J>| v.map_or("無し".into(), |v| format!("単位質量 {}・係数 {}", at(v, 0), at(v, 1)));
            Ok(if truthy(&before) { changed(&before, &now) } else { vec![] }.into_iter()
                .map(|name| json!({"資材": name, "前": said(before.get(&name)), "後": said(now.get(&name))})).collect())
        };
        match compare() {
            Ok(changes) if changes.is_empty() => {}
            Ok(changes) => self.log(KIND_MATERIAL, "資材重量", json!({"changes": changes, "material": self.material()})),
            Err(why) => log::warn(LOG, &format!("資材重量の変化を確かめられませんでした: {why}")),
        }
    }

    /// 印刷の画面を開いたこと・止めた印刷を残す。`path` は入口から見た道、`args` はその問い
    pub fn record_print(&self, path: &str, args: &[(String, String)], stopped: bool, reason: &str) -> Done {
        let Some((_, title)) = PRINT_KINDS.iter().find(|(p, _)| *p == path) else {
            return Ok(said(false, "記録しない画面です", "info", J::Null));
        };
        let mut payload = json!({"path": path});
        if stopped {
            payload["stopReason"] = json!(if reason.is_empty() {
                "入力が変わったまま「計算」し直していないので、印刷を止めた(前の計算の NW・GW と新しい検番が混ざるのを防いだ)"
            } else {
                reason
            });
        }
        let or_empty = |v: J| if truthy(&v) { v } else { json!({}) };
        if path.starts_with("/all-size") {
            let combo = args.iter().find(|(k, _)| k == "combo").map_or("", |(_, v)| v);
            let state = self.all_size.state(&self.store)?;
            payload["combo"] = json!(combo);
            payload["kensaNo"] = state.get("kensaNo").cloned().unwrap_or(json!(""));
            payload["weights"] = ["w1", "w2", "w4", "w5"].iter().filter_map(|k| state.get(*k)).filter(|v| truthy(v)).cloned().collect();
            payload["material"] = json!({"label": "使わない(重量は打った値)"});
        } else if path.starts_with("/list") {
            let data = self.list()?;
            payload["width"] = data.get("width").cloned().unwrap_or(json!(""));
            payload["material"] = or_empty(data["material"].clone());
        } else {
            let st = self.load_state()?;
            payload["kensaNo"] = json!(st.lbl_kensa_no);
            payload["material"] = or_empty(self.store.kv(TARE_MATERIAL)?);
            if path.starts_with("/labels") {
                payload["sheets"] = self.printed_sheets(args)?;
                payload["inputChanged"] = json!(self.calc_stale(None)?.stale);
            } else {
                let coils = self.store.all_tare()?.into_iter().map(|(n, v)| {
                    let shown = |k: &str| v["display"].get(k).cloned().unwrap_or(json!(""));
                    (n as usize, json!({"本数": v.get("coilText").cloned().unwrap_or(json!("")), "NW": shown("NW"), "GW": shown("GW")}))
                });
                let (on, off) = split_coils(coils, &st.visible_slots());
                (payload["coils"], payload["notOnLabel"]) = (on, off);
                payload["inputChanged"] = json!(self.tare_stale(Some(&st))?.stale);
            }
        }
        self.log(if stopped { KIND_STOPPED } else { KIND_PRINT }, title, payload);
        Ok(said(true, "記録しました", "info", J::Null))
    }
    /// 刷った台紙。本数の入った梱包だけ
    fn printed_sheets(&self, args: &[(String, String)]) -> Done {
        let obs: Vec<&str> = args.iter().filter(|(k, _)| k == "ob").map(|(_, v)| v.as_str()).collect();
        let mut out = vec![];
        for ob in obs.join(",").split(',').map(strip).filter(|t| !t.is_empty() && t.chars().all(|c| digit(c).is_some())) {
            let ob = ob.chars().filter_map(digit).fold(0i64, |n, d| n.saturating_mul(10).saturating_add(d.into()));
            let v = self.label_view(ob)?;
            let head = &v["printHeader"];
            if !head.is_object() {
                continue;
            }
            let of = |key: &str| v["coilInfo"].as_array().into_iter().flatten()
                .filter(|c| !strip(&text(c, "coilH")).is_empty()).map(|c| c[key].clone()).collect::<Vec<_>>();
            out.push(json!({"size": head["sizeName"], "kensaNo": head["kensaNo"], "weight": head["weight"],
                            "labels": v["labels"].as_array().map_or(0, Vec::len), "NW": of("nw"), "GW": of("gw")}));
        }
        Ok(out.into())
    }

    // ============================================================ いまの入力・資材マスタと合っているか
    /// いまの資材マスタの中身の指紋。読めない・空なら None(比べない)
    pub(super) fn material_now(&self) -> Option<J> {
        let table = self.materials().load(true).ok()?;
        (!table.is_empty()).then(|| material_print(&table))
    }
    pub fn materials(&self) -> MutexGuard<'_, MaterialRepo> {
        lock(&self.materials)
    }
    /// 計算に使った資材マスタと、いまのマスタが違えば、その知らせ。控えが無い・いま読めないなら比べない
    fn material_drift(&self, used: &J) -> String {
        if used.get("hash").is_none_or(|h| !truthy(h)) {
            return String::new();
        }
        let Some(now) = self.material_now() else { return String::new() };
        if now["hash"] == used["hash"] {
            return String::new();
        }
        let mut changes = material_diff(&used["values"], &now["values"]);
        if changes.is_empty() {
            changes.push("中身".into());
        }
        let more = if changes.len() > 5 { format!("　ほか {} 件", changes.len() - 5) } else { String::new() };
        changes.truncate(5);
        format!("資材重量が計算のあとに変わりました({}{more})。もう一度「計算」を押してください", changes.join("、"))
    }
    fn stale(&self, mut saved: J, st: Option<&FormState>) -> Result<Stale, String> {
        if !truthy(&saved) {
            return Ok(Stale::default());
        }
        let used = saved.as_object_mut().and_then(|o| o.shift_remove("material")).unwrap_or(J::Null);
        let input = match st {
            Some(st) => fingerprint(st),
            None => fingerprint(&self.load_state()?),
        } != saved;
        let material = self.material_drift(&used);
        Ok(Stale { stale: input || !material.is_empty(), input, material })
    }
    /// ラベルの本数・高さ・NW・GW
    pub fn calc_stale(&self, st: Option<&FormState>) -> Result<Stale, String> {
        self.stale(self.store.kv(CALC_INPUTS)?, st)
    }
    /// 風袋計算の結果
    pub fn tare_stale(&self, st: Option<&FormState>) -> Result<Stale, String> {
        let saved = self.store.kv(TARE_INPUTS)?;
        if truthy(&saved) { self.stale(saved, st) } else { self.calc_stale(st) }
    }
    /// 羅列計算の結果(資材マスタだけ)
    pub fn list_stale(&self) -> Result<Stale, String> {
        let material = self.material_drift(&self.list()?["materialPrint"]);
        Ok(Stale { stale: !material.is_empty(), input: false, material })
    }

    /// 台紙1枚分の表示。無い台紙なら {}。**開くたびにマスタを読み直す**(刷ってから気付くのでは遅い)
    pub fn label_view(&self, ob: i64) -> Done {
        self.refresh_label_sheets(true);
        let master = self.master();
        let Some(cfg) = master.get(ob) else { return Ok(json!({})) };
        let (header, cells) = (self.store.header(ob)?, self.store.cells(ob)?);
        let (ken, weight) = (&header.kensa_no, &header.weight);
        // 型番は、いまのマスタの値だけ(空なら刷らない)
        let rows = if ken.is_empty() && weight.is_empty() { vec![] } else { build_label_rows(ken, weight, &cfg.kataban, cfg.take_type())? };
        let mut head = json!({
            "sizeName": cfg.size_cell_label, "kensaNo": ken, "weight": weight_text(weight)?, "weightLabel": format!("重量 丈{}", cfg.take_type()),
            "kataban": cfg.kataban,
        });
        let info: Vec<J> = [cfg.data_row, cfg.data_row + 1].into_iter().enumerate().map(|(i, row)| {
            let mut one = json!({"row": row});
            for (key, col) in [("coilH", SM::COL_COILH), ("ta", SM::COL_TA), ("nw", SM::COL_NW), ("gw", SM::COL_GW)] {
                let v = json!(cells.get(&(row, col)).cloned().unwrap_or_default());
                head[format!("{key}{}", i + 1)] = v.clone();
                one[key] = v;
            }
            one
        }).collect();
        let stale = self.calc_stale(None)?;
        Ok(json!({
            "config": cfg.to_json(), "header": header.to_json(), "printHeader": head, "labels": rows, "coilInfo": info, "cellCount": cells.len(),
            "stale": stale.stale, "staleInput": stale.input, "staleMaterial": stale.material,
            "katabanMissing": !rows.is_empty() && strip(&cfg.kataban).is_empty(),
        }))
    }

    /// 積み高さ(参考)
    pub fn quick_height(&self, st: &FormState, coils: f64) -> Done {
        let width = self.cfg().quick_width(selected_width(st, &self.master()));
        if width <= 0.0 {
            return no("コイルサイズが選択されていません");
        }
        let data = quick_height(coils, width)?;
        Ok(said(true, text(&data, "message"), "info", json!({"quick": data})))
    }
}

fn clear_labels(st: &mut FormState) {
    for t in [&mut st.lbl_kensa_no, &mut st.lbl_size1, &mut st.lbl_weight1, &mut st.lbl_size2, &mut st.lbl_weight2] {
        t.clear();
    }
}

/// 表示中の丈の、ラベルの重量が数でなければ理由。`counted` なら本数を入れた丈だけ
fn weight_problem(st: &FormState, counted: bool) -> Option<String> {
    [(1, [1, 2], st.take1_visible(), &st.lbl_weight1), (2, [3, 4], st.take2_visible(), &st.lbl_weight2)].into_iter()
        .filter(|(_, coils, visible, _)| *visible && (!counted || coils.iter().any(|n| !st.coil(*n).is_empty())))
        .find(|(.., label)| weight_number(label).is_none())
        .map(|(take, .., label)| {
            let shown = label.replace("kg", "");
            let shown = if strip(&shown).is_empty() { "空" } else { strip(&shown) };
            format!("丈{take}の重量が数になっていません(「{shown}」)。重量を数で入れて「重量反映」をやり直してください")
        })
}

/// ハードボードの決まりへ渡す(「同時」の名前, 台紙番号)
fn selection_keys(st: &FormState) -> (String, i64) {
    if st.named_cb {
        (SM::NAMED_CB_KEY.into(), 0)
    } else if st.selected_cb != 0 {
        (format!("CheckBox{}", st.selected_cb), 0)
    } else {
        (String::new(), st.selected_ob)
    }
}

fn selected_width(st: &FormState, master: &SizeMaster) -> f64 {
    if st.selected_ob != 0 {
        master.width_of(st.selected_ob)
    } else if st.selected_cb != 0 {
        let key = format!("CheckBox{}", st.selected_cb);
        master.all().find(|c| c.cb_key == key).map_or(0.0, |c| c.width_mm)
    } else if st.named_cb {
        master.width_of(SM::NAMED_CB_PAIR.0)
    } else {
        0.0
    }
}

/// どこを直せばよいかまで言う
fn missing_message(missing: &[String], material: &J) -> String {
    let (label, path) = (text(material, "label"), text(material, "path"));
    format!("資材重量なし: 資材マスタに無い資材、または単重・係数が数でない資材があるので、計算を止めました。\n{}{}{}\n資材マスタを直してから、もう一度計算してください",
            missing.join("、"), if label.is_empty() { label } else { format!("\n読んだ資材マスタ: {label}") }, if path.is_empty() { path } else { format!("({path})") })
}

/// 前の内容・設定のいちばん先でない取得元で計算したときの理由。無ければ空
pub fn material_caution(material: &J) -> String {
    let on = |k: &str| material.get(k).is_some_and(truthy);
    let (want, label) = (text(material, "preferredLabel"), text(material, "label"));
    let when = Some(text(material, "asOf")).filter(|t| !t.is_empty()).unwrap_or_else(|| text(material, "readAt"));
    let which = if on("stale") { format!("{when}時点の前の内容") } else { format!("{label}({when}時点)") };
    if !on("stale") && !on("fallback") {
        return String::new();
    }
    let want = if want.is_empty() { want } else { format!("({want})") };
    format!("資材マスタ{want}に届かないため、{which}で計算しました。届くようになったら、もう一度「計算」を押してください")
}
fn with_caution(message: &str, caution: &str) -> String {
    if caution.is_empty() { message.into() } else { format!("{message}\n{caution}") }
}

/// 資材名 → [単位質量, 係数]
fn units(table: &MaterialTable) -> J {
    table.units().iter().map(|(n, m, c)| (n.clone(), json!([m, c]))).collect::<Map<_, _>>().into()
}
fn material_print(table: &MaterialTable) -> J {
    json!({"hash": table.content_hash(), "values": units(table)})
}
fn at(v: &J, i: usize) -> String {
    v.get(i).map_or(String::new(), py_str)
}
/// 値の違う資材の名前(名前の順)
fn changed(before: &J, after: &J) -> Vec<String> {
    let names: BTreeSet<&String> = [before, after].into_iter().filter_map(J::as_object).flat_map(Map::keys).collect();
    names.into_iter().filter(|n| before.get(*n) != after.get(*n)).cloned().collect()
}
/// 変わった資材の「資材: 前 → 後」
pub fn material_diff(before: &J, after: &J) -> Vec<String> {
    let whole = |v: Option<&J>| v.map_or("無し".into(), |v| format!("単位質量 {}・係数 {}", at(v, 0), at(v, 1)));
    changed(before, after).into_iter().map(|name| match (before.get(&name), after.get(&name)) {
        (Some(b), Some(a)) if at(b, 1) == at(a, 1) => format!("{name}: {} → {}", at(b, 0), at(a, 0)),
        (Some(b), Some(a)) if at(b, 0) == at(a, 0) => format!("{name}: 係数 {} → {}", at(b, 1), at(a, 1)),
        (b, a) => format!("{name}: {} → {}", whole(b), whole(a)),
    }).collect()
}

/// 結果を左右する入力だけ。いまの入力が、計算したときと同じかを見る
fn fingerprint(st: &FormState) -> J {
    json!({
        "ob": st.selected_ob, "cb": st.selected_cb, "namedCb": st.named_cb, "tip": st.tip, "kensaNo": normalize_kensa_no(&st.kensa_no),
        "weight1": st.weight1, "weight2": st.weight2, "coilH": (1..=4).map(|n| (n.to_string(), json!(st.coil(n)))).collect::<Map<_, _>>(),
    })
}

/// ラベルに載る梱包と、載らない梱包(隠れている丈・NW が 0 か空)
fn split_coils(coils: impl Iterator<Item = (usize, J)>, visible: &[usize]) -> (J, J) {
    let (on, off): (Vec<_>, Vec<_>) = coils.partition(|(n, c)| visible.contains(n) && weight_number(&text(c, "NW")).is_some());
    let of = |list: Vec<(usize, J)>| list.into_iter().map(|(n, c)| (n.to_string(), c)).collect::<Map<_, _>>().into();
    (of(on), of(off))
}
