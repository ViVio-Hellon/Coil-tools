//! 設定・計算と印刷の記録・診断の画面(ペ3・ペ4。元: `routes/pages.py`)

use std::path::Path;

use chrono::Local;
use serde_json::Value as J;

use super::config::Config;
use super::material_repo::ACCDB_NAME;
use super::pages::{ev, in_order, known_sizes, list, on, port_text, Frame, Html, Pages};
use super::size_extra::TABLE_NAME;
use super::workflow::{KIND_MATERIAL, KIND_PRINT, KIND_STOPPED};
use super::{csv_sample, distribution, html_escape as esc, master_admin as admin, record, settings, truthy};
use crate::log_distribution::SETTINGS_NAME;
use crate::pyjson::py_str;
use crate::pynum::{repr, strip};
use crate::storage_places as places;

const GROUPS: [&str; 5] = ["参照先（外部ファイル）", "マスタの差し替え", "ラベル印刷", "動作（Access(.accdb) → SQLite(.sqlite3) 移行）", "起動（変更後に再起動が必要）"];
/// 統合ツールが決めるので、ここでは扱わない項目
const OWNED: &str = "使用ポートはコイル梱包ツール(統合アプリ)の config/app.json で決まります。";
const NOWRAP: &str = "<td class=\"nowrap\">";

/// 保存先の札
fn badge(kind: &str) -> String {
    format!("<span class=\"where where-{}\">{}</span>", esc(kind), esc(places::badge(kind)))
}
/// 巾の表示(53.5 → 53.5、45 → 45.0)
fn width(mm: f64) -> String {
    if mm % 1.0 == 0.0 { return format!("{mm:.1}"); }
    format!("{mm:.2}").trim_end_matches('0').trim_end_matches('.').to_string()
}
fn or<'a>(text: &'a str, other: &'a str) -> &'a str {
    if text.is_empty() { other } else { text }
}
/// 理由があるときだけ箱に入れる
fn boxed(class: &str, before: &str, why: &str) -> String {
    if why.is_empty() { String::new() } else { format!("<div class=\"{class}\">{before}{}</div>", esc(why)) }
}

