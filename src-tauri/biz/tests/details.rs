//! 明5 共有の設定へ書く: 2台が同時に・同じ物を2回・途中で切れる(試験用のフォルダだけ)
#![allow(non_snake_case)]
mod common;

use coil_biz::details::{Details, SHARED};
use coil_biz::shared_settings::FILE_NAME;
use common::*;
use serde_json::{json, Value as J};
use std::path::Path;

const PW: &str = "試験の既定";

fn pc(top: &Path, name: &str) -> Details {
    Details {
        shared_default: top.join("サーバ/共有"), pc: name.into(), login: "u".into(), records: top.join(name).join("records"),
        is_default_password: Box::new(|p| p == PW), ..Details::new(top.join(name).join("user_config.json"), top.join("アプリ"))
    }
}
fn shared(top: &Path) {
    std::fs::create_dir_all(top.join("サーバ/共有")).unwrap();
    make_db(&top.join("サーバ/共有/梱包資材マスタ.sqlite3"), &json!([
        ["CREATE TABLE 梱包明細打ち出し (ID INTEGER, 設定文字列 TEXT, ほか TEXT)"],
        ["INSERT INTO 梱包明細打ち出し VALUES (1, 'はじめ', '残す'), (2, 'ほか', 'x')"]]));
}
fn control(top: &Path) -> J {
    serde_json::from_str(&std::fs::read_to_string(top.join("サーバ/共有").join(FILE_NAME)).unwrap()).unwrap()
}
fn rows(top: &Path, sql: &str) -> Vec<String> {
    let conn = rusqlite::Connection::open(top.join("サーバ/共有/梱包資材マスタ.sqlite3")).unwrap();
    let mut st = conn.prepare(sql).unwrap();
    let got = st.query_map([], |r| r.get::<_, String>(0)).unwrap().map(Result::unwrap).collect();
    got
}

#[test]
fn 二台が同時に変えても_どちらの変更も失わない() {
    let t = Temp::new("biz_details_two");
    shared(&t.0);
    // 1台はパスワード、もう1台は右上の文字。控えの JSON は1つのファイルなので、鍵が無いと片方が消える
    std::thread::scope(|s| {
        s.spawn(|| {
            let (a, mut now) = (pc(&t.0, "A"), PW.to_string());
            for i in 0..5 {
                let new = format!("ことば{i}");
                a.change_password(&now, &new, &new).unwrap();
                now = new;
            }
        });
        s.spawn(|| (0..20).for_each(|i| drop(pc(&t.0, "B").share("qa_mark", &format!("B{i}")).unwrap())));
    });
    let left = control(&t.0);
    assert_eq!(left["qa_mark"], "B19");
    assert!(pc(&t.0, "C").verify("ことば4") && !pc(&t.0, "C").verify(PW));
    assert_eq!(rows(&t.0, "SELECT ID || 設定文字列 || ほか FROM 梱包明細打ち出し"), ["1B19残す", "2ほかx"], "ほかの列・行には触らない");
    assert_eq!(rows(&t.0, "SELECT 後 FROM 資材マスタ編集履歴 WHERE 列 = '管理者パスワード'"), vec!["(伏せる)"; 5]);
}

#[test]
fn 同じ物を二回送っても_書くのは一回() {
    let t = Temp::new("biz_details_twice");
    shared(&t.0);
    let a = pc(&t.0, "A");
    assert!(a.change_qa("新しい", PW).unwrap().contains("変えました"));
    let before = control(&t.0);
    assert!(a.change_qa(" 新しい\t", PW).unwrap().contains("いまと同じ"));
    assert_eq!(control(&t.0), before);
    assert_eq!(rows(&t.0, "SELECT 前 || '→' || 後 FROM 資材マスタ編集履歴"), ["はじめ→新しい"]);
}

/// 名前を変える。Windows では、ほかのもの(ウイルス対策など)が中を見ている間は断られるので、少し待って繰り返す
fn renamed(old: impl AsRef<Path>, new: impl AsRef<Path>) {
    for _ in 0..100 {
        match std::fs::rename(&old, &new) {
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => std::thread::sleep(std::time::Duration::from_millis(100)),
            other => return other.unwrap(),
        }
    }
    panic!("{} を動かせないまま(だれかが開いたまま)", old.as_ref().display());
}

#[test]
fn 途中で切れたら_変えたと言わず_控えも消さない() {
    let t = Temp::new("biz_details_cut");
    shared(&t.0);
    let (a, share, away) = (pc(&t.0, "A"), t.0.join("サーバ/共有"), t.0.join("切れた"));
    a.change_password(PW, "ことばは", "ことばは").unwrap();
    a.change_qa("前の値", "ことばは").unwrap();
    let kept = control(&t.0);
    // 控えだけが見えない(置き換えの途中): 作り直すとパスワードが消えるので書かない。正(マスタ)には書けたと言う
    renamed(share.join(FILE_NAME), t.0.join("控え"));
    assert!(!a.verify("ことばは"), "控えが見えないあいだは既定に戻る(Python と同じ)");
    let done = a.share("qa_mark", "切れた間").unwrap();
    assert!(done.to_master && done.note.contains("前は有った") || share.join(FILE_NAME).exists(), "{done:?}");
    let _ = std::fs::remove_file(share.join(FILE_NAME));
    renamed(t.0.join("控え"), share.join(FILE_NAME));
    assert_eq!(control(&t.0)["admin_password"], kept["admin_password"]);
    // 共有ごと切れた: 断る。写しで照合・表示は続く
    let seen = a.shared();
    // 正(マスタ)と違っていた控えは、裏で合わせ直す。終わるのを待つ(鍵を持っている間に共有を動かすと、鍵が残る)
    let lock = share.join(format!("{FILE_NAME}.lock"));
    for _ in 0..100 {
        if control(&t.0)["qa_mark"] == "切れた間" && !lock.exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(control(&t.0)["qa_mark"] == "切れた間" && !lock.exists(), "控えが正に合う: {} 鍵 {} {:?}", control(&t.0), lock.exists(), seen.problem);
    renamed(t.0.join("サーバ"), &away);
    let no = a.change_qa("届かない", "ことばは").unwrap_err();
    assert_eq!(no.reason, SHARED);
    assert!(a.verify("ことばは"));
    renamed(&away, t.0.join("サーバ"));
    a.change_qa("戻った", "ことばは").unwrap();
    assert_eq!(control(&t.0)["qa_mark"], "戻った");
    assert!(!share.join(format!("{FILE_NAME}.lock")).exists(), "鍵を残さない");
}
