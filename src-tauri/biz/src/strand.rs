//! 条番号と積み上げの決まり(明4。元: `meisai/strand_service.py`)。画面も DB も知らない。
//!
//! 条番号キーは `丈-条`。スロット1が最下段(最初に積むもの)。

use std::collections::HashSet;

use crate::log;
use crate::report::parse_key;

const NAME: &str = "meisai.strand_service";
pub const JOUSU_MAX: i64 = 20;
pub const STACK_LIMIT: i64 = 15;

/// 断り。`reason` で理由を区別する(文言から推し量らない)
#[derive(Debug, Clone, PartialEq)]
pub struct Refused {
    pub reason: &'static str,
    pub message: String,
}
pub fn refused<T>(reason: &'static str, message: impl Into<String>) -> Result<T, Refused> {
    Err(Refused { reason, message: message.into() })
}

/// 前工程実績数を丈へ配る。**余りは丈番号の大きいほうから**
pub fn distribute(total: i64, jou: i64) -> Vec<i64> {
    let (base, rem) = (total / jou, total % jou);
    (1..=jou).map(|i| base + i64::from(i > jou - rem)).collect()
}

/// 丈1本ぶんの条番号。左端が最大
pub fn keys_for_jou(jou: usize, count: i64) -> Vec<String> {
    (1..=count).rev().map(|k| format!("{jou}-{k}")).collect()
}

/// 条番号と積み上げの盤面(ロット1つ)
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Board {
    pub lot_no: String,
    /// 前工程実績数
    pub zen_kotei: i64,
    pub jou_su: i64,
    /// 丈ごとの条数と重量(kg)
    pub strands: Vec<i64>,
    pub weights: Vec<i64>,
    /// 積み条数と、その数のスロット
    pub stack_max: i64,
    pub slots: Vec<Option<String>>,
    pub discarded: Vec<String>,
    /// 使用済みだが、どのスロットにも無い条番号(出力した・途中経過から戻した)
    pub restored_used: Vec<String>,
    pub reversed_view: bool,
    /// 修正中の出力済みの No(0 なら修正していない)と、入る前の値
    pub edit_no: i64,
    pub edit_keys: Vec<String>,
    pub edit_weights_before: Vec<i64>,
    pub edit_stack_max_before: i64,
}

/// 無ければ足す
pub fn add_once(list: &mut Vec<String>, key: &str) {
    if !list.iter().any(|k| k == key) {
        list.push(key.into());
    }
}

impl Board {
    pub fn used(&self) -> HashSet<&str> {
        self.slots.iter().flatten().chain(&self.restored_used).map(String::as_str).collect()
    }
    /// 紙に載っている(または積み上げ中の)コイル。修正中は、修正前の積み順も数える(紙はまだ前のまま)
    pub fn committed_used(&self) -> HashSet<&str> {
        let mut all = self.used();
        all.extend(self.edit_keys.iter().map(String::as_str));
        all
    }
    /// 全スロットが埋まったか。埋まるまで出力させない
    pub fn is_complete(&self) -> bool {
        !self.slots.is_empty() && self.slots.iter().all(Option::is_some)
    }
    /// 画面に出す行(丈ごと)
    pub fn rows(&self) -> Vec<Vec<String>> {
        self.strands.iter().enumerate().map(|(i, count)| {
            let mut keys = keys_for_jou(i + 1, *count);
            if self.reversed_view {
                keys.reverse();
            }
            keys
        }).collect()
    }
    /// 重量は丈単位
    pub fn weight_of(&self, key: &str) -> i64 {
        parse_key(key).and_then(|(jou, _)| self.weights.get(usize::try_from(jou - 1).ok()?)).copied().unwrap_or(0)
    }
    pub fn knows(&self, key: &str) -> bool {
        let count = parse_key(key).and_then(|(jou, suji)| Some((self.strands.get(usize::try_from(jou - 1).ok()?)?, suji)));
        count.is_some_and(|(count, suji)| (1..=*count).contains(&suji))
    }

    /// 条数を配り直す。使用済みは全部ほどけ、廃棄は残る番号だけ残す
    pub fn build_strands(&mut self) {
        self.strands = distribute(self.zen_kotei, self.jou_su);
        self.restored_used.clear();
        self.clear_slots();
        self.discarded = self.discarded.iter().filter(|k| self.knows(k)).cloned().collect();
    }

    /// 積み条数の上限。前工程実績数より多くは積めない(分からなければ紙の行数だけ)
    pub fn stack_limit(&self) -> i64 {
        if self.zen_kotei > 0 { STACK_LIMIT.min(self.zen_kotei) } else { STACK_LIMIT }
    }

