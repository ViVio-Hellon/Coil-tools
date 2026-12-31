//! 紙面の右上に刷る文字(明5。元: `meisai/qa_mark.py`)。全ラインで1つ。変えるには管理者パスワードが要る

use serde_json::Value as J;

use crate::details::{repr, Details, No, NEED_PASSWORD, SHARED};
use crate::log;
use crate::shared_settings::{Snapshot, FILE_NAME, MASTER_TABLE};
use crate::sqlite_toolkit::sanitize_for_db;

const NAME: &str = "meisai.qa_mark";
/// VBA のまま
pub const DEFAULT: &str = "NLM.NAGOYA.QA";
/// これより長いと、欄に合わせて縮めた字が読めない
pub const MAX_LEN: usize = 20;

/// 見えない制御文字(Unicode の Cc・Cf)
fn is_hidden(c: char) -> bool {
    c.is_control() || matches!(c as u32, 0xAD | 0x600..=0x605 | 0x61C | 0x6DD | 0x70F | 0x890..=0x891 | 0x8E2 | 0x180E | 0x200B..=0x200F
        | 0x202A..=0x202E | 0x2060..=0x2064 | 0x2066..=0x206F | 0xFEFF | 0xFFF9..=0xFFFB | 0x110BD | 0x110CD | 0x13430..=0x1343F
        | 0x1BCA0..=0x1BCA3 | 0x1D173..=0x1D17A | 0xE0001 | 0xE0020..=0xE007F)
}

/// 刷れる形に整える。改行・タブは空白に、見えない文字は落とす
pub fn clean(text: &str) -> String {
    let text: String = sanitize_for_db(text).chars().filter(|c| !is_hidden(*c)).collect();
    crate::pynum::strip(&text).to_string()
}

/// 共有(か写し)の値から、刷る文字を決める。刷れない値なら既定
pub fn value_of(snap: &Snapshot) -> String {
    let stored = match snap.values.get("qa_mark") {
        None | Some(J::Null) => return DEFAULT.into(),
        Some(v) if v == "" => return DEFAULT.into(),
        Some(v) => v,
    };
    let value = stored.as_str().map_or(String::new(), clean);
    if value.is_empty() || value.chars().count() > MAX_LEN {
        let said = stored.as_str().map_or_else(|| crate::pyjson::py_str(stored), repr);
        log::warn(NAME, &format!("紙面の右上の文字が刷れない値なので既定で刷ります: {said}"));
        return DEFAULT.into();
    }
    value
}

/// 紙面の画面に出す断り書き(紙には出ない)。古い値かもしれない、を黙らない
pub fn notice(snap: &Snapshot) -> String {
    let from_json = snap.values.get("qa_origin").and_then(J::as_str) == Some("json");
    match snap.source {
        "shared" if !snap.master.problem.is_empty() => {
            let from = if from_json { "控えのJSONの値".to_string() } else { format!("既定の「{DEFAULT}」") };
            format!("梱包資材マスタを読めないため、右上の文字は{from}で刷ります({})。", snap.master.problem)
        }
        "shared" if snap.master.state() == "no_row" && from_json => format!(
            "梱包資材マスタの表「{MASTER_TABLE}」に ID=1 の値が無い(空か、行が無い)ため、右上の文字は控えのJSONに残っている前の値で刷ります。\
             変えるときは設定画面か、マスタの ID=1 の行で直してください。"),
        "cache" => format!("共有の設定に届かないため、右上の文字はこの端末が{}に読んだ値で刷ります。\
                            ほかのラインで変えていても、まだ反映されていません。", if snap.read_at.is_empty() { "前に" } else { &snap.read_at }),
        "none" => format!("共有の設定に届かないため、右上の文字は既定の「{DEFAULT}」で刷ります。"),
        _ => String::new(),
    }
}

impl Details {
    /// 変える前の関門。共有に届くか → パスワード(値の誤りより先に見る)。いまの値を返す
    fn qa_gate(&self, password: &str) -> Result<String, No> {
        let snap = self.shared();
        if snap.source != "shared" {
            return Err(No::new(SHARED, format!("共有の設定に届かないので変えられません(全ラインで同じ文字にするため)。{}", snap.problem)));
        }
        if !self.verify_with(password, &snap) {
            log::warn(NAME, "紙面の右上の文字の変更を断りました(管理者パスワード)");
            return Err(No::new(NEED_PASSWORD, "紙面の右上の文字を変えるには管理者パスワードが要ります。"));
        }
        Ok(value_of(&snap))
    }

    /// 共有へ書き、資材マスタの編集履歴に残す。どこに書いたかを返す
    fn qa_write(&self, value: &str, before: &str, action: &str) -> Result<String, No> {
        let done = self.share("qa_mark", value).map_err(|why| {
            log::warn(NAME, &format!("紙面の右上の文字を共有へ書けませんでした: {why}"));
            No::new(SHARED, format!("共有に書けないので変えていません。{why}"))
        })?;
        let (told, table) = if done.to_master { ("梱包資材マスタ(表「梱包明細打ち出し」)に書きました。", MASTER_TABLE) }
                            else { ("梱包資材マスタに表が無いので、控えのJSONに書きました。", FILE_NAME) };
        self.note_edit(table, "1", "紙面の右上の文字", action, ("設定文字列", before, value));
        Ok(format!("{told}{}", done.note))
    }

    pub fn change_qa(&self, value: &str, password: &str) -> Result<String, No> {
        let before = self.qa_gate(password)?;
        let value = clean(value);
        let n = value.chars().count();
        if n == 0 {
            return Err(No::new("empty", "空にはできません。既定に戻すときは「既定に戻す」を押してください。"));
        }
        if n > MAX_LEN {
            return Err(No::new("too_long", format!("{MAX_LEN}文字までです(いま{n}文字)。")));
        }
        if value == before {
            return Ok("いまと同じです(変えていません)。".into());
        }
        let told = self.qa_write(&value, &before, "変更")?;
        log::info(NAME, &format!("紙面の右上の文字を変えました(全ライン): {} → {}", repr(&before), repr(&value)));
        Ok(format!("「{value}」に変えました。全ラインで、次に開く紙面から効きます。{told}"))
    }

    /// 既定に戻す。**既定の文字をそのまま書く**(空にすると、控えの古い値が出る)
    pub fn reset_qa(&self, password: &str) -> Result<String, No> {
        let before = self.qa_gate(password)?;
        let told = self.qa_write(DEFAULT, &before, "既定に戻す")?;
        log::info(NAME, &format!("紙面の右上の文字を既定に戻しました(全ライン): {} → {}", repr(&before), repr(DEFAULT)));
        Ok(format!("既定の「{DEFAULT}」に戻しました(全ライン)。{told}"))
    }
}