impl Pages<'_> {
    // ============================================================ 設定
    pub fn settings(&self) -> Html {
        let cfg = self.p.wf.cfg();
        let items = settings::describe(&cfg);
        let mut blocks = String::new();
        for group in GROUPS {
            // テストモードは「合言葉」のタブに置く
            let fields: String = items.iter().filter(|i| i.spec.group == group && i.spec.key != "test_mode").map(|i| self.setting_field(i)).collect();
            if !fields.is_empty() {
                blocks += &format!("<div class=\"card\" data-unsaved=\"設定: {0}(保存していない欄)\"><h2>{0} {1}</h2><div class=\"setgrid\">{fields}</div></div>",
                                   esc(group), badge("local"));
            }
        }
        blocks += &format!("<div class=\"card\"><h2>コイル梱包ツールで決まる項目</h2><ul class=\"hint\"><li>{}</li></ul></div>", esc(OWNED));
        let test = cfg.flag("test_mode");
        let password = format!(
            "<div class=\"card\"><h2>合言葉</h2><div class=\"pwrow\"><label for=\"setPassword\">合言葉</label>\
             <input type=\"password\" id=\"setPassword\" autocomplete=\"off\" placeholder=\"パスの変更・マスタの書き換えに必要\">\
             <button type=\"button\" class=\"btn\" id=\"setPwCheck\">確認する</button><span id=\"setPwState\" class=\"pwstate\">未確認</span></div>\
             <p class=\"hint\">参照先を変えたりマスタを直したりすると<b>全員の計算・印刷に影響します</b>。うっかり防止のため、そのときだけ確認します。<br>\
             合言葉は<b>ここに入れておくだけ</b>で、ほかのタブ(パス設定・サイズ・マスタ管理・配布設定)で押す「保存する」「書き込む」のときに一緒に送られます(タブを移っても消えません)。\
             （合っているかだけ先に見たいときは「確認する」）<br>未入力のまま実行すると、その場で聞きます。<br>\
             <b>合言葉は梱包明細・資材計算の管理者パスワードと同じ、全ラインで1つです</b>(統合 1.2.75)。変えるときは梱包明細の設定か資材計算の設定で変えます(全ラインの3機能に効きます)。</p></div>\
             <div class=\"card\" id=\"tmCard\"><h2>テストモード（実機の試験中） {}</h2>\
             <p class=\"hint\">実機の試験のときに入れる。計算・印刷の記録と資材マスタの編集履歴に「テストモード」と残し、画面の右上に「テストモード」の札を出す(本番の記録と見分けられるように)。\
             <b>切り替えには合言葉が要る</b>(上の欄に入れておくか、押したときに聞きます)。<b>試験が終わったら必ず切る。</b>このPCだけの設定で、配布設定には既定で入れません。</p>\
             <div class=\"pwrow tmrow\"><label class=\"switch\"><input type=\"checkbox\" id=\"tmToggle\"{}><span>テストモードにする</span></label>\
             <button type=\"button\" class=\"btn btn-primary\" id=\"tmSave\">テストモードを保存</button><span id=\"tmState\" class=\"pwstate {}\">{}</span></div></div>",
            badge("local"), on(test, " checked"), on(test, "ng"), if test { "いま: テストモード" } else { "いま: 本番(切)" });
        let ops = "<div class=\"card\"><h2>パス設定の操作</h2><div class=\"btn-row\"><button type=\"button\" class=\"btn btn-primary\" id=\"setSave\">保存する</button>\
                   <button type=\"button\" class=\"btn\" id=\"setTest\">資材マスタへの接続を試す</button><button type=\"button\" class=\"btn btn-danger\" id=\"setReset\">\
                   この端末の設定を消して同梱の既定へ戻す</button></div><div id=\"setResult\" class=\"hint\" style=\"margin-top:10px\"></div></div>";
        let body = format!(
            "<div class=\"subnav\" role=\"tablist\"><button type=\"button\" class=\"subtab on\" data-sub=\"paths\">パス設定</button><button type=\"button\" class=\"subtab\" data-sub=\"sizes\">サイズ</button>\
             <button type=\"button\" class=\"subtab\" data-sub=\"master\">マスタ管理</button><button type=\"button\" class=\"subtab\" data-sub=\"dist\">配布設定</button>\
             <button type=\"button\" class=\"subtab\" data-sub=\"pw\">合言葉</button></div>\
             <div class=\"subpane\" data-sub=\"paths\">{ops}{}{blocks}</div><div class=\"subpane\" data-sub=\"sizes\" hidden>{}</div>\
             <div class=\"subpane\" data-sub=\"master\" hidden>{}</div><div class=\"subpane\" data-sub=\"dist\" hidden>{}</div><div class=\"subpane\" data-sub=\"pw\" hidden>{password}</div>",
            self.storage_card(&cfg)?, self.sizes_body(), self.master_body(), distribution_body(&cfg));
        self.shell("設定", &body, Frame { nav: "settings", script: self.template("_settings_script.html")?, ..Frame::default() })
    }

    /// 出すサイズを選ぶ・新しいサイズを足す
    fn sizes_body(&self) -> String {
        let wf = &self.p.wf;
        wf.refresh_sizes(false);
        let (master, shown) = (wf.master(), self.visible_bases());
        let order = in_order(&known_sizes(&master));
        let rows: String = order.iter().enumerate().map(|(i, base)| {
            let c = master.all().find(|c| c.base_name == *base).expect("一覧から取った名前");
            format!("<tr><td class=\"ck\"><input type=\"checkbox\" id=\"vs_{i}\" data-vsize=\"{0}\"{1}></td><td><label for=\"vs_{i}\">{0}</label></td><td>{2}</td><td class=\"num\">{3}</td><td>{4}</td></tr>",
                    esc(base), on(shown.contains(base), " checked"), esc(&c.kataban), width(c.width_mm),
                    if master.is_extra(c.ob_idx) { "足したサイズ(共有の資材マスタ)" } else { "同梱" })
        }).collect();
        let visible = format!(
            "<div class=\"card\"><h2>指定サイズの画面に出すサイズ {}</h2><p class=\"hint\">チェックを外したサイズは、指定サイズの画面と全サイズの一覧に出ません(いまラインに来ないサイズの選び間違いを防ぐため)。\
             <b>このPCだけ</b>の設定です。足したサイズ(共有の資材マスタ)は、どのPCにも最初から出ます(外したPCだけ出ません)。保存には合言葉が要ります。いま {} / {} サイズを出しています。</p>\
             <table class=\"tbl sizetbl\"><thead><tr><th>出す</th><th>サイズ</th><th>型番(丈1)</th><th>巾(mm)</th><th>定義</th></tr></thead><tbody>{rows}</tbody></table>\
             <div class=\"btn-row\" style=\"margin-top:8px\"><button type=\"button\" class=\"btn btn-primary\" id=\"sizeVisSave\">出すサイズを保存</button></div></div>",
            badge("local"), order.iter().filter(|b| shown.contains(b)).count(), order.len());
        let why = admin::why_not(&wf.db_path());
        let extra: String = master.all().filter(|c| master.is_extra(c.ob_idx) && c.ob_idx % 2 == 1).map(|c| format!(
            "<tr><td>{}</td><td>{}</td><td class=\"num\">{}</td><td class=\"num\">{} / {}</td><td>{}</td></tr>",
            esc(&c.base_name), esc(&c.kataban), width(c.width_mm), c.ob_idx, c.ob_idx + 1, esc(master.note_of(&c.base_name)))).collect();
        let added = if extra.is_empty() { String::new() } else {
            format!("<h3 class=\"subhead\">足したサイズ</h3><table class=\"tbl\"><thead><tr><th>サイズ</th><th>型番</th><th>巾(mm)</th><th>台紙番号(丈1/丈2)</th><th>備考</th></tr></thead><tbody>{extra}</tbody></table>")
        };
        let off = on(!why.is_empty(), " disabled");
        format!(
            "<div id=\"sizesPane\" data-live>{visible}<div class=\"card\"><h2>新しいサイズを足す {}</h2>{}<div class=\"sizeform\">\
             <label>厚み(mm)<input type=\"text\" id=\"szT\" inputmode=\"decimal\" placeholder=\"1.2\"{off}></label><label>巾(mm)<input type=\"text\" id=\"szW\" inputmode=\"decimal\" placeholder=\"45.5\"{off}></label>\
             <label>型番<input type=\"text\" id=\"szK\" placeholder=\"BJB76xxxxxQR\" spellcheck=\"false\"{off}></label><label>記号(任意)<input type=\"text\" id=\"szS\" maxlength=\"10\"{off}></label>\
             <label class=\"wide\">備考(任意。画面に赤字で出す)<input type=\"text\" id=\"szN\" maxlength=\"60\" placeholder=\"例: 2026.10.14追加\"{off}></label>\
             <label class=\"ckline\"><input type=\"checkbox\" id=\"szShow\" checked{off}> このPCの指定サイズの画面に出す(ほかのPCには最初から出ます)</label></div>\
             <div class=\"btn-row\"><button type=\"button\" class=\"btn btn-primary\" id=\"szAdd\"{off}>サイズを足す</button></div>\
             <p class=\"hint\">足したサイズは<b>共有の資材マスタ</b>(表「{}」)に書くので、<b>全ラインで</b>選べるようになります(画面に出すかは各PCのチェックで決めます)。合言葉が要ります。<br>\
             丈1・丈2 の台紙は台紙の上下とも使い、巾は積み高さ・NW/GW・HB の計算に使います(巾 53.5mm なら 11 本 / 10 本で HB590 / HB530。同梱のサイズと同じ)。\
             <b>サイズ(厚み・巾)はあとから直せません</b>。間違えたときは、そのサイズのチェックを外して正しいものを足し直してください(型番・記号・備考はマスタ管理で直せます)。<br>\
             全サイズの画面の一覧にも出すときは、型番マスタ(表「型番」か型番マスタ CSV)にも同じサイズを足してください。</p>{added}</div></div>",
            badge("shared"), boxed("warnbox", "サイズを足せません: ", &why), esc(TABLE_NAME))
    }

    /// 設定・データの保存先。この PC に残るものと、複数の PC で共有するものを分けて出す
    fn storage_card(&self, cfg: &Config) -> Html {
        let (master, aim, log) = (self.p.wf.db_path(), cfg.text("aim_ref_path"), cfg.text("debug_print_path"));
        let [log_place, log_dist] = self.p.outside.log_places()?;
        let local = cfg.local_config_path();
        let mut shared = vec![places::place(
            "資材マスタ", or(&master, "（未設定）"), "計算に使う資材の単重。「マスタ管理」で直すとここへ書きます（手元に写しを持たないので、次の計算からそのまま使われます）",
            on(master.is_empty(), "「パス設定」の梱包資材マスタ（SQLite）で指定します"))];
        if !aim.is_empty() {
            shared.push(places::place("資材マスタ（旧 Access）", Path::new(aim).join(ACCDB_NAME).display(), "移行前の資材マスタ",
                                      "読むだけ（SQLite が読めず「旧 Access も試す」がオンのときだけ読みます）"));
        }
        shared.push(places::place("共有ログ", or(log, "（未設定）"), "動いた記録の写し（VBA の日報DebugPrint）", on(log.is_empty(), "未設定のときはこのPCのログだけに出します")));
        let table = places::table(
            vec![
                places::place("この端末の設定", local.display(), "「パス設定」で保存した値・印刷位置の補正と倍率（ラベル台紙 → 位置合わせで入れた値）",
                              on(!local.exists(), "まだありません（保存すると作ります）")),
                places::place("状態DB", cfg.db_path().display(), "指定サイズの台紙の入力・風袋計算の結果・50までリスト・画面の入力の途中", ""),
                log_place,
            ],
            shared,
            vec![
                places::place("同梱の既定", cfg.app_config_path().display(), "全員に配る既定値（アプリのフォルダの中。管理者がファイルを直接編集する）", ""),
                places::place("配布設定", cfg.place.distribution.join(SETTINGS_NAME).display(), "「配布設定」の面で書き出した値", ""),
                log_dist,
            ],
            "資材マスタ・共有ログの場所（どこを見るか）は「この端末の設定」に入っています。ここで変えても、ほかのPCは変わりません（ほかのPCもそろえるときは配布設定）。");
        let groups: String = list(&table["groups"]).iter().map(|g| {
            let rows: String = list(&g["rows"]).iter().map(|r| {
                let note = if truthy(&r["note"]) { format!("<span class=\"store-note\">{}</span>", ev(&r["note"])) } else { String::new() };
                format!("<tr><td class=\"store-name\">{}</td><td class=\"mono store-path\">{}</td><td>{}{note}</td></tr>", ev(&r["name"]), ev(&r["path"]), ev(&r["holds"]))
            }).collect();
            let note = if truthy(&g["note"]) { format!("<p class=\"hint\">{}</p>", ev(&g["note"])) } else { String::new() };
            let kind = ev(&g["kind"]);
            format!("<div class=\"store-box store-{kind}\" data-store=\"{kind}\"><h3>{} {}</h3><p class=\"hint\">{}</p><table class=\"tbl store-table\"><thead><tr><th>何</th><th>場所</th>\
                     <th>入っているもの</th></tr></thead><tbody>{rows}</tbody></table>{note}</div>", ev(&g["title"]), badge(&kind), ev(&g["lead"]))
        }).collect();
        Ok(format!("<div class=\"card\" id=\"storage\" data-live><h2>設定の保存先（このPC／複数のPCで共有）</h2><p class=\"hint\">{}</p>{groups}\
                    <p class=\"hint\">この画面の値の決まり方: <b>この端末の設定</b>（local.json）がいちばん強く、無い項目は<b>同梱の既定</b>を使います。配布設定は、起動したときに\
                    この端末に<b>無い項目だけ</b>を「この端末の設定」へ写します。アプリ本体を共有フォルダーへ置いている場合でも、この画面の保存はこのPCのローカル領域だけに書き込むため、\
                    他の利用者へ影響しません。</p></div>", esc(places::INTRO)))
    }

    /// マスタ管理。中身は、画面が開かれてから取りに行く
    fn master_body(&self) -> String {
        let src = self.p.wf.db_path();
        format!(
            "<div class=\"card\"><h2>書き先 {}</h2><p class=\"hint\">直すのは<b>共有の資材マスタ</b>です: <span class=\"mono\">{}</span><br>\
             このツールは手元に写しを持たないので、書いた内容は<b>次の計算からそのまま使われます</b>。書く前に自動で控え（<span class=\"mono\">.bak</span>）を取ります。</p>{}</div>\
             <div class=\"card\"><h2>マスタ管理</h2><div class=\"masterbar\"><select id=\"mTable\"></select><input type=\"text\" id=\"mKeyword\" placeholder=\"絞り込み（どの列でも）\">\
             <button type=\"button\" class=\"btn\" id=\"mFind\">探す</button><button type=\"button\" class=\"btn\" id=\"mNew\">行を足す</button></div><p class=\"hint\" id=\"mNote\"></p>\
             <p class=\"hint\">見出し（列名）を押すと並べ替えます（もう一度押すと逆順。数字は数の大きさで並びます）。</p>\
             <div class=\"scroll\"><table class=\"tbl\" id=\"mTbl\"><thead><tr></tr></thead><tbody></tbody></table></div></div>\
             <div class=\"card dismissable\" id=\"mEdit\" hidden data-unsaved=\"マスタ管理の行(書き込んでいない)\"><h2><span id=\"mEditTitle\">行を直す</span>\
             <button type=\"button\" class=\"x\" id=\"mClose\" title=\"閉じる\">×</button></h2><div class=\"setgrid\" id=\"mFields\"></div><div class=\"btn-row\">\
             <button type=\"button\" class=\"btn btn-primary\" id=\"mSave\">書き込む</button><button type=\"button\" class=\"btn btn-danger\" id=\"mDelete\">この行を消す</button></div>\
             <div id=\"mResult\" class=\"hint\" style=\"margin-top:10px\"></div></div>",
            badge("shared"), esc(or(&src, "（未設定）")), boxed("warnbox", "", &admin::why_not(&src)))
    }

    /// 資材マスタ・型番マスタを、いまどこから読んでいるか
    pub fn read_from(&self, key: &str) -> String {
        if key == "kataban_csv_file" {
            let m = self.p.wf.all_size.master();
            let from = match m.kind {
                "sqlite" => "梱包資材マスタ（SQLite）の表「型番」",
                "csv" => "CSV",
                _ => return "読めていません（保存してあるファイルが見つかりません。全サイズのサイズ一覧が空です）".into(),
            };
            return format!("{from}（{}・{} 件）", m.source, m.rows.len());
        }
        let info = self.p.wf.materials().cache_info();
        if info["cached"] != true {
            return "まだ読んでいません（計算・風袋の画面で読みます）".into();
        }
        let from = match info["source"].as_str().unwrap_or("") {
            "sqlite" => "梱包資材マスタ（SQLite）",
            "access" => "旧 Access(ACE)",
            "csv" => "CSV",
            _ => "読めていません",
        };
        let path = info["sourcePath"].as_str().unwrap_or("");
        if path.is_empty() { from.into() } else { format!("{from}（{path}）") }
    }

    fn setting_field(&self, it: &settings::Item) -> String {
        let (key, kind) = (esc(&it.spec.key), it.spec.kind.as_str());
        let (class, label) = if it.overridden { ("local", "この端末") } else {
            match it.layer.as_str() { "app" => ("app", "同梱の既定"), "env" => ("env", "環境変数"), _ => ("def", "既定値") }
        };
        let badge = format!("<span class=\"layer layer-{class}\">{label}</span>{}", on(it.spec.restart, "<span class=\"layer layer-restart\">要再起動</span>"));
        let value = ev(&it.value);
        let mut control = match kind {
            "bool" => format!("<label class=\"switch\"><input type=\"checkbox\" id=\"set_{key}\" data-key=\"{key}\" data-kind=\"bool\" {}><span>有効にする</span></label>",
                              on(truthy(&it.value), "checked")),
            "int" => format!("<input type=\"number\" id=\"set_{key}\" data-key=\"{key}\" data-kind=\"int\" value=\"{value}\">"),
            "choice" => {
                let now = py_str(&it.value);
                let options: String = it.spec.choices.iter().map(|(v, l)| format!("<option value=\"{}\"{}>{}</option>", esc(v), on(now == *v, " selected"), esc(l))).collect();
                format!("<select id=\"set_{key}\" data-key=\"{key}\" data-kind=\"choice\">{options}</select>")
            }
            _ => format!("<input type=\"text\" id=\"set_{key}\" data-key=\"{key}\" data-kind=\"{}\" value=\"{value}\" placeholder=\"{}\" spellcheck=\"false\">", esc(kind), esc(&it.spec.placeholder)),
        };
        let order = csv_sample::order_of(&it.spec.key);
        let (mut check, mut resolved) = (String::new(), String::new());
        if let Some((c, path)) = &it.check {
            let class = match c.level { "ok" => "okbox", "warn" => "warnbox", "error" => "errbox", _ => "hint" };
            check = format!("<div class=\"{class}\" id=\"check_{key}\" style=\"margin:6px 0 0;padding:5px 9px;font-size:11.5px\">保存してある値: {}</div>", esc(&c.message));
            let label = if !truthy(&it.value) { "実際に使うパス" } else if it.spec.key == "aim_ref_path" { "探すファイル" } else { "" };
            if !path.is_empty() && !label.is_empty() {
                resolved = format!("<div class=\"hint\" style=\"margin-top:4px\">{label}: <span class=\"mono\">{}</span></div>", esc(path));
            }
            // 場所の欄は、欄ごとに保存できる(ほかの欄の打ちかけまで書かない)
            let sample = if order.is_some() { format!("<button type=\"button\" class=\"btn btn-sm\" data-sample=\"{key}\">手本を出す</button>") } else { String::new() };
            control = format!("<div class=\"setone\">{control}<button type=\"button\" class=\"btn btn-sm\" data-save-one=\"{key}\">この欄を保存</button>{sample}</div>");
        }
        let (order, sample_out) = order.map_or_else(Default::default, |order| (
            format!("<div class=\"hint\" style=\"margin-top:4px\">読む順: {}（DB が無いときだけ CSV）。いま読んでいる先: <b id=\"readfrom_{key}\">{}</b></div>",
                    esc(order), esc(&self.read_from(&it.spec.key))),
            format!("<div id=\"sample_{key}\" hidden></div>")));
        format!("<div class=\"setrow\" data-field=\"{key}\"><div class=\"setlab\"><label for=\"set_{key}\">{}</label><span id=\"badge_{key}\" data-live>{badge}</span></div>\
                 <div class=\"setctl\">{control}<div class=\"err\" id=\"err_{key}\" hidden></div><div id=\"stat_{key}\" data-live>{check}{resolved}{order}</div>{sample_out}\
                 <div class=\"hint\">{}</div></div></div>", esc(&it.spec.label), esc(&it.spec.help))
    }

    // ============================================================ 計算・印刷の記録
    pub fn print_log(&self) -> Html {
        let wf = &self.p.wf;
        let rows: String = wf.store.recent_log(300)?.iter().map(log_row).collect();
        let st = record::status(&wf.cfg());
        let bad = |before: &str, why: &str| if why.is_empty() { String::new() } else { format!("<br><b class=\"logstale\">{before}: {}</b>", esc(why)) };
        let files: Vec<String> = st.files.iter().map(|n| format!("<code>{}</code>", esc(n))).collect();
        let shared = if st.shared.is_empty() {
            "<br><b class=\"logstale\">この PC の中にしかありません。</b>設定の「計算・印刷の記録の保存先フォルダー」に共有フォルダーを入れると、そこへも PC ごとに書きます\
             (PC の入れ替えや状態DB の破損でも残るように)。".into()
        } else { format!("<br>設定の保存先: <code>{}</code>", esc(&st.shared)) };
        let table = |head: &str, rows: &str, none: &str| if rows.is_empty() { format!("<div class=\"empty\">{none}</div>") } else {
            let head: String = head.split(',').map(|h| format!("<th>{h}</th>")).collect();
            format!("<div class=\"scroll\"><table class=\"tbl\"><thead><tr>{head}</tr></thead><tbody>{rows}</tbody></table></div>")
        };
        let mut body = format!(
            "<div class=\"card\"><h2>計算・印刷の記録</h2><p class=\"hint\">どの取得元の、いつ時点の資材重量で、<b>どの版で・どの PC(ライン)で</b>計算し・印刷画面を開き・印刷を止めたかを残しています\
             (新しい順に 300 件。この PC の分)。<b>資材マスタの時点</b>は、読んだ資材マスタのファイルの更新日時です。<b>版</b>は統合ツールとペナラベルの版と、動いているファイルの中身から作った値\
             (切り替えの前か後かが分かる)。<br><b>印刷画面</b>は印刷の画面を開いて閉じた記録で、<b>刷った証拠にはなりません</b>(ブラウザは、刷ったか・やめたかを教えません)。\
             <b>止めた印刷</b>は、入力が変わったまま(計算し直していない)で印刷を止めた記録です(混ざったラベルを止めた証拠)。印刷の行の資材重量は、その紙の値を計算したときのものです。\
             <b>資材重量の変化</b>は、計算のときに読んだ資材重量(単位質量・係数)が前と変わっていた記録です(ツールの外で直した分も分かります。誰が直したかは下の編集履歴にあればそこで)。\
             ラベルに載らない梱包(隠れている丈・NW が無い)は灰色で分けています。</p>\
             <p class=\"hint\"><b>消えない控え</b>: 1 件ごとに月ごとのファイルへ足しています(消さない・書き換えない)。形式: <b>{}</b>(設定「記録ファイルの形式」)。今月のファイル: {}\
             。CSV は Excel でそのまま開けます(見るときは写しを開くか、読み取り専用で開いてください。開いている間に書けなかった分は「追記待ち」に足し、閉じたあと次の記録で書き足します)。<br>\
             この PC: <code>{}</code>{}{shared}{}</p>{}</div>",
            esc(st.format_label), files.join("・"), esc(&st.local), bad("書けていません", &st.problems[0]), bad("設定の保存先に書けていません", &st.problems[1]),
            table("時刻,種類,何を,検査番号,PC・ライン,版,資材重量の取得元,資材マスタの時点,中身", &rows, "まだ記録がありません。"));
        let (history, note) = admin::history(&wf.db_path(), 300);
        let edits: String = history.iter().map(|h| {
            let of = |k: &str| h.get(k).map_or(String::new(), ev);
            let sub = |k: &str, open: &str, close: &str| Some(of(k)).filter(|v| !v.is_empty()).map_or(String::new(), |v| format!("<br>{open}{v}{close}"));
            let (pc, name) = (of("PC"), of("行の名前"));
            format!("<tr>{NOWRAP}{}</td>{NOWRAP}{}{}{}</td><td>{}</td>{NOWRAP}{}</td><td>{}</td>{NOWRAP}{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                    of("日時"), or(&pc, "<span class=logold>(ツールの外で直した)</span>"), sub("ライン", "<span class=\"logsub\">", "</span>"), sub("モード", "<b class=\"logtest\">", "</b>"),
                    of("利用者"), of("表"), if name.is_empty() { of("行") } else { name }, of("操作"), of("列"), of("前"), of("後"))
        }).collect();
        body += &format!(
            "<div class=\"card\"><h2>資材マスタの編集履歴(全ライン)</h2><p class=\"hint\">資材マスタ(SQLite)が直されると、<b>資材マスタ自身が自動で</b>(仕掛け=トリガー)\
             <b>直した日時・どの表のどの行の・どの値を何から何に</b>を、表「{}」に書きます(新しい順に 300 件)。このツールのマスタ管理で直しても、DB を直に開く道具で直しても残ります。\
             このツールから直したときは、<b>誰が(PC・ライン・Windows の利用者名)</b>も同じ行に入ります(ツールの外で直したときは入りません)。\
             上の記録の「資材マスタの時点」が変わった理由は、ここで追えます。資材マスタが Access(.accdb)・CSV のときは残りません(上の「資材重量の変化」で、変わったことだけ分かります)。</p>{}{}\
             <style>.logstale{{color:var(--err)}}.logprint{{font-weight:700}}.logstop{{font-weight:700;color:var(--err)}}.logold{{opacity:.6}}\
             .logtest{{color:#fff;background:#b3261e;padding:0 6px;border-radius:8px;font-size:11px}}.logsub{{font-size:11px;opacity:.75}}.nowrap{{white-space:nowrap}}</style></div>",
            esc(admin::HISTORY_TABLE), if note.is_empty() { String::new() } else { format!("<p class=\"hint logstale\">{}</p>", esc(&note)) },
            table("日時,PC・ライン,利用者,表,行,操作,列,前,後", &edits, "まだ編集履歴がありません。"));
        self.shell("計算・印刷の記録", &body, Frame::default())
    }

    // ============================================================ 診断
    fn screen(&self) -> (&'static str, String) {
        let Some(i) = self.p.screens.info() else { return ("未使用", "いま入力画面を開いている人はいません".into()) };
        let (idle, ttl) = (repr(i.idle), i.ttl);
        match i.hidden_since {
            Some(at) => ("使用中（1 画面・裏に回っている）", format!(
                "{} から使用中／{at} から裏に回っている／最終応答 {idle} 秒前（裏にある間は {:.0} 時間まで空き扱いにしない。ブラウザーが裏のタブのタイマーを間引くため）", i.since, ttl / 3600.0)),
            None => ("使用中（1 画面）", format!("{} から使用中／最終応答 {idle} 秒前（{} 秒で自動解放）", i.since, repr(ttl))),
        }
    }
    pub fn diag(&self) -> Html {
        let (wf, site, cfg) = (&self.p.wf, &self.p.site, self.p.wf.cfg());
        let place = &cfg.place;
        let mut rows = String::new();
        let mut row = |name: &str, value: &str, note: &str| rows += &format!("<tr><th>{}</th><td>{}</td><td class=\"hint\">{}</td></tr>", esc(name), esc(value), esc(note));
        let there = |found: bool, no: &'static str| if found { "存在" } else { no };
        for [name, value, note] in &site.about {
            row(name, value, note);
        }
        row("アプリID", cfg.text("app_id"), "");
        row("バージョン", &place.version, "画面左上にも出している");
        row("版を切った日", &place.build, "配布したファイル一式の日付");
        row("中身の指紋", &place.code_stamp, "動いているファイルの中身から作った値。ファイルを差し替えるとここが変わる");
        row("ポート", &port_text(place.port), "");
        row("プロセスID", &site.pid.to_string(), "いま画面を出しているプロセス。多重起動の切り分けに使う");
        let up = (Local::now() - site.started).num_seconds().max(0);
        row("起動時刻", &site.started.format("%Y-%m-%d %H:%M:%S").to_string(), &format!("稼働 {}時間{:02}分{:02}秒", up / 3600, up / 60 % 60, up % 60));
        row("多重起動の防止", "有効（コイル梱包ツール.exe が1台で1つだけ動かす）", "窓もブラウザ版も同じ exe が受け持つ（どちらか1つだけ動く）");
        let (screen, hint) = self.screen();
        row("入力画面", screen, &hint);
        row("アプリ配置", "modules.packing_pena_label.app.config", &place.root.join("app").display().to_string());
        row("ローカル領域", &place.local.display().to_string(), there(place.local.is_dir(), "未作成"));
        row("ログ", &place.log_dir, there(Path::new(&place.log_dir).is_dir(), "未作成"));
        row("状態DB", &cfg.db_path().display().to_string(), there(cfg.db_path().exists(), "未作成"));
        // 資材マスタに時間がかかっても、ほかの画面を待たせない
        let (accdb, db, csv, source, error) = {
            let m = wf.materials();
            (m.accdb_path(), m.db_path().to_string(), m.csv_path().to_string(), m.last_source, m.last_error.clone())
        };
        let exists = |p: &str| !p.is_empty() && Path::new(p).exists();
        row("資材マスタ(Access)", or(&accdb, "(未設定)"), there(exists(&accdb), "到達不可"));
        row("資材マスタ(SQLite)", or(&db, "(未設定)"), there(exists(&db), "未設定/到達不可"));
        row("資材マスタ(CSV)", &csv, there(exists(&csv), "なし"));
        row("最後の取得元", or(source, "(未読込)"), &error);
        let sizes = cfg.size_master_path();
        row("サイズマスタ", &sizes.display().to_string(), there(sizes.exists(), "内蔵定義を使用"));
        row("監視レベル", &cfg.int("monitor_level").to_string(), "");
        let st = wf.store.stats("");
        row("状態DB 接続", if st["open"] == true { "開いている" } else { "閉じている（アイドル解放）" }, &format!("無操作 {} 秒で自動的に閉じる", st["idleCloseSec"]));
        row("状態DB 無操作", &if st["idleSec"].is_null() { "-".into() } else { format!("{} 秒", py_str(&st["idleSec"])) },
            &format!("journal={} / busy_timeout={}ms", py_str(&st["journalMode"]), st["busyTimeoutMs"]));
        row("状態DB サイズ", &format!("{} バイト", st["sizeBytes"]), if st["networkPath"] == true { "ネットワーク上" } else { "ローカル領域" });
        let ci = wf.materials().cache_info();
        row("マスタ読込時刻", or(ci["loadedAt"].as_str().unwrap_or(""), "(未読込)"),
            &if ci["ageSec"].is_null() { String::new() } else { format!("経過 {} 秒", py_str(&ci["ageSec"])) });
        row("マスタ鮮度チェック", &if ci["refreshSec"] == 0 { "毎回".into() } else { format!("{} 秒ごと", ci["refreshSec"]) }, "更新日時・サイズが変われば自動で読み直す");
        if ci["servingStale"] == true {
            row("マスタ状態", "取得元に到達できません", "直前に読んだ内容で継続中。値が古い可能性があります");
        }
        // 係数が何を表すかはコードから読み取れない。全部 1 なら実質使っていないと分かる
        let table = wf.materials().load(true);
        match table {
            Err(why) => row("資材の係数", "取得できません", &why),
            Ok(table) => {
                let odd: Vec<String> = table.units().iter().filter(|(_, _, c)| !["", "1", "1.0", "1.00"].contains(&strip(c))).map(|(n, _, c)| format!("{n}={c}")).collect();
                if odd.is_empty() {
                    row("資材の係数", "すべて 1", "単位質量 × 係数 で乗算している");
                } else {
                    row("資材の係数", &format!("1 以外あり（{} 件）", odd.len()), &odd[..odd.len().min(8)].join("、"));
                }
            }
        }
        let mut names: Vec<String> = std::fs::read_dir(&place.log_dir).into_iter().flatten().flatten().map(|e| e.path().display().to_string()).collect();
        names.sort_by(|a, b| b.cmp(a));
        let logs: String = names.iter().take(10).map(|n| format!("<li>{}</li>", esc(n))).collect();
        let body = format!(
            "<div class=\"card\"><h2>診断</h2><table class=\"tbl\"><tbody>{rows}</tbody></table></div><div class=\"card\"><h2>ログ</h2><ul class=\"hint\">{}</ul>\
             <div class=\"btn-row no-print\"><button class=\"btn\" onclick=\"pplPost('/api/reload-materials',{{}}).then(j=>pplToast(j.ok?('資材マスタを読み直しました: '+j.source):j.message,\
             j.ok?'info':'error'))\">資材マスタを読み直す</button></div></div>", or(&logs, "<li>なし</li>"));
        self.shell("診断", &body, Frame::default())
    }
}