    /// 積み条数を決める。積んだコイルは残す。減らして無くなるスロットにコイルがあれば断る
    pub fn set_stack_max(&mut self, value: i64) -> Result<(), Refused> {
        let limit = self.stack_limit();
        if !(1..=limit).contains(&value) {
            return refused("out_of_range", if value > limit && limit < STACK_LIMIT {
                format!("積み条数は前工程実績数({})より多くできません(1〜{limit}): {value}", self.zen_kotei)
            } else {
                format!("積み条数は1〜{limit}です: {value}")
            });
        }
        let dropped: Vec<String> = self.slots.iter().enumerate().skip(value as usize)
            .filter_map(|(i, k)| Some(format!("スロット{}: {}", i + 1, k.as_ref()?))).collect();
        if !dropped.is_empty() {
            return refused("stack_shrink", format!(
                "積み条数を{value}にすると、積んだコイル({})のスロットが無くなります。そのコイルを先に解除してから減らしてください。", dropped.join("・")));
        }
        self.stack_max = value;
        self.slots.resize(value as usize, None);
        Ok(())
    }

    /// 前工程実績数を減らしたとき、上の空きのスロットだけ取る
    pub fn fit_stack_max(&mut self) {
        let limit = self.stack_limit();
        if self.stack_max > limit && self.slots.iter().skip(limit as usize).all(Option::is_none) {
            log::info(NAME, &format!("積み条数を前工程実績数に合わせて {} -> {limit}", self.stack_max));
            self.stack_max = limit;
            self.slots.truncate(limit as usize);
        }
    }

    pub fn clear_slots(&mut self) {
        self.slots = vec![None; self.stack_max as usize];
    }

    /// 最も若い空きスロットに積む。戻り値はスロット番号(1始まり)
    pub fn stack(&mut self, key: &str) -> Result<usize, Refused> {
        if !self.knows(key) {
            return refused("unknown_key", format!("条番号 {key} がありません。"));
        }
        if self.slots.is_empty() {
            return refused("no_slots", "積み条数が入力されていません。");
        }
        if self.discarded.iter().any(|k| k == key) {
            return refused("discarded", format!("{key} は廃棄済みです。"));
        }
        if self.used().contains(key) {
            return refused("used", format!("{key} はすでに積み上げ済みです。"));
        }
        match self.slots.iter().position(Option::is_none) {
            Some(i) => {
                self.slots[i] = Some(key.into());
                Ok(i + 1)
            }
            None => refused("full", "積み条数の上限に達しています。"),
        }
    }

    /// スロットを空ける。詰め直さない。戻り値は外した条番号
    pub fn unstack(&mut self, no: i64) -> Result<String, Refused> {
        let slot = usize::try_from(no - 1).ok().and_then(|i| self.slots.get_mut(i));
        match slot {
            None => refused("empty_slot", format!("スロット{no}がありません。")),
            Some(slot) => slot.take().map_or_else(|| refused("empty_slot", format!("スロット{no}は空です。")), Ok),
        }
    }

    /// 廃棄を付け外しする。戻り値は、このあと廃棄になっているか。使用済みは廃棄にできない
    pub fn toggle_discard(&mut self, key: &str) -> Result<bool, Refused> {
        if !self.knows(key) {
            return refused("unknown_key", format!("条番号 {key} がありません。"));
        }
        if let Some(i) = self.discarded.iter().position(|k| k == key) {
            self.discarded.remove(i);
            return Ok(false);
        }
        if self.committed_used().contains(key) {
            return refused("used", format!("{key} は積み上げ済みなので廃棄にできません。"));
        }
        self.discarded.push(key.into());
        Ok(true)
    }

    /// 積み上げ順の条番号。この並びが紙の行順になる
    pub fn stacked_keys(&self) -> Vec<String> {
        self.slots.iter().flatten().cloned().collect()
    }

    /// 出したコイルは使用済みのまま、積み上げだけ空にする(同じコイルを二重に積ませない)
    pub fn reset_stack(&mut self) {
        let carried = self.stacked_keys();
        self.clear_slots();
        carried.iter().for_each(|k| add_once(&mut self.restored_used, k));
    }

    // -------------------------------------------------------------- 出力済みの修正
    pub fn editing(&self) -> bool {
        self.edit_no > 0
    }

    /// 出力済みの1枚を積み上げへ戻す。重量は、その No を出したときの値にする
    pub fn begin_edit(&mut self, no: i64, keys: &[String], weights: &[i64]) -> Result<(), Refused> {
        if self.editing() {
            return refused("editing", format!("No{}を修正中です。", self.edit_no));
        }
        if self.slots.iter().any(Option::is_some) {
            return refused("stacking", "積み上げ中のコイルがあります。出力するか、外してから修正してください。");
        }
        let missing: Vec<&str> = keys.iter().filter(|k| !self.knows(k)).map(String::as_str).collect();
        if keys.is_empty() || !missing.is_empty() {
            let what = if missing.is_empty() { "中身がありません".into() } else { missing.join("、") };
            return refused("unknown_output", format!("No{no}の条番号がいまの条番号にありません({what})。修正できません。"));
        }
        self.edit_no = no;
        self.edit_keys = keys.to_vec();
        self.edit_weights_before = self.weights.clone();
        if weights.len() as i64 == self.jou_su && weights.iter().all(|w| *w > 0) {
            self.weights = weights.to_vec();
        }
        self.restored_used.retain(|k| !keys.contains(k));
        self.discarded.retain(|k| !keys.contains(k));
        self.edit_stack_max_before = self.stack_max;
        self.stack_max = keys.len() as i64;
        self.slots = keys.iter().cloned().map(Some).collect();
        log::info(NAME, &format!("begin_edit: No{no} を修正します ({}本)", keys.len()));
        Ok(())
    }

