//! ペナラベルの画面(HTML)のうち、選ぶ・計算・台紙・印刷(ペ3。元: `routes/pages.py`)。設定・記録・診断は `pages_admin`

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::LazyLock;

use chrono::{DateTime, Local};
use regex::Regex;
use serde_json::{Map, Value as J};

use super::all_size::{blocks_in_area, cells_of, sheet_names, COL_KEN, COL_SIZE, COL_WEIGHT, HEAD_ROWS, SUB_COLS, SUB_ROWS};
use super::config::{Config, Place};
use super::form::FormState;
use super::label_align::{self, Calibration, CROSS_MM, SPAN_MM};
use super::label_layout::weight_text;
use super::label_sheet::{get_stock, render_blocks, render_ruler_page, Block, LabelStock, Style};
use super::material_repo::MaterialRepo;
use super::screen_guard::ScreenGuard;
use super::size_extra::TABLE_NAME;
use super::size_master::{SizeConfig, SizeMaster, NAMED_CB_KEY};
use super::store::Store;
use super::workflow::{material_diff, secs, Lots, Stale, Workflow, TARE_INPUTS, TARE_MATERIAL};
use super::{access_bridge::AccessBridge, barcode39 as BC, distribution, html_escape as esc, master_admin, tare_figure, truthy};
use crate::log;
use crate::pyjson::{dumps, py_str};
use crate::pynum::{py_float, strip};
use crate::pyos::{os_error, read_text};

/// ペナラベルの外にあるもの(管理パスワード・ログ・配布用フォルダ・止める)
pub trait Outside: Send + Sync {
    fn password_ok(&self, given: &str) -> bool;
    /// 保存先の表に出す「ログ」と「配布設定（共通）」の行
    fn log_places(&self) -> Result<[J; 2], String>;
    fn build_folder(&self, body: &Map<String, J>) -> Result<J, String>;
    fn stop(&self) -> bool;
}

/// 画面に出す、このプロセスのこと
pub struct Site {
    /// 入口(`/pena`)と合言葉
    pub base: String,
    pub token: String,
    pub started: DateTime<Local>,
    /// 画面を出しているプロセスの番号
    pub pid: u32,
    /// 診断に出す Python と OS の行(名前, 値, 補足)
    pub about: Vec<[String; 3]>,
    /// 印刷ビューを開いたら、そのまま印刷の画面を出す
    pub autoprint: bool,
}

/// ペナラベル1つぶん(状態・設定・画面の持ち主)
pub struct Pena {
    pub wf: Workflow,
    pub screens: ScreenGuard,
    pub site: Site,
    pub outside: Box<dyn Outside>,
}

impl Pena {
    /// 配布設定を読み(この端末に無い項目だけ)、状態DB とマスタを開く
    pub fn open(place: Place, site: Site, outside: Box<dyn Outside>, lots: Lots) -> Result<Self, String> {
        const LOG: &str = "modules.packing_pena_label.server";
        let load = || Config::load(&place, &|k| std::env::var(k).ok());
        let mut cfg = load();
        let done = distribution::apply_on_start(&cfg);
        if !done.applied.is_empty() {
            cfg = load();
            log::info(LOG, &format!("配布設定を読み込みました: {}", done.applied.join("、")));
        } else if !done.ok {
            log::info(LOG, &done.message);
        }
        let store = Store::open(&cfg.db_path(), cfg.int("db_idle_close_sec").max(0) as u64, cfg.int("db_busy_timeout_ms").max(0) as u64)?;
        let master = SizeMaster::new(Some(&cfg.size_master_path()));
        let bridge = AccessBridge::new(&place.app_root, secs(&cfg, "access_timeout_sec"));
        let materials = MaterialRepo::new(cfg.places(), bridge, secs(&cfg, "material_refresh_sec"));
        Ok(Self { wf: Workflow::new(store, master, materials, cfg, lots), screens: ScreenGuard::default(), site, outside })
    }
}

pub type Html = Result<String, String>;

const STALE_BLOCKED: &str = "入力が変わっています。メイン画面で「計算」を実行してください";
const MATERIAL_BLOCKED: &str = "資材重量が計算のあとに変わりました。メイン画面で「計算」を実行してください";
const KATABAN_BLOCKED: &str = "型番が空です。マスタ管理の「ラベル台紙一覧」で型番を入れてください";
const ALLSIZE_BLOCKED: &str = "型番マスタが変わりました。全サイズの画面で「決定」し直してください";
/// 全サイズ台紙のバーコードの大きさ(mm)
const ALL_SIZE_BARCODE: (f64, f64) = (60.0, 10.0);
/// 画面に並べる順と、色・赤字の注記
const SIZES: [(&str, &str, &str); 7] = [
    ("0.8mm×53.5mm", "sz-08-53", "New 2026.03.26追加"), ("1.0mm×33.0mm", "sz-10-33", ""), ("1.0mm×73.0mm", "sz-10-73", ""),
    ("0.6mm×82.5mm", "sz-06-825", ""), ("1.0mm×53.5mm", "sz-10-535", "2019.04.25 43.5mm削除 53.5mm追加"),
    ("1.0mm×63.0mm", "sz-10-63", ""), ("1.0mm×40.0mm", "sz-10-40", ""),
];

/// 値を画面に出す形に(None は空)
pub(super) fn ev(v: &J) -> String {
    if v.is_null() { String::new() } else { esc(&py_str(v)) }
}
pub(super) fn on(v: bool, text: &str) -> &str {
    if v { text } else { "" }
}
fn joined(parts: &[&str], between: &str) -> String {
    parts.iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join(between)
}
/// 並べる順: 決めてある順 → 残り
pub(super) fn in_order(names: &[String]) -> Vec<String> {
    let fixed = SIZES.iter().map(|s| s.0.to_string()).filter(|b| names.contains(b));
    fixed.chain(names.iter().filter(|b| !SIZES.iter().any(|s| s.0 == *b)).cloned()).collect()
}
/// サイズ名の (厚み, 巾)。表記が違っても同じ寸法を同じと見る
fn dims_of(name: &str) -> Option<(f64, f64)> {
    static NUM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d+(?:\.\d+)?").unwrap());
    let nums: Vec<f64> = NUM.find_iter(name).filter_map(|m| py_float(m.as_str())).take(2).collect();
    if let [a, b] = nums[..] { Some((a, b)) } else { None }
}