/// 計算・印刷の記録1件
fn log_row(r: &J) -> String {
    let d = &r["data"];
    let (m, ver, who) = (&d["material"], &d["version"], &d["who"]);
    let has = |v: &J, k: &str| v.get(k).is_some_and(truthy);
    let mut src = if has(m, "label") { ev(&m["label"]) } else { "-".into() };
    if has(m, "stale") {
        src = format!("<b class=\"logstale\">{src}(古い内容)</b>");
    }
    let vers: Vec<String> = [("統合", "app"), ("ペナ", "pena")].iter().filter(|(_, k)| has(ver, k)).map(|(l, k)| format!("{l} {}", py_str(&ver[*k]))).collect();
    let old = "<span class=\"logold\">(記録なし)</span>";
    let mut version = if vers.is_empty() { old.into() } else { vers.join(" / ") };
    if has(ver, "stamp") {
        version += &format!("<br><span class=\"logsub\">中身 {}</span>", ev(&ver["stamp"]));
    }
    let mut person = if !truthy(who) { old.to_string() } else {
        ev(&who["pc"]) + &if has(who, "line") { format!("<br><span class=\"logsub\">{}</span>", ev(&who["line"])) } else { String::new() }
    };
    if has(who, "mode") {
        person += &format!("<br><b class=\"logtest\">{}</b>", ev(&who["mode"]));
    }
    let slash = |v: &J, between: &str| esc(&list(v).iter().filter(|x| truthy(x)).map(py_str).collect::<Vec<_>>().join(between));
    let sorted = |v: &J| {
        let mut all: Vec<(String, J)> = v.as_object().into_iter().flatten().map(|(k, v)| (k.clone(), v.clone())).collect();
        all.sort_by(|a, b| a.0.cmp(&b.0));
        all
    };
    let mut detail = vec![];
    if has(d, "stopReason") {
        detail.push(format!("<b class=\"logstale\">{}</b>", ev(&d["stopReason"])));
    }
    for s in list(&d["sheets"]) {
        detail.push(format!("{} 重量{} NW {} GW {} {}枚", ev(&s["size"]), ev(&s["weight"]), slash(&s["NW"], "/"), slash(&s["GW"], "/"), s.get("labels").map_or("0".into(), py_str)));
    }
    for (k, c) in sorted(&d["coils"]) {
        detail.push(format!("梱包{}: {}本 NW {} GW {}", esc(&k), ev(&c["本数"]), ev(&c["NW"]), ev(&c["GW"])));
    }
    for (k, c) in sorted(&d["notOnLabel"]) {
        detail.push(format!("<span class=\"logold\">梱包{}: {}本 (ラベルに載らない梱包。NW・GW は使っていない)</span>", esc(&k), ev(&c["本数"])));
    }
    for c in list(&d["changes"]) {
        detail.push(format!("<b>{}</b>: {} → <b>{}</b>", ev(&c["資材"]), ev(&c["前"]), ev(&c["後"])));
    }
    if has(d, "combo") {
        detail.push(format!("{} 重量 {}", ev(&d["combo"]), esc(&list(&d["weights"]).iter().map(py_str).collect::<Vec<_>>().join("・"))));
    }
    if has(d, "width") && detail.is_empty() {
        detail.push(format!("巾 {}mm", ev(&d["width"])));
    }
    if has(d, "inputChanged") && !has(d, "stopReason") {
        detail.push("<b class=\"logstale\">入力が変わったまま(印刷は止めていた)</b>".into());
    }
    // 1.2.38 までの記録の名前
    let kind = match r["kind"].as_str().unwrap_or("") { "印刷" => KIND_PRINT, k => k };
    let class = match kind { KIND_PRINT => "logprint", KIND_STOPPED | KIND_MATERIAL => "logstop", _ => "logcalc" };
    format!("<tr>{NOWRAP}{}</td>{NOWRAP}<span class=\"{class}\">{}</span></td>{NOWRAP}{}</td><td>{}</td>{NOWRAP}{person}</td>{NOWRAP}{version}</td><td>{src}</td>{NOWRAP}{}</td><td>{}</td></tr>",
            ev(&r["at"]), esc(kind), ev(&r["title"]), ev(&d["kensaNo"]), if has(m, "asOf") { ev(&m["asOf"]) } else { String::new() }, detail.join("<br>"))
}