    /// 修正を終える。`committed` なら積み直した並びが紙になった。どちらも積み上げは空、重量は入る前の値
    pub fn end_edit(&mut self, committed: bool) {
        if !self.editing() {
            return;
        }
        let keep = if committed { self.stacked_keys() } else { self.edit_keys.clone() };
        keep.iter().for_each(|k| add_once(&mut self.restored_used, k));
        if self.edit_stack_max_before > 0 {
            self.stack_max = self.edit_stack_max_before;
        }
        self.clear_slots();
        if !self.edit_weights_before.is_empty() {
            self.weights = std::mem::take(&mut self.edit_weights_before);
        }
        log::info(NAME, &format!("end_edit: No{} の修正を{}", self.edit_no, if committed { "終えました" } else { "やめました" }));
        self.edit_no = 0;
        self.edit_keys.clear();
        self.edit_stack_max_before = 0;
    }

    /// 配ったあとで前工程実績数・丈数が変わり、いま配ると違う並びになるか
    pub fn redeal_differs(&self) -> bool {
        !self.strands.is_empty() && self.jou_su >= 1 && self.zen_kotei >= 0 && distribute(self.zen_kotei, self.jou_su) != self.strands
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn board(zen: i64, jou: i64) -> Board {
        let mut b = Board { lot_no: "L5160Z0".into(), zen_kotei: zen, jou_su: jou, weights: vec![100; jou as usize], ..Board::default() };
        b.build_strands();
        b
    }
    fn why<T: std::fmt::Debug>(r: Result<T, Refused>) -> &'static str {
        r.unwrap_err().reason
    }

    #[test]
    fn 余りは丈番号の大きいほうから配る() {
        assert_eq!(distribute(30, 2), [15, 15]);
        assert_eq!(distribute(31, 2), [15, 16]);
        assert_eq!(distribute(5, 3), [1, 2, 2]);
        assert_eq!(distribute(2, 3), [0, 1, 1]);
        assert_eq!(keys_for_jou(2, 3), ["2-3", "2-2", "2-1"]);
    }

    #[test]
    fn 積む_外す_捨てる() {
        let mut b = board(6, 2);
        assert_eq!(why(b.stack("1-1")), "no_slots");
        assert_eq!(why(b.set_stack_max(7)), "out_of_range");
        b.set_stack_max(3).unwrap();
        assert_eq!((b.stack("1-1"), b.stack("2-3")), (Ok(1), Ok(2)));
        assert_eq!((why(b.stack("1-1")), why(b.stack("1-4")), why(b.stack("x"))), ("used", "unknown_key", "unknown_key"));
        b.unstack(1).unwrap();
        assert_eq!(b.stack("1-2"), Ok(1), "空いたところへ入る");
        assert_eq!((why(b.unstack(3)), why(b.unstack(0)), why(b.unstack(9))), ("empty_slot", "empty_slot", "empty_slot"));
        assert_eq!(why(b.set_stack_max(1)), "stack_shrink");
        b.set_stack_max(2).unwrap();
        assert!(b.is_complete());
        assert_eq!(why(b.stack("1-1")), "full");
        assert_eq!(why(b.toggle_discard("1-2")), "used");
        assert_eq!((b.toggle_discard("2-1"), why(b.stack("2-1")), b.toggle_discard("2-1")), (Ok(true), "discarded", Ok(false)));
        b.reset_stack();
        assert_eq!(why(b.stack("1-2")), "used", "出したコイルは次の梱包へ積めない");
    }

    #[test]
    fn 修正をやめると入る前に戻る() {
        let mut b = board(6, 2);
        b.set_stack_max(4).unwrap();
        b.restored_used = vec!["1-1".into(), "1-2".into()];
        let before = b.clone();
        b.begin_edit(1, &["1-1".into(), "1-2".into()], &[250, 260]).unwrap();
        assert_eq!((b.weights.clone(), b.stack_max, b.is_complete()), (vec![250, 260], 2, true));
        b.unstack(1).unwrap();
        assert_eq!(why(b.toggle_discard("1-1")), "used", "紙はまだ前のまま");
        b.end_edit(false);
        let used = |b: &Board| { let mut u = b.restored_used.clone(); u.sort(); u };
        assert_eq!((used(&b), b.weights.clone(), b.stack_max, b.slots.clone()), (used(&before), before.weights.clone(), 4, before.slots.clone()));
    }
}