/// 印刷を止める知らせ(画面)と、Ctrl+P で刷られたときに紙へ出す理由
fn stop_print(title: &str, why: &str, hide: &str, paper: &str) -> String {
    format!("<div class=\"card no-print stalebox\"><b>{title}</b><br>{why}<div class=\"btn-row\">\
             <button type=\"button\" class=\"btn primary\" data-close-tab>このタブを閉じる(本ツールのタブへ戻る)</button></div></div>\
             <style>@media print{{{hide}{{display:none !important}}.stopprint{{display:block !important}}}}</style>\
             <div class=\"stopprint\">{paper}</div>")
}
fn material_stop(message: &str, hide: &str) -> String {
    let why = format!("{}<br>このまま刷ると<b>前の資材重量で出した NW・GW・風袋の紙</b>になります。<b>メイン画面で「計算」を実行してください。</b>", esc(message));
    stop_print("資材重量が計算のあとに変わりました。印刷を止めています。", &why, hide,
               "資材重量が計算のあとに変わったため、印刷できません。<br>メイン画面で「計算」を実行してから印刷してください。")
}
fn input_stop(why: &str, hide: &str) -> String {
    let why = format!("{why}このまま刷ると<b>別々のコイルの値が混ざった紙</b>になります。<b>メイン画面で「計算」を実行してください。</b>");
    stop_print("入力が変わっています。印刷を止めています。", &why, hide,
               "入力が変わっているため、印刷できません。<br>メイン画面で「計算」を実行してから印刷してください。")
}
/// 「資材重量: 取得元 何時時点(古い内容)」(画面だけ。紙には刷らない)
fn material_line(m: &J) -> String {
    if !truthy(m) {
        return String::new();
    }
    let flag = |k: &str| m.get(k).is_some_and(truthy);
    let mut text = format!("資材重量: {} {}時点", py_or_empty(&m["label"]), when_of(m));
    if flag("stale") {
        text += "(古い内容)";
    } else if flag("fallback") {
        text += &format!("({} に届かず)", py_or_empty(&m["preferredLabel"]));
    }
    let bad = flag("stale") || flag("fallback");
    let calc = if flag("calcAt") { format!("　計算: {}", ev(&m["calcAt"])) } else { String::new() };
    format!("<div class=\"hint no-print{}\"{}>{}{calc}</div>", on(bad, " logstale"), on(bad, " style=\"color:var(--err)\""), esc(&text))
}
fn py_or_empty(v: &J) -> String {
    if v.is_null() { String::new() } else { py_str(v) }
}
/// いつ時点の資材マスタか(無ければ読んだ時刻)
pub(super) fn when_of(m: &J) -> String {
    let pick = |k: &str| m.get(k).filter(|v| truthy(v)).map(py_str);
    pick("asOf").or_else(|| pick("readAt")).unwrap_or_default()
}
/// 止めた印刷の記録に残す理由。入力が変わっただけなら空(記録の側の決まり文句)
fn stop_reason(s: &Stale) -> String {
    if s.material.is_empty() { String::new() } else { format!("資材重量が計算のあとに変わったので、印刷を止めた({})", s.material) }
}
fn blocked_text(s: &Stale) -> &'static str {
    if !s.input && !s.material.is_empty() { MATERIAL_BLOCKED } else { STALE_BLOCKED }
}
fn join_obs(obs: &[i64]) -> String {
    obs.iter().map(i64::to_string).collect::<Vec<_>>().join(",")
}
fn today_foot(left: &str) -> String {
    format!("<div class=\"printfoot\"><span>{left}</span><span>{}印刷</span></div>", Local::now().format("%Y.%m.%d"))
}

/// 画面の外枠に渡すもの
#[derive(Default)]
pub(super) struct Frame<'a> {
    pub nav: &'a str,
    pub script: String,
    /// 印刷用の別のタブ(左のタブを出さず、「印刷する」「このタブを閉じる」だけ)
    pub print_only: bool,
    /// 刷らせないときの理由
    pub blocked: &'a str,
}

/// 1回の表示
pub struct Pages<'a> {
    pub p: &'a Pena,
    /// 起動ページの中のタブとして差し込むので、中身だけ返す
    pub pane: bool,
}

