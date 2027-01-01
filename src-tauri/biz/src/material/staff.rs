//! 担当者の一覧(元: `staff.py`)。梱包資材マスタの「班員名簿」のうち、担当ラインが機側の人だけ

use rusqlite::Connection;
use serde_json::{json, Value as J};

use crate::pynum::strip;
use crate::sqlite_toolkit::{fetch_all, Retry};

const TEAMS: [&str; 6] = ["A", "B", "C", "D", "昼", "丸"];
const OTHER_TEAM: &str = "班なし";
const MACHINE_SIDE: &str = "機側";

struct Staff {
    name: String,
    /// `TEAMS` の番号。知らない班は末尾
    team: usize,
    machine: bool,
}

fn load(conn: &Connection) -> Vec<Staff> {
    let rows = fetch_all(conn, "SELECT 名前, 班, 読み, 担当ライン FROM 班員名簿", &[], "SELECT", Retry::default()).unwrap_or_default();
    let mut members: Vec<(String, Staff)> = rows.iter().map(|r| {
        let text = |k: &str| strip(&r.get(k).text_or_empty()).to_string();
        let (team, line) = (text("班"), text("担当ライン").replace([' ', '\u{3000}'], ""));
        let team = TEAMS.iter().position(|t| *t == team).unwrap_or(TEAMS.len());
        // 書き方の揺れで人を落とさないよう、含むかで見る
        (text("読み"), Staff { name: strip(&r.get("名前").py_str()).into(), team, machine: line.contains(MACHINE_SIDE) })
    }).filter(|(_, m)| !m.name.is_empty()).collect();
    members.sort_by(|a, b| (a.1.team, &a.0).cmp(&(b.1.team, &b.0)));
    members.into_iter().map(|(_, m)| m).collect()
}

/// 画面に出す担当者の一覧。名簿が空なら予備の一覧、機側が1人も居なければ全員。
/// いま選ばれている人が居なければ、理由を付けて末尾に残す
pub fn choices(conn: &Connection, spare: &[String], current: &str) -> J {
    let everyone = load(conn);
    let narrowed = everyone.iter().any(|m| m.machine);
    let members: Vec<&Staff> = everyone.iter().filter(|m| m.machine || !narrowed).collect();
    let (mut groups, mut flat): (Vec<J>, Vec<&str>) = Default::default();
    if everyone.is_empty() {
        flat.extend(spare.iter().map(String::as_str));
        groups.push(json!({"team": "", "names": flat}));
    } else {
        for (i, team) in TEAMS.iter().chain([&OTHER_TEAM]).enumerate() {
            let names: Vec<&str> = members.iter().filter(|m| m.team == i).map(|m| m.name.as_str()).collect();
            if !names.is_empty() {
                groups.push(json!({"team": team, "names": names}));
            }
        }
        flat.extend(members.iter().map(|m| m.name.as_str()));
    }
    let stale = !current.is_empty() && !flat.contains(&current);
    let mut why = "";
    if stale {
        let in_roster = everyone.iter().any(|m| m.name == current);
        why = if in_roster { "not_machine_side" } else { "not_in_roster" };
        groups.push(json!({"team": if in_roster { "担当ラインが機側ではありません" } else { "名簿にありません" }, "names": [current]}));
        flat.push(current);
    }
    json!({"groups": groups, "names": flat, "from_master": !everyone.is_empty(), "narrowed": narrowed, "line": MACHINE_SIDE,
           "hidden": if narrowed { everyone.len() - members.len() } else { 0 }, "stale": stale, "stale_why": why, "count": flat.len()})
}

/// 依頼者にしてよい名前か(未選択と、いま選ばれている名前は通す)
pub fn is_known(conn: &Connection, spare: &[String], name: &str, current: &str) -> bool {
    name.is_empty() || choices(conn, spare, current)["names"].as_array().is_some_and(|all| all.iter().any(|n| n == name))
}