/// 配布設定の面
fn distribution_body(cfg: &Config) -> String {
    let dist = distribution::summary(cfg);
    let exists = dist["exists"] == true;
    let rows: String = list(&dist["contents"]).iter().map(|c| format!("<tr><td>{}</td><td class=\"mono\">{}</td></tr>", ev(&c["label"]), ev(&c["value"]))).collect();
    let meta = if exists { format!("{} に {} で作成", ev(&dist["createdAt"]), ev(&dist["createdOn"])) } else {
        "まだありません。下で書き出すと、アプリのフォルダーの「配布設定\\packing_pena_label」にできます。".into()
    };
    let applied = if truthy(&dist["appliedAt"]) { format!("この端末が最後に読み込んだ／書き出したとき: <b>{}</b>", ev(&dist["appliedAt"])) } else {
        "この端末はまだ配布設定を読み込んでいません。".into()
    };
    let groups: String = list(&dist["groups"]).iter().map(|g| {
        let boxes: String = list(&g["items"]).iter().map(|it| {
            let has = list(&dist["localKeys"]).contains(&it["key"]);
            let why = if truthy(&it["why"]) { format!("<span class=\"distnote\">{}</span>", ev(&it["why"])) } else { String::new() };
            format!("<label{}><input type=\"checkbox\" data-dist-item=\"{}\"{}> {}{}{why}</label>", on(has, " class=\"has\""), ev(&it["key"]), on(truthy(&it["default"]), " checked"),
                    ev(&it["label"]), on(!has, "<span class=\"distnote\">（この端末では既定のまま）</span>"))
        }).collect();
        format!("<fieldset class=\"distchecks\"><legend>{}</legend>{boxes}</fieldset>", ev(&g["group"]))
    }).collect();
    let (here, out) = (badge("dist"), ev(&dist["defaultOut"]));
    format!(
        "<div class=\"card\"><h2>いま置いてある配布設定 <span id=\"distState\" class=\"pill {}\">{}</span> {here}</h2><p class=\"hint\" id=\"distMeta\">{meta}</p>\
         <table class=\"tbl\" style=\"max-width:820px\"><thead><tr><th>項目</th><th>値</th></tr></thead><tbody id=\"distRows\">{rows}</tbody></table>\
         <p class=\"hint\">置き場所: <span class=\"mono\" id=\"distPath\">{}</span><br><b>配布先に関わるものはすべてこのフォルダー</b>に入ります（設定.json・はじめに読む.txt）。</p>\
         <p class=\"hint\" id=\"distApplied\">{applied}</p></div>\
         <div class=\"card\"><h2>この端末の設定を配布設定にする {here}</h2><p class=\"hint\">いまこの端末に入っている値をそのまま書き出します（前の中身は置き換えます）。\
         配った先は<b>起動したときに読み込みます</b>。ただし<b>その端末にすでにある設定は読み込みません</b>（上書きしない）。<br>\
         <b>印刷位置の補正</b>（ラベル台紙 → 位置合わせ で決めた値）もここで一緒に配れます。</p><div class=\"btn-row\"><button type=\"button\" class=\"btn\" id=\"distAll\">すべて選ぶ</button>\
         <button type=\"button\" class=\"btn\" id=\"distNone\">すべて外す</button></div>{groups}<div class=\"btn-row\" style=\"margin-top:10px\">\
         <button type=\"button\" class=\"btn btn-primary\" id=\"distExport\">配布設定を書き出す</button><button type=\"button\" class=\"btn\" id=\"distReapply\">配布設定を読み込み直す</button>\
         <button type=\"button\" class=\"btn btn-danger\" id=\"distRemove\">配布設定を消す</button></div><div id=\"distResult\" class=\"hint\" style=\"margin-top:10px\"></div>\
         <p class=\"hint\">合言葉は画面の一番上の欄を使います（空のまま押すと、その場で聞きます）。<br><b>書き出されるのは太字の項目</b>（この端末で値を入れたもの）だけです。\
         「この端末では既定のまま」の項目は、配った先も同じ既定で動くので入れません。<br>「読み込み直す」は、その端末にすでにある設定も上書きします。</p></div>\
         <div class=\"card\"><h2>配布用フォルダを作る</h2><p class=\"hint\">配る<b>ものだけ</b>を新しいフォルダへ写します（python-web-tools の make_dist と同じ）。\
         テスト・開発用の道具・資材マスタの写し（*.sqlite3）・ログ・起動中の印は入りません。上で書き出した<b>配布設定も一緒に入れられます</b>\
         （梱包明細・資材計算の設定画面と、上の帯の「ログ」で書き出したものも）。<br>できたフォルダには、版と入れた配布設定、配った先ですることを書いた<b>配布メモ.txt</b> が入ります。</p>\
         <div class=\"setgrid\"><div class=\"setrow\"><label for=\"distOut\">作る場所（フルパス）</label><input type=\"text\" id=\"distOut\" placeholder=\"{out}\"></div></div>\
         <div class=\"distopts\"><label><input type=\"checkbox\" id=\"distWithSettings\" checked> 配布設定を入れる</label><label><input type=\"checkbox\" id=\"distZip\"> zip も作る</label>\
         <label><input type=\"checkbox\" id=\"distForce\"> 前に作った配布用フォルダがあれば消して作り直す</label></div><div class=\"btn-row\" style=\"margin-top:8px\">\
         <button type=\"button\" class=\"btn btn-primary\" id=\"distBuild\">配布用フォルダを作る</button></div><div id=\"distBuildMsg\" class=\"hint\" style=\"margin-top:10px\"></div>\
         <pre id=\"distBuildResult\" class=\"distlog\" hidden></pre><p class=\"hint\">空欄なら、アプリの隣に <span class=\"mono\">{out}</span> を作ります。\
         コマンドからは <span class=\"mono\">scripts\\make_dist.bat</span>。<br>作り直しで消すのは、前にこの仕組みで作ったフォルダ（配布メモ.txt があるもの）だけです。</p></div>",
        if exists { "ok" } else { "warn" }, if exists { "あり" } else { "なし" }, ev(&dist["path"]))
}