impl Pages<'_> {
    pub(super) fn template(&self, name: &str) -> Html {
        let path: PathBuf = self.p.wf.cfg().place.root.join("app").join("templates").join(name);
        read_text(&path).map_err(|e| os_error(&e, &path))
    }
    /// `{{{名前}}}` はそのまま、`{{名前}}` は文字として差し込む
    fn render(&self, name: &str, ctx: &[(&str, String)]) -> Html {
        static RAW: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{\{\{\s*([A-Za-z0-9_.]+)\s*\}\}\}").unwrap());
        static TEXT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{\{\s*([A-Za-z0-9_.]+)\s*\}\}").unwrap());
        let of = |c: &regex::Captures| ctx.iter().find(|(k, _)| *k == &c[1]).map_or(String::new(), |(_, v)| v.clone());
        let text = self.template(name)?;
        let text = RAW.replace_all(&text, |c: &regex::Captures| of(c));
        Ok(TEXT.replace_all(&text, |c: &regex::Captures| esc(&of(c))).into_owned())
    }

    pub(super) fn shell(&self, title: &str, content: &str, f: Frame) -> Html {
        if self.pane {
            return Ok(format!("{content}{}", f.script));
        }
        let (cfg, site) = (self.p.wf.cfg(), &self.p.site);
        let (src, stale) = {
            let m = self.p.wf.materials();
            (m.last_source, m.serving_stale)
        };
        let label = match src { "sqlite" => "SQLite", "access" => "Access(ACE)", "csv" => "CSV", _ => "未読込" };
        let guarded = ["home", "all", "settings"].contains(&f.nav) && !f.print_only;
        let mut ctx = vec![
            ("title", title.into()), ("content", content.into()), ("pageScript", f.script), ("base", site.base.clone()), ("token", site.token.clone()),
            ("appName", cfg.app_name().into()), ("appId", cfg.text("app_id").into()), ("version", cfg.place.version.clone()), ("port", port_text(cfg.place.port)),
            ("build", cfg.place.build.clone()), ("codeStamp", cfg.place.code_stamp.clone()),
            ("materialSource", if src.is_empty() { "none" } else { src }.into()), ("materialSourceLabel", format!("{label}{}", on(stale, "（古い内容）"))),
            ("materialStale", on(stale, "stale").into()),
            ("materialSourceHint", if stale { "資材マスタを読み直せないため、直前に読んだ内容で計算しています。詳細は診断画面へ" } else { "資材マスタの取得元" }.into()),
            ("testModeBadge", on(cfg.flag("test_mode"), "<span class=\"testmode\" title=\"記録に「テストモード」と残します。試験が終わったら設定で切ってください\">テストモード</span>").into()),
            ("screenGuard", on(guarded, "1").into()), ("screenGuardHidden", on(!guarded, "hidden").into()), ("screenTitle", title.into()),
            ("bodyClass", on(f.print_only, "print-only").into()), ("printbar", if f.print_only { printbar(title, f.blocked) } else { String::new() }),
        ];
        for (key, name) in [("navHome", "home"), ("navAll", "all"), ("navTare", "tare"), ("navList", "list"), ("navBreak", "breakdown"),
                            ("navLabels", "labels"), ("navSettings", "settings")] {
            ctx.push((key, on(f.nav == name, "on").into()));
        }
        // 全サイズは、設定で出すと決めたとき・開いているときだけ左のタブに出す
        ctx.push(("navAllLink", if cfg.flag("show_all_size") || f.nav == "all" {
            format!("<a href=\"{}/all-size\" class=\"{}\">全サイズ</a>", site.base, on(f.nav == "all", "on"))
        } else { String::new() }));
        self.render("_layout.html", &ctx)
    }
    fn autoprint(&self) -> String {
        on(self.p.site.autoprint, "<script>window.addEventListener('load',function(){window.print();});</script>").into()
    }

    // ============================================================ 指定サイズ
    pub fn index(&self) -> Html {
        let wf = &self.p.wf;
        wf.refresh_sizes(false);
        let st = wf.load_state()?;
        let tip = |name: &str| on(st.tip == name, "checked").to_string();
        let content = self.render("index.html", &[
            ("sizeRows", self.size_rows(&st)), ("take1Rows", take_rows([1, 2], &st)), ("take2Rows", take_rows([3, 4], &st)),
            ("cbModeChecked", on(st.is_cb_mode(), "checked").into()),
            ("modeHint", if st.is_cb_mode() { "丈1・丈2 を同時に処理します（VBA の CheckBox モード）" } else { "丈1 または 丈2 を個別に処理します（VBA の OptionButton モード）" }.into()),
            ("lblKensaNo", esc(&st.lbl_kensa_no)), ("lblSize1", esc(&st.lbl_size1)), ("lblWeight1", esc(&st.lbl_weight1)),
            ("lblSize2", esc(&st.lbl_size2)), ("lblWeight2", esc(&st.lbl_weight2)), ("kensaNo", esc(&st.kensa_no)), ("lotNo", esc(&st.lot_no)),
            ("lotPattern", esc(super::form::LOT_PATTERN)), ("weight1", esc(&st.weight1)), ("weight2", esc(&st.weight2)),
            ("tip1000", tip("TIP1000")), ("tip950", tip("TIP950")), ("tip820", tip("TIP820")), ("tipNote", st.tip_note.clone()),
        ])?;
        let content = format!("<div id=\"paneHome\">{content}</div><div id=\"paneView\" class=\"pane-view\" hidden></div>");
        let script = format!("<script>window.__PPL_STATE__={};</script>", dumps(&st.to_json()));
        self.shell("指定サイズ", &content, Frame { nav: "home", script, ..Frame::default() })
    }

    /// 画面に出すサイズ名。設定が空なら全部。足したサイズは、この PC で外していなければ出す
    pub(super) fn visible_bases(&self) -> Vec<String> {
        let (master, cfg) = (self.p.wf.master(), self.p.wf.cfg());
        let names = |key: &str| cfg.names(key).iter().map(|x| strip(x).to_string()).filter(|x| !x.is_empty()).collect::<Vec<_>>();
        let known = known_sizes(&master);
        let want = names("visible_sizes");
        if want.is_empty() {
            return known;
        }
        let hidden = names("hidden_extra_sizes");
        let mut out: Vec<String> = want.into_iter().filter(|b| known.contains(b)).collect();
        for c in master.all().filter(|c| master.is_extra(c.ob_idx)) {
            if !out.contains(&c.base_name) && !hidden.contains(&c.base_name) {
                out.push(c.base_name.clone());
            }
        }
        out
    }

    fn size_rows(&self, st: &FormState) -> String {
        let (master, show) = (self.p.wf.master(), self.visible_bases());
        let names: Vec<String> = known_sizes(&master).into_iter().filter(|b| show.contains(b)).collect();
        in_order(&names).iter().map(|base| {
            let mut pair: Vec<&SizeConfig> = master.all().filter(|c| c.base_name == *base).collect();
            pair.sort_by_key(|c| c.ob_idx);
            let (c1, c2) = (pair[0], pair.get(1).copied().unwrap_or(pair[0]));
            let extra = master.is_extra(c1.ob_idx);
            let known = SIZES.iter().find(|s| s.0 == base);
            let class = known.map_or(if extra { "sz-extra" } else { "sz-plain" }, |s| s.1);
            let note = known.map(|s| s.2).filter(|n| !n.is_empty()).unwrap_or_else(|| master.note_of(base));
            let (attr, cb_on) = if c1.cb_key == NAMED_CB_KEY {
                ("data-kind=\"cbNamed\"".to_string(), st.named_cb)
            } else {
                let cb = c1.cb_key.replace("CheckBox", "");
                (format!("data-kind=\"cb\" data-cb=\"{}\"", esc(&cb)), st.selected_cb.to_string() == cb)
            };
            let hidden = |cond| on(cond, " hidden");
            let one = |c: &SizeConfig, take| format!(
                "<label{}><input type=\"radio\" name=\"size\" data-kind=\"ob\" data-ob=\"{}\" {}>丈{take}</label>",
                hidden(st.is_cb_mode()), c.ob_idx, on(st.selected_ob == c.ob_idx, "checked"));
            format!("<div class=\"size-row {class}\"><div class=\"sz-head\">{}{}</div><div class=\"sz-opts\">{}{}\
                     <label{}><input type=\"radio\" name=\"size\" {attr} {}>丈1・丈2 同時</label></div>{}</div>",
                    esc(base), on(extra, " <span class=\"sz-tag\">追加</span>"), one(c1, 1), one(c2, 2), hidden(!st.is_cb_mode()), on(cb_on, "checked"),
                    if note.is_empty() { String::new() } else { format!("<div class=\"size-note\">{}</div>", esc(note)) })
        }).collect::<Vec<_>>().join("\n")
    }

    // ============================================================ 風袋計算
    pub fn tare(&self, print: bool) -> Html {
        let wf = &self.p.wf;
        let st = wf.load_state()?;
        // 表示中の丈の梱包だけ
        let shown = st.visible_slots();
        let data: Vec<(i64, J)> = wf.store.all_tare()?.into_iter().filter(|(n, _)| shown.contains(&(*n as usize))).collect();
        if data.is_empty() {
            return self.shell("風袋計算", "<div class=\"card\"><h2>風袋計算</h2><div class=\"empty\">計算結果がありません。「重量計算_DB」を実行してください。</div></div>",
                              Frame { nav: "tare", print_only: print, ..Frame::default() });
        }
        let blocks: String = data.iter().map(|(_, p)| {
            let rows: String = list(&p["rows"]).iter().map(|r| {
                let sum = ["風袋", "GW", "NW"].iter().any(|n| r["name"] == *n);
                format!("<tr{}><th>{}</th><td class=\"v\">{}</td><td class=\"f\">{}</td></tr>", on(sum, " class=\"sum\""), ev(&r["name"]), ev(&r["value"]), ev(&r["formula"]))
            }).collect();
            format!("<div class=\"block\"><h3>{}　<span style=\"font-weight:400\">巾{}mm / 外径{} / 外周{}m / 梱包高さ{}mm</span></h3>\
                     <table><tbody>{rows}</tbody></table>{}</div>",
                    ev(&p["title"]), ev(&p["width"]), ev(&p["tempDiameter"]), ev(&p["gai"]), ev(&p["taDisplay"]),
                    if print { String::new() } else { tare_figure::figure_html(p) })
        }).collect();
        let missing: BTreeSet<String> = data.iter().flat_map(|(_, p)| list(&p["missing"])).map(py_str).collect();
        let info = wf.tare_stale(Some(&st))?;
        let mut note = String::new();
        if info.input {
            note += &input_stop("検査番号・サイズの見出しはいまの入力ですが、<b>風袋・NW・GW は前に「計算」を押したときのもの</b>です。", ".blocks");
        }
        if !info.material.is_empty() {
            note += &material_stop(&info.material, ".blocks");
        }
        if info.stale && print {
            wf.record_print("/tare/print", &[], true, &stop_reason(&info))?;
        }
        let tools = if print { String::new() } else { self.print_tools("/tare/print", info.stale.then(|| blocked_text(&info))) };
        let body = format!("{note}{}{}{}{tools}<div class=\"{}\">{blocks}</div>{}",
                           report_head("風袋計算", &st), material_line(&wf.store.kv(TARE_MATERIAL)?), missing_box(&missing.into_iter().collect::<Vec<_>>()),
                           if print { "blocks" } else { "blocks blocks--fig" }, today_foot(""));
        self.shell("風袋計算", &body, Frame {
            nav: "tare", script: if print && !info.stale { self.autoprint() } else { String::new() }, print_only: print,
            blocked: on(info.stale && print, blocked_text(&info)),
        })
    }
    /// 「印刷ビューを開く」「このまま印刷」。`blocked` なら押せない
    fn print_tools(&self, path: &str, blocked: Option<&str>) -> String {
        let now = match blocked {
            Some(why) => format!("<button class=\"btn\" disabled title=\"{}\">このまま印刷（停止中）</button>", esc(why)),
            None => "<button class=\"btn\" onclick=\"window.print()\">このまま印刷</button>".into(),
        };
        format!("<div class=\"btn-row no-print\" style=\"margin-bottom:10px\"><a class=\"btn\" href=\"{}{path}\" target=\"_blank\" rel=\"noopener\">\
                 印刷ビューを開く</a>{now}</div>", self.p.site.base)
    }

    // ============================================================ 羅列計算
    pub fn list_page(&self, print: bool) -> Html {
        let wf = &self.p.wf;
        let data = wf.list()?;
        if !truthy(&data) {
            return self.shell("羅列計算", "<div class=\"card\"><h2>羅列計算（50まで）</h2><div class=\"empty\">計算結果がありません。\
                羅列計算はメイン画面のボタンを外しています(計算の口だけ残しています)。</div></div>", Frame { nav: "list", print_only: print, ..Frame::default() });
        }
        let heads: String = list(&data["headers"]).iter().map(|h| format!("<th>{}</th>", ev(h))).collect();
        let keys: Vec<&str> = list(&data["columnKeys"]).iter().filter_map(J::as_str).collect();
        let rows: String = list(&data["rows"]).iter().map(|row| {
            let cells: String = keys.iter().enumerate().map(|(i, k)| format!("<td{}>{}</td>", on(i > 0, " class=\"num\""), ev(&row[*k]))).collect();
            format!("<tr>{cells}</tr>")
        }).collect();
        let missing: Vec<String> = list(&data["missing"]).iter().map(py_str).collect();
        let info = wf.list_stale()?;
        if info.stale && print {
            wf.record_print("/list/print", &[], true, &stop_reason(&info))?;
        }
        let tools = if print { String::new() } else { self.print_tools("/list/print", info.stale.then_some(MATERIAL_BLOCKED)) };
        let footer = ev(&data["footer"]);
        let body = format!(
            "{}<div class=\"report-head\"><div class=\"ttl\">羅列計算（1〜50本）</div><div class=\"report-meta\">巾: {}mm　{footer}</div></div>{}{}\
             <div class=\"hint\" style=\"margin-bottom:8px\">※ この表は本数ごとに<b>風袋計算と同じ計算</b>をしています。「風袋」は EX-DRY を含む\
             \u{20}<b>9 項目の合計</b>、「梱包高さ」は樹脂パレットと<b>ハードボード 2.35mm×2 を加えて</b> 10mm 単位で切り上げた値です(風袋計算の画面と同じ値になります)。\
             <br>(VBA の羅列計算は 8 項目・ハードボード無しの別の計算でしたが、2026.09 に風袋計算へそろえました。以前この注記は古い説明のままでした)</div>{tools}\
             <div class=\"scroll\"><table class=\"tbl\"><thead><tr>{heads}</tr></thead><tbody>{rows}</tbody></table></div>{}",
            if info.stale { material_stop(&info.material, ".scroll") } else { String::new() }, ev(&data["width"]), material_line(&data["material"]),
            missing_box(&missing), today_foot(&footer));
        self.shell("羅列計算", &body, Frame {
            nav: "list", script: if print && !info.stale { self.autoprint() } else { String::new() }, print_only: print,
            blocked: on(info.stale && print, blocked_text(&info)),
        })
    }

    // ============================================================ 計算内訳
    pub fn breakdown(&self, coil: Option<i64>) -> Html {
        let wf = &self.p.wf;
        let data: BTreeMap<i64, J> = wf.store.all_tare()?.into_iter().collect();
        let Some(first) = data.keys().next().copied() else {
            return self.shell("計算内容", "<div class=\"card\"><h2>計算内容（表記用）</h2><div class=\"empty\">計算結果がありません。「重量計算_DB」を実行してください。</div></div>",
                              Frame { nav: "breakdown", ..Frame::default() });
        };
        let coil = coil.filter(|c| data.contains_key(c)).unwrap_or(first);
        let p = &data[&coil];
        let rows: String = [("ピン", "PI"), ("チップボール", "TIP"), ("ストレッチフィルム", "SUT"), ("エサフォーム", "ESA"), ("ポリシート", "POR"), ("ハードボード", "HB"),
                            ("樹脂パレット", "PAR"), ("PETバンド", "PET"), ("EX-DRY", "DRY"), ("NW", "NW"), ("風袋", "HU"), ("GW", "GW")].iter().map(|(name, key)| {
            format!("<tr><th>{}</th><td class=\"v\">{}</td><td class=\"f\">{}</td></tr>", esc(name), ev(&p["display"][*key]),
                    ev(&p["breakdown"][format!("{key}siki")]).replace('\n', "<br>"))
        }).collect();
        let tabs: Vec<String> = data.iter().map(|(k, v)| format!(
            "<a class=\"btn {}\" style=\"width:auto;display:inline-block\" {}href=\"{}/breakdown?coil={k}\">{}</a>",
            if *k == coil { "btn-primary" } else { "btn-link" }, on(*k == coil, "aria-current=\"page\" "), self.p.site.base, ev(&v["title"]))).collect();
        let diff = &p["coilHeightDiffMm"];
        let diff_note = if diff.is_null() || diff == "" || diff == "0.0" { String::new() } else {
            format!("<div class=\"hint note-diff\">コイルの積み高さ <b>{}mm</b> に対し、胴巻きハードボードの高さは <b>{}mm</b>（<b>{}mm 低い</b>）。<br>\
                     バンドの締結代ぶん低くしています。</div>", ev(&p["coilHeightMm"]), ev(&p["coilHeightHbMm"]), ev(diff))
        };
        // 計算したときの資材マスタの時点と、いまのマスタと違う資材
        let mat = wf.store.kv(TARE_MATERIAL)?;
        let mut note = String::new();
        if truthy(&mat) {
            note = format!("<div class=\"hint\">計算したときの資材マスタ: {} {}時点{}　計算: {}</div>", ev(&mat["label"]), esc(&when_of(&mat)),
                           on(truthy(&mat["stale"]), "(古い内容)"), ev(&mat["calcAt"]));
        }
        let used = &wf.store.kv(TARE_INPUTS)?["material"];
        if let Some(now) = used.get("hash").filter(|h| truthy(h)).and_then(|_| wf.material_now()).filter(|now| now["hash"] != used["hash"]) {
            let diffs: Vec<String> = material_diff(&used["values"], &now["values"]).iter().map(|d| esc(d)).collect();
            note += &format!("<div class=\"card stalebox\"><b>いまの資材マスタと違う資材があります。</b>この画面の重量・計算式は計算したときの資材重量です。\
                              下の「資材マスタ」はいまの内容です。<br>{}<br>ラベル・風袋計算の印刷は止めています。メイン画面で「計算」を実行してください。</div>", diffs.join("<br>"));
        }
        let body = format!(
            "<div class=\"card\"><h2>計算内容（表記用）— {}</h2>{note}<div class=\"hint\">巾 {}mm / 外径 {} / 半径 {} / 外周 {}m / コイル高さ {}mm / 梱包高さ {}mm / HBフラグ {}</div>\
             {diff_note}<div class=\"btn-row no-print\">{}</div><table class=\"tbl\"><thead><tr><th>資材</th><th>重量(kg)</th><th>計算式</th></tr></thead><tbody>{rows}</tbody></table></div>\
             <div class=\"card\"><h2>資材マスタ（いまの内容）</h2><div id=\"matList\" class=\"hint\">読込中…</div></div>",
            ev(&p["title"]), ev(&p["width"]), ev(&p["tempDiameter"]), ev(&p["halfDiameter"]), ev(&p["gai"]), ev(&p["coilHeightMm"]), ev(&p["taDisplay"]), ev(&p["hbFlag"]),
            tabs.join(" "));
        self.shell("計算内容", &body, Frame { nav: "breakdown", script: self.template("_breakdown_script.html")?, ..Frame::default() })
    }

    // ============================================================ ラベル台紙
    fn label_list(&self, print: bool) -> Html {
        let (wf, base) = (&self.p.wf, &self.p.site.base);
        wf.refresh_label_sheets(true);
        let (master, info) = (wf.master(), wf.calc_stale(None)?);
        let mut rows = String::new();
        for c in master.all() {
            let h = wf.store.header(c.ob_idx)?;
            let filled = !h.kensa_no.is_empty() || !h.weight.is_empty();
            let print = match (filled, info.stale) {
                (false, _) => String::new(),
                (_, true) => " / <span class=\"off\">印刷（停止中）</span>".into(),
                _ => format!(" / <a href=\"{base}/labels/print?ob={}\" target=\"_blank\" rel=\"noopener\">印刷</a>", c.ob_idx),
            };
            rows += &format!("<tr><td>{}</td><td>{}{}</td><td>{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td><td>{}</td><td class=\"num\">{}</td><td>{}</td>\
                              <td><a href=\"{base}/labels?ob={}\">表示</a>{print}</td></tr>",
                             c.ob_idx, esc(&c.size_cell_label), on(master.is_extra(c.ob_idx), " <span class=\"tag-extra\" title=\"設定の「サイズ」から足したサイズ\">追加</span>"),
                             esc(&c.kataban), c.data_row, c.extra_row, esc(&h.kensa_no), esc(&weight_text(&h.weight)?), esc(&h.updated_at), c.ob_idx);
        }
        let mut warn = String::new();
        if info.input {
            warn += &format!("<div class=\"card stalebox\"><b>入力が変わっています。印刷を止めています。</b>ラベルの <b>本数・高さ・NW・GW</b> は前回「計算」したときのものです。\
                              <a href=\"{base}/\">メイン画面</a>で「計算」を実行してください。</div>");
        }
        if !info.material.is_empty() {
            warn += &format!("<div class=\"card stalebox\"><b>資材重量が計算のあとに変わりました。印刷を止めています。</b><br>{}<br>\
                              <a href=\"{base}/\">メイン画面</a>で「計算」を実行してください。</div>", esc(&info.material));
        }
        let body = format!("{warn}<div class=\"card\"><h2>ラベル台紙一覧</h2><table class=\"tbl\"><thead><tr><th>obIdx</th><th>シート名</th><th>型番</th><th>データ行</th><th>追加行</th>\
                            <th>検査番号</th><th>重量</th><th>更新</th><th></th></tr></thead><tbody>{rows}</tbody></table></div>{}", self.size_howto());
        self.shell("ラベル台紙", &body, Frame { nav: "labels", print_only: print, ..Frame::default() })
    }

    /// 台紙の一覧。`obs` があれば、その台紙の中身
    pub fn labels(&self, obs: &[i64], print: bool) -> Html {
        if obs.is_empty() {
            return self.label_list(print);
        }
        let mut sections = String::new();
        for ob in obs {
            let v = self.p.wf.label_view(*ob)?;
            if !truthy(&v) {
                continue;
            }
            let name = ev(&v["config"]["sheetName"]);
            if list(&v["labels"]).is_empty() {
                sections += &format!("<div class=\"card\"><h2>{name}</h2><div class=\"empty\">この台紙にはまだ転記されていません。</div></div>");
                continue;
            }
            let labels: String = list(&v["labels"]).iter().map(|l| format!(
                "<div class=\"lbl\"><div class=\"bc\">{}</div>{}<div class=\"bc\">{}</div><div class=\"cellref\">行{} / {}面 ({})</div></div>",
                ev(&l["barcodeKataban"]), label_rows(&ev(&l["kensaNo"]), &ev(&l["coilNo"]), &ev(&l["kataban"]), &ev(&l["weight"]), &ev(&l["unit"])),
                ev(&l["barcodeKensa"]), ev(&l["baseRow"]), ev(&l["side"]), ev(&l["cells"]["coilNo"]))).collect();
            let coils: String = list(&v["coilInfo"]).iter().map(|c| format!(
                "<tr><td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td></tr>",
                ev(&c["row"]), ev(&c["coilH"]), ev(&c["ta"]), ev(&c["nw"]), ev(&c["gw"]))).collect();
            let kataban = Some(ev(&v["printHeader"]["kataban"])).filter(|k| !k.is_empty()).unwrap_or_else(|| "空(刷りません)".into());
            sections += &format!("<div class=\"card\"><h2>{name}（検番 {} / 重量 {}kg / 型番 {kataban}）</h2><table class=\"tbl\" style=\"max-width:520px\"><thead><tr><th>行</th>\
                                  <th>本数</th><th>高さ</th><th>NW</th><th>GW</th></tr></thead><tbody>{coils}</tbody></table><div class=\"labelsheet\">{labels}</div></div>",
                                 ev(&v["header"]["kensaNo"]), ev(&v["printHeader"]["weight"]));
        }
        let base = &self.p.site.base;
        let tools = if print { String::new() } else {
            format!("<div class=\"btn-row no-print\" style=\"margin-bottom:10px\"><a class=\"btn\" href=\"{base}/labels/print?ob={}\" target=\"_blank\" rel=\"noopener\">\
                     印刷ビューを開く</a><a class=\"btn\" href=\"{base}/labels\">一覧へ戻る</a></div>", join_obs(obs))
        };
        self.shell("ラベル台紙", &(tools + &sections), Frame {
            nav: "labels", script: if print { self.autoprint() } else { String::new() }, print_only: print, ..Frame::default()
        })
    }

    // ============================================================ ラベル印刷(実寸)
    fn stock(&self) -> LabelStock {
        let cfg = self.p.wf.cfg();
        get_stock(&cfg.label_stock_path(), cfg.text("label_stock_id"))
    }
    /// フォントで出す設定なら (フォント名, 使うファイル)
    fn barcode_font(&self) -> Option<(String, Option<PathBuf>)> {
        let cfg = self.p.wf.cfg();
        let family = cfg.text("barcode_font_family").to_string();
        (cfg.text("barcode_mode") == "font").then(|| {
            let file = BC::pick_font_file(&BC::list_fonts(&cfg.fonts_dir()), &family).map(|n| cfg.fonts_dir().join(n));
            (family, file)
        })
    }
    /// 同梱フォントを読み込む CSS。無ければ、文字のまま刷られることを知らせる
    fn barcode_css(&self) -> String {
        let cfg = self.p.wf.cfg();
        if cfg.text("barcode_mode") != "font" {
            return String::new();
        }
        let family = cfg.text("barcode_font_family").replace('"', "");
        let fonts = BC::list_fonts(&cfg.fonts_dir());
        if let Some(file) = BC::pick_font_file(&fonts, &family) {
            return format!("<style>@font-face{{font-family:\"{}\";src:url(\"{}/fonts/{}\") format(\"truetype\");font-display:block;}}</style>",
                           BC::css_family_name(&family), self.p.site.base, BC::css_url_path(file));
        }
        let message = if fonts.is_empty() { "バーコードフォントが配置されていません".into() } else {
            let have: Vec<&str> = fonts.iter().map(|(file, name)| if name.is_empty() { file } else { name }.as_str()).collect();
            format!("フォント「{family}」が見つかりません（配置済: {}）", have.join("／"))
        };
        format!("<div class=\"card no-print warn\"><b>{}</b><br>このままでは <code>*...*</code> の文字列がそのまま印刷されます。\
                 設定でバーコードの出し方を「SVG」に戻すか、assets/fonts にフォントを置いてください。</div>\
                 <style>.bcfont{{outline:0.2mm dashed #b3261e;color:#b3261e}}</style>", esc(&message))
    }

    pub fn label_print(&self, obs: &[i64], guides: bool) -> Html {
        let (wf, base) = (&self.p.wf, &self.p.site.base);
        let (stock, cal) = (self.stock(), calibration(wf));
        let (mut blocks, mut info, mut no_kataban) = (vec![], Stale::default(), vec![]);
        for ob in obs {
            let v = wf.label_view(*ob)?;
            if !truthy(&v) || list(&v["labels"]).is_empty() {
                continue;
            }
            info.input |= v["staleInput"] == true;
            if info.material.is_empty() {
                info.material = v["staleMaterial"].as_str().unwrap_or("").into();
            }
            if v["katabanMissing"] == true {
                let name = py_or_empty(&v["printHeader"]["sizeName"]);
                no_kataban.push(if name.is_empty() { ob.to_string() } else { name });
            }
            let labels = list(&v["labels"]).iter().map(|l| ["kensaNo", "coilNo", "kataban", "weight", "barcodeKataban", "barcodeKensa"].iter()
                .map(|k| (k.to_string(), l[*k].clone())).collect()).collect();
            blocks.push(Block { header: v["printHeader"].as_object().cloned().unwrap_or_default(), labels });
        }
        if blocks.is_empty() {
            return self.shell("ラベル印刷", "<div class=\"card\"><h2>ラベル印刷</h2><div class=\"empty\">印刷するラベルがありません。メイン画面で「重量反映」を実行してください。</div></div>",
                              Frame { nav: "labels", print_only: true, ..Frame::default() });
        }
        info.stale = info.input || !info.material.is_empty();
        let stale = info.stale || !no_kataban.is_empty();
        let mut note = String::new();
        if info.input {
            note += &input_stop("ヘッダー帯の <b>本数・高さ・NW・GW</b> は「計算」を押したときのものです。検番・重量だけが新しくなっています。", ".sheet");
        }
        if !info.material.is_empty() {
            note += &material_stop(&info.material, ".sheet");
        }
        let mut reason = stop_reason(&info);
        if !no_kataban.is_empty() {
            let why = format!("型番が空です({})。ラベル台紙一覧と size_master.json の型番が両方とも空なので、印刷を止めています。", no_kataban.join("、"));
            note += &stop_print("型番が空です。印刷を止めています。", &format!("{}<br><b>設定 → マスタ管理の「ラベル台紙一覧」で型番を入れてください。</b>", esc(&why)), ".sheet",
                                "型番が空のため、印刷できません。<br>ラベル台紙一覧で型番を入れてから印刷してください。");
            reason += &format!("{}型番が空なので、印刷を止めた({why})", on(!reason.is_empty(), " / "));
        }
        let ob_text = join_obs(obs);
        if stale && !guides {
            wf.record_print("/labels/print", &[("ob".into(), ob_text.clone())], true, &reason)?;
        }
        let blocked = if info.stale { blocked_text(&info) } else { on(stale, KATABAN_BLOCKED) };
        let font = self.barcode_font();
        let pages = render_blocks(&stock, &blocks, &Style { cal, guides, font: font.as_ref().map(|(name, file)| (name.as_str(), file.as_deref())) })?;
        let button = if stale { format!("<button class=\"btn\" disabled title=\"{}\">印刷する（停止中）</button>", esc(blocked)) } else {
            "<button class=\"btn\" onclick=\"window.print()\">印刷する</button>".into()
        };
        let head = format!(
            "<div class=\"card no-print preview-note\"><h2>ラベル印刷（実寸）</h2><p class=\"hint\">台紙: <b>{}</b>　ラベル {:.2}×{:.2}mm　ピッチ {:.2}×{:.2}mm　\
             {} 枚 / 1シート {} 枚（ヘッダー帯 {} 段 + ラベル {} 段）</p><p class=\"hint\">位置: {}</p>\
             <p class=\"hint\"><b>印刷画面は何も変えずに、そのまま「印刷」で大丈夫です</b>（倍率「実際のサイズ」・余白「なし」が最初から選ばれています）。<br>\
             刷ったものがラベルからずれるときは<a href=\"{base}/labels/calibration\">位置合わせ</a>で一度だけ直してください\
             （「左へ 2.5mm ずれている」のように入れるだけ。以後ずっと効きます）。</p>{}<div class=\"btn-row\">{button}\
             <a class=\"btn\" href=\"{base}/labels/print?ob={ob_text}&guides=1\">枠線を表示して確認</a><a class=\"btn\" href=\"{base}/labels/calibration\">位置合わせ（試し刷り）</a></div></div>",
            esc(&stock.name), stock.label_w, stock.label_h, stock.pitch_x, stock.pitch_y, blocks.iter().map(|b| b.labels.len()).sum::<usize>(), stock.per_page(),
            stock.header_rows, stock.label_rows, label_align::describe(cal, true), material_line(&wf.store.kv(TARE_MATERIAL)?));
        self.shell("ラベル印刷", &format!("{note}{head}{}{pages}", self.barcode_css()), Frame { nav: "labels", print_only: true, blocked, ..Frame::default() })
    }

    /// 試し刷りで位置を合わせる
    pub fn label_calibration(&self) -> Html {
        let (stock, cal) = (self.stock(), calibration(&self.p.wf));
        let sheet = render_ruler_page(&stock, cal).replacen("<section class=\"sheet ruler\"", "<section id=\"calSheet\" data-live class=\"sheet ruler\"", 1);
        let measured: Vec<f64> = list(&stock.measured["pitchYSamplesMm"]).iter().filter_map(J::as_f64).collect();
        let measured = if measured.is_empty() { String::new() } else {
            format!("<p class=\"hint\">Excel 台紙から採寸した行間隔は {:.2}〜{:.2}mm とばらついていました（手調整の累積）。ここでは等ピッチで組んでいます。</p>",
                    measured.iter().copied().fold(f64::INFINITY, f64::min), measured.iter().copied().fold(f64::NEG_INFINITY, f64::max))
        };
        let info = format!(
            "<details class=\"card no-print caldetails\" id=\"calInfo\" data-live><summary>台紙の寸法</summary><p class=\"hint\">台紙: <b>{}</b>{}<br>\
             ラベル {:.2}×{:.2}mm　ピッチ {:.2}×{:.2}mm　原点 ({:.2}, {:.2})　1ページ {} 枚<br>補正の数値: X {:+.2}mm / Y {:+.2}mm / 倍率 {:.2}%</p>{measured}</details>",
            esc(&stock.name), if stock.note.is_empty() { String::new() } else { format!("　{}", esc(&stock.note)) }, stock.label_w, stock.label_h,
            stock.pitch_x, stock.pitch_y, stock.origin_x, stock.origin_y, stock.per_page(), cal.offset_x, cal.offset_y, cal.scale_pct);
        let text = self.template("_calibration.html")?;
        let text = text.trim_end_matches('\n').replace("{{state}}", &label_align::describe(cal, true))
            .replace("{{span}}", &format!("{SPAN_MM:.0}")).replace("{{cross}}", &format!("{CROSS_MM:.0}"));
        self.shell("ラベル位置合わせ", &format!("{text}{info}{sheet}"), Frame { nav: "labels", script: self.template("_calibration_script.html")?, print_only: true, ..Frame::default() })
    }

    // ============================================================ 全サイズ
    pub fn all_size(&self) -> Html {
        let wf = &self.p.wf;
        wf.refresh_sizes(false);
        wf.all_size.refresh();
        let st = wf.all_size.state(&wf.store)?;
        let of = |k: &str| st.get(k).map_or(String::new(), ev);
        let combo = st.get("comboText").map_or(String::new(), py_or_empty);
        // 2ケタ/3ケタは、決定したあとだけ印が付く
        let digit = st.get("threeDigit").and_then(J::as_bool);
        let three = digit == Some(true);
        let wanted = wf.cfg().names("visible_sizes").iter().any(|x| !strip(x).is_empty());
        let allow: Option<Vec<_>> = wanted.then(|| self.visible_bases().iter().map(|b| dims_of(b)).collect());
        let options: String = wf.all_size.master().rows.iter()
            .filter(|r| r.name == combo || allow.as_ref().is_none_or(|a| a.contains(&dims_of(&r.name))))
            .map(|r| format!("<option value=\"{}\"{}>{}（{}）{}</option>", esc(&r.name), on(r.name == combo, " selected"), esc(&r.name), esc(&r.kataban),
                             if r.note.is_empty() { String::new() } else { format!("　{}", esc(&r.note)) })).collect();
        let mut sheets = String::new();
        if !combo.is_empty() {
            for name in sheet_names(&combo) {
                sheets += &sheet_card(&name, &wf.all_size.sheet(&wf.store, &name)?);
            }
            sheets = format!("<div class=\"report-head\"><div class=\"ttl\">反映値</div><div class=\"report-meta\">{}　{}</div></div><div class=\"blocks\">{sheets}</div>",
                             of("katabanLabel"), of("countLabel"));
        }
        let radio = |value: u8, want: bool| format!(
            "        <label style=\"display:flex;gap:4px;align-items:center;color:var(--ink)\">\n          <input type=\"radio\" name=\"asDigit\" value=\"{value}\" {}>{value}ケタ</label>\n",
            on(digit == Some(want), "checked"));
        let weight = |id: &str, key: &str, label: &str| format!(
            "    <label>重量 {label}\n      <input type=\"text\" id=\"{id}\" value=\"{}\" inputmode=\"decimal\" data-filter=\"num\"></label>\n", of(key));
        // 決定・サイズ選択・クリアのあとは、この枠をその場で差し替える(data-live)
        let body = format!("<div id=\"allSize\" data-live>\n<div class=\"card\" data-unsaved=\"全サイズの入力(「決定」を押していない)\">\n  <h2>テスラ全サイズ</h2>\n  \
<div class=\"inputs-3\">\n    <label>サイズ選択（型番マスタ）\n      <select id=\"asCombo\"><option value=\"\">（選択してください）</option>{options}</select>\n    </label>\n    \
<label>検番\n      <input type=\"text\" id=\"asKen\" value=\"{}\"\n             data-max=\"7\" inputmode=\"latin\" data-filter=\"alnum\" autocomplete=\"off\" placeholder=\"例: N6X0945\">\n    </label>\n    \
<div>\n      <span class=\"cap\">コイル副番</span>\n      <div style=\"display:flex;gap:14px;padding-top:4px\">\n{}{}      </div>\n    </div>\n  </div>\n  \
<p class=\"hint\">例：1-1→2ケタ　例：2-2-1→3ケタ</p>\n\n  <div class=\"inputs-3\" style=\"margin-top:8px\">\n{}{}    <div></div>\n  </div>\n  \
<div class=\"inputs-3\" id=\"asW45\"{}>\n{}{}    <div></div>\n  </div>\n\n  <div class=\"btn-row\" style=\"margin-top:10px\">\n    \
<button type=\"button\" class=\"btn btn-primary\" id=\"asSubmit\">決定</button>\n    <button type=\"button\" class=\"btn\" id=\"asPrint\">印刷</button>\n    \
<button type=\"button\" class=\"btn btn-danger\" id=\"asClear\">クリア</button>\n  </div>\n</div>\n{sheets}\n</div>\n",
            of("kensaNo"), radio(2, false), radio(3, true), weight("asW1", "w1", if three { "丈1-1-?" } else { "丈1" }), weight("asW2", "w2", if three { "丈2-1-?" } else { "丈2" }),
            on(!three, " style=\"opacity:.4\""), weight("asW4", "w4", "1-2-?"), weight("asW5", "w5", "2-2-?"));
        self.shell("全サイズ", &body, Frame { nav: "all", script: self.template("_all_size_script.html")?, ..Frame::default() })
    }

    pub fn all_size_print(&self, combo: &str) -> Html {
        let wf = &self.p.wf;
        let frame = || Frame { nav: "all", print_only: true, ..Frame::default() };
        if combo.is_empty() {
            return self.shell("全サイズ印刷", "<div class=\"empty\">サイズが指定されていません。</div>", frame());
        }
        // 決定したときに控えた型番で刷るので、そのあと型番マスタが変わっていたら刷らせない
        let drift = wf.all_size.kataban_drift(&wf.store, combo)?;
        let font = self.barcode_font();
        let (w, h) = ALL_SIZE_BARCODE;
        let bar = |text: String| format!("<div class=\"bc\">{}</div>", match &font {
            Some((family, file)) => BC::font_html(&text, w, h, family, BC::TEXT_MM, file.as_deref()),
            None => BC::svg(&text, w, h, BC::TEXT_MM).unwrap_or_else(|why| {
                log::warn("modules.packing_pena_label.app.services.label_sheet", &format!("バーコードを描けません: {}", why.0));
                format!("<span class=\"bcerr\">{}</span>", esc(&text))
            }),
        });
        let mut blocks = String::new();
        for name in sheet_names(combo) {
            let data = wf.all_size.sheet(&wf.store, &name)?;
            let of = |k: &str| data.get(k).map_or(String::new(), py_or_empty);
            if of("weightTop").is_empty() && of("weightBottom").is_empty() {
                continue;
            }
            let cells = cells_of(&data);
            let (top, bottom) = blocks_in_area(&of("printArea"));
            let (ken, kataban) = (of("kensaNo"), of("kataban"));
            let mut labels = String::new();
            for (rows, weight, size, inside) in [(SUB_ROWS[0], of("weightTop"), of("sizeTop"), top), (SUB_ROWS[1], of("weightBottom"), of("sizeBottom"), bottom)] {
                if weight.is_empty() || !inside {
                    continue;
                }
                for at in rows.iter().flat_map(|r| SUB_COLS.map(|c| (*r, c))) {
                    let Some(sub) = cells.get(&at).filter(|s| !s.is_empty()) else { continue };
                    labels += &format!("<div class=\"lbl\">{}{}{}<div class=\"cellref\">{}</div></div>", bar(format!("*{kataban}*")),
                                       label_rows(&esc(&ken), &esc(sub), &esc(&kataban), &esc(&weight_text(&weight)?), "kg"),
                                       bar(format!("*{ken}{sub} {weight}*")), esc(&size));
                }
            }
            let area = Some(of("printArea")).filter(|a| !a.is_empty()).unwrap_or_else(|| "なし".into());
            blocks += &format!("<div class=\"card\"><h2>{}（印刷範囲 {}）</h2><div class=\"labelsheet\">{labels}</div></div>", esc(&name), esc(&area));
        }
        if blocks.is_empty() {
            return self.shell("全サイズ印刷", "<div class=\"empty\">重量インプットがありません。</div>", frame());
        }
        let mut note = String::new();
        if !drift.is_empty() {
            note = stop_print("型番マスタが変わりました。印刷を止めています。",
                              &format!("{}<br>このまま刷ると<b>前の型番のラベル</b>になります。<b>全サイズの画面で「決定」し直してください。</b>", esc(&drift)), ".labelsheet",
                              "型番マスタが変わったため、印刷できません。<br>全サイズの画面で「決定」し直してから印刷してください。");
            wf.record_print("/all-size/print", &[("combo".into(), combo.into())], true, &format!("型番マスタが決定のあとに変わったので、印刷を止めた({drift})"))?;
        }
        self.shell("全サイズ印刷", &format!("{note}{}{blocks}", self.barcode_css()), Frame {
            script: if drift.is_empty() { self.autoprint() } else { String::new() }, blocked: on(!drift.is_empty(), ALLSIZE_BLOCKED), ..frame()
        })
    }

    /// 台紙の一覧の下に出す「新しいサイズを足すには」
    fn size_howto(&self) -> String {
        let (wf, master) = (&self.p.wf, self.p.wf.master());
        let why = master_admin::why_not(&wf.db_path());
        let can = if why.is_empty() { "<p class=\"okbox\">このPCからサイズを足せます(資材マスタ: SQLite)。</p>".into() } else {
            format!("<p class=\"warnbox\">いまこのPCからはサイズを足せません: {}</p>", esc(&why))
        };
        let added: Vec<String> = master.all().filter(|c| master.is_extra(c.ob_idx) && c.ob_idx % 2 == 1).map(|c| esc(&c.base_name)).collect();
        let have = if added.is_empty() { "まだ足したサイズはありません。".into() } else { format!("足したサイズ: {}", added.join("、")) };
        format!("<details class=\"card howto\" id=\"sizeHowto\"><summary>新しいサイズを足すには</summary><ol class=\"howto-steps\">\
                 <li>下の <b>「設定の「サイズ」を開く」</b> を押す(左のタブの「設定」→「サイズ」と同じ)。</li>\
                 <li>設定の <b>「合言葉」</b> のタブで合言葉を入れる(サイズを足す・出すサイズを変えるときに要ります。入れずに押すとその場で聞きます)。</li>\
                 <li>「新しいサイズを足す」に <b>厚み(mm)・巾(mm)・型番</b> を入れて <b>「サイズを足す」</b>。記号・備考は任意(備考は指定サイズの画面に赤字で出ます)。</li>\
                 <li>足したサイズは、この一覧に <b>丈1・丈2 の 2 行</b>(台紙番号 15 から)で出て、指定サイズの画面で選べます。足した PC ではそのまま画面に出ます。<b>ほかの PC</b> は\
                 設定の「サイズ」の「出すサイズ」でチェックを入れてください。</li>\
                 <li>全サイズの画面の一覧にも出すときは、<b>型番マスタ</b>(表「型番」か型番マスタ CSV)にも同じサイズを足してください(足せば再起動しなくても出ます)。</li></ol>\
                 <p class=\"hint\">足したサイズは共有の資材マスタ(表「{}」)に書くので、全ラインで使えます。巾は積み高さ・NW/GW・HB の計算に使います(巾 53.5mm なら 11 本 / 10 本で HB590 / HB530)。\
                 <b>サイズ(厚み・巾)はあとから直せません</b>。間違えたときは「出すサイズ」のチェックを外して足し直します。型番・記号・備考は設定の「マスタ管理」で直せます。</p>{can}\
                 <p class=\"hint\">{have}</p><div class=\"btn-row\"><a class=\"btn btn-primary\" href=\"{}/settings#sizes\">設定の「サイズ」を開く</a></div></details>",
                esc(TABLE_NAME), self.p.site.base)
    }
}

