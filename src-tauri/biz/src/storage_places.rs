//! 設定の「保存先」の表の、見出しと言葉(元: `common/storage_places.py`)。3機能で同じ言葉にする

use serde_json::{json, Value as J};

pub const INTRO: &str = "設定とデータには、このPCに残して引き継ぐものと、複数のPCで共有するものがあります。どちらに入っているかで、変えたときに効く範囲が違います。";

/// 設定の欄に付ける短い札
pub fn badge(kind: &str) -> &'static str {
    match kind {
        "local" => "このPCに保存",
        "shared" => "全ラインで共有",
        "dist" => "アプリのフォルダ",
        _ => "",
    }
}

/// 保存先1つ(呼び名・場所・入っているもの・補足)
pub fn place(name: &str, path: impl std::fmt::Display, holds: &str, note: &str) -> J {
    json!({"name": name, "path": path.to_string(), "holds": holds, "note": note})
}

pub fn table(local: Vec<J>, shared: Vec<J>, dist: Vec<J>, shared_note: &str) -> J {
    json!({
        "title": "保存先（このPC／複数のPCで共有）", "intro": INTRO,
        "badge": {"local": badge("local"), "shared": badge("shared"), "dist": badge("dist")},
        "groups": [
            {"kind": "local", "title": "このPCに保存（このPCで引き継ぐ）", "rows": local, "note": "",
             "lead": "このPCの中だけにあります。ツールを閉じても、新しい版に入れ替えても（アプリのフォルダを置き換えても）残り、\
                      次に起動したときにそのまま引き継ぎます。ほかのPCへは移りません（Windows の利用者ごとに別です）。\
                      ほかのPCにも同じ設定を入れたいときは「配布設定」を使います。"},
            {"kind": "shared", "title": "複数のPCで共有（全ライン）", "rows": shared, "note": shared_note,
             "lead": "共有フォルダにあり、全ラインのPCが同じものを見ます。ここを変えると、ほかのPCにもすぐ効きます。"},
            {"kind": "dist", "title": "配布設定（アプリのフォルダ）", "rows": dist, "note": "",
             "lead": "1台で書き出し、アプリのフォルダごと配ります。配った先は起動したときに、そのPCにまだ無い項目だけを\
                      「このPCに保存」へ写し、以後はそのPCの設定として引き継ぎます（すでにある値は上書きしません）。"},
        ],
    })
}