pub(super) fn list(v: &J) -> &[J] {
    v.as_array().map_or(&[], Vec::as_slice)
}
/// サイズ名(丈1・丈2 で2つずつあるのを1つに)
pub(super) fn known_sizes(master: &super::size_master::SizeMaster) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for c in master.all() {
        if !out.contains(&c.base_name) {
            out.push(c.base_name.clone());
        }
    }
    out
}
pub(super) fn port_text(port: i64) -> String {
    if port == 0 { "なし（デスクトップ版）".into() } else { port.to_string() }
}
pub(super) fn calibration(wf: &Workflow) -> Calibration {
    let cfg = wf.cfg();
    Calibration { offset_x: cfg.float("label_offset_x_mm", 0.0), offset_y: cfg.float("label_offset_y_mm", 0.0), scale_pct: cfg.float("label_scale_pct", 100.0) }
}
fn printbar(title: &str, blocked: &str) -> String {
    let button = if blocked.is_empty() { "<button type=\"button\" class=\"btn btn-primary\" data-print-now>印刷する</button>".into() } else {
        format!("<button type=\"button\" class=\"btn btn-primary\" disabled title=\"{}\">印刷する（停止中）</button>", esc(blocked))
    };
    format!("<div class=\"printbar\"><span class=\"printbar-title\">印刷用のタブ: {}</span>{button}<button type=\"button\" class=\"btn\" data-close-tab>このタブを閉じる</button></div>", esc(title))
}
fn missing_box(missing: &[String]) -> String {
    if missing.is_empty() { String::new() } else {
        format!("<div class=\"warnbox\">資材マスタに存在しない資材があり、0kg として計算しています: <b>{}</b></div>", esc(&missing.join("、")))
    }
}
fn report_head(title: &str, st: &FormState) -> String {
    format!("<div class=\"report-head\"><div class=\"ttl\">{}</div><div class=\"report-meta\">検査番号: <b>{}</b>　ｺｲﾙｻｲｽﾞ: {}　チップボール: {}</div></div>",
            esc(title), esc(&st.lbl_kensa_no), esc(&joined(&[&st.lbl_size1, &st.lbl_size2], " / ")), esc(&st.tip))
}
/// 本数・NW・GW・高さの欄
fn take_rows(slots: [usize; 2], st: &FormState) -> String {
    let of = |four: &super::form::Four, slot: usize| esc(&four[slot - 1]);
    slots.iter().enumerate().map(|(i, s)| format!(
        "<div class=\"pack\"><div class=\"plab\">{}梱包目</div><label><span class=\"cap\">積み本数</span><input type=\"text\" id=\"coilH{s}\" data-filter=\"coil\" value=\"{}\" inputmode=\"numeric\"></label>\
         <div><span class=\"cap\">NW</span><div class=\"out\" id=\"nw{s}\">{}</div></div><div><span class=\"cap\">GW</span><div class=\"out\" id=\"gw{s}\">{}</div></div></div>\
         <div class=\"pack\"><div class=\"plab\"></div><div></div><div></div><div><span class=\"cap\">高さ(mm)</span><div class=\"out\" id=\"ta{s}\">{}</div></div></div>",
        i + 1, of(&st.coil_h, *s), of(&st.nw, *s), of(&st.gw, *s), of(&st.ta, *s))).collect::<Vec<_>>().join("\n")
}
/// ラベル1枚の、バーコードの間の4行(値はもう画面に出せる形)
fn label_rows(ken: &str, coil: &str, kataban: &str, weight: &str, unit: &str) -> String {
    let row = |k: &str, v: &str, more: &str| format!("<div class=\"row\"><span class=\"k\">{k}</span><span class=\"v\">{v}</span>{more}</div>");
    let side = |v: &str| format!("<span class=\"v\" style=\"flex:0 0 auto\">{v}</span>");
    row("P.N.", "SEALING PLATE", "") + &row("L.C.", ken, &side(coil)) + &row("P", kataban, "") + &row("Q", weight, &side(unit))
}
/// 全サイズの台紙1枚の、いまの反映値
fn sheet_card(name: &str, data: &J) -> String {
    if !truthy(data) {
        return format!("<div class=\"block\"><h3>{}</h3><div class=\"empty\">未作成</div></div>", esc(name));
    }
    let cells = cells_of(data);
    let cell = |r: i64, c: i64| cells.get(&(r, c)).cloned().unwrap_or_default();
    let subs: String = ["上段", "下段"].iter().zip(SUB_ROWS).map(|(block, rows)| {
        let [left, right] = SUB_COLS.map(|c| rows.map(|r| cell(r, c)).join(" "));
        format!("<tr><th>{block}</th><td class=\"mono\">{}</td><td class=\"mono\">{}</td></tr>", esc(&left), esc(&right))
    }).collect();
    let two = |label: &str, col: i64| format!("<tr><th>{label}</th><td colspan=\"2\">{} / {}</td></tr>", esc(&cell(HEAD_ROWS[0], col)), esc(&cell(HEAD_ROWS[1], col)));
    let area = data.get("printArea").map_or(String::new(), py_or_empty);
    format!("<div class=\"block\"><h3>{}　<span style=\"font-weight:400\">印刷範囲 {}</span></h3><table><tbody>{}{}{}<tr><th>型番</th><td colspan=\"2\">{}</td></tr>\
             <tr><th></th><th>左面 副番</th><th>右面 副番</th></tr>{subs}</tbody></table></div>",
            esc(name), esc(if area.is_empty() { "（なし）" } else { &area }), two("検査番号", COL_KEN), two("サイズ", COL_SIZE), two("重量", COL_WEIGHT), esc(&cell(4, 4)))
}

