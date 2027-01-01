//! 画面ごとの「保存していない入力」(元: `common/control_state.py`)。心拍に添えて届く

use serde_json::{json, Map, Value as J};

use super::idle::{HIDDEN_SEC, IDLE_SEC, MAX_SCREENS, WAKE_GAP_SEC};
use crate::pyjson::py_str;

/// はじめの n 文字
pub fn cut(text: &str, n: usize) -> String {
    text.chars().take(n).collect()
}
/// 名前の一覧(50件まで・1つ200文字まで)
pub fn names(labels: &[J]) -> Vec<String> {
    labels.iter().take(50).map(|x| cut(&py_str(x), 200)).collect()
}
/// 打っていた値(200件まで)。知らない形は飛ばす
pub fn fields(items: &[J]) -> Vec<J> {
    items.iter().take(200).filter_map(J::as_object).map(|f: &Map<String, J>| {
        J::Object(["screen", "label", "value"].iter().map(|k| {
            (k.to_string(), json!(cut(&f.get(*k).map_or(String::new(), py_str), 300)))
        }).collect())
    }).collect()
}
/// ほかの画面に無い名前を足す(1つの画面の中で重なった名前は、送られたとおりに出す)
pub fn add_new(out: &mut Vec<String>, more: &[String]) {
    let new: Vec<String> = more.iter().filter(|n| !out.contains(n)).cloned().collect();
    out.extend(new);
}

#[derive(Default)]
struct Page {
    at: f64,
    hidden: bool,
    labels: Vec<String>,
    fields: Vec<J>,
}
impl Page {
    fn live(&self, now: f64) -> bool {
        now - self.at < if self.hidden { HIDDEN_SEC } else { IDLE_SEC }
    }
}

/// 画面の合図1つ。`labels` が None なら、入力の有無は前のまま
#[derive(Default)]
pub struct Signal<'a> {
    pub client: &'a str,
    pub hidden: Option<bool>,
    pub leaving: bool,
    pub replaces: &'a str,
    pub labels: Option<&'a [J]>,
    pub fields: Option<&'a [J]>,
}

#[derive(Default)]
pub struct Pages {
    pages: Vec<(String, Page)>,
    /// 閉じた合図が来た画面。あとから届く「裏に回った」合図で生き返らせない
    closed: Vec<String>,
    /// 1度でも画面から合図が来たか
    pub ever: bool,
    last: Option<(f64, f64)>,
}

impl Pages {
    pub fn page(&mut self, s: &Signal<'_>, now: f64) {
        let client = cut(s.client, 64);
        if client.is_empty() {
            return;
        }
        if !s.replaces.is_empty() {
            let old = cut(s.replaces, 64);
            self.pages.retain(|(k, _)| *k != old);
        }
        if s.leaving {
            self.pages.retain(|(k, _)| *k != client);
            self.closed.retain(|k| *k != client);
            self.closed.push(client);
            let over = self.closed.len().saturating_sub(MAX_SCREENS);
            self.closed.drain(..over);
            return;
        }
        if self.closed.contains(&client) {
            if s.hidden != Some(false) {
                return;
            }
            self.closed.retain(|k| *k != client);               // 表の心拍が来た = 開き直された
        }
        self.ever = true;
        if !self.pages.iter().any(|(k, _)| *k == client) {
            if self.pages.len() >= MAX_SCREENS {
                let oldest = (0..self.pages.len()).min_by(|&a, &b| self.pages[a].1.at.total_cmp(&self.pages[b].1.at));
                self.pages.remove(oldest.unwrap_or(0));
            }
            self.pages.push((client.clone(), Page::default()));
        }
        let Some((_, p)) = self.pages.iter_mut().find(|(k, _)| *k == client) else { return };
        p.at = now;
        p.hidden = s.hidden.unwrap_or(p.hidden);
        if let Some(labels) = s.labels {
            p.labels = names(labels);
            p.fields = fields(s.fields.unwrap_or(&[]));
        }
    }

    /// 保存していない入力の名前。`live_only` でなければ、黙ってしまった画面のものも数える
    pub fn unsaved(&self, live_only: bool, now: f64) -> Vec<String> {
        let mut out = vec![];
        self.pages.iter().filter(|(_, p)| !live_only || p.live(now)).for_each(|(_, p)| add_new(&mut out, &p.labels));
        out
    }

    /// (名前, 打っていた値)。強制で止める前の控え用(古くても使う)
    pub fn values(&self) -> (Vec<String>, Vec<J>) {
        (self.unsaved(false, 0.0), self.pages.iter().flat_map(|(_, p)| p.fields.clone()).collect())
    }

    pub fn live(&self, now: f64) -> usize {
        self.pages.iter().filter(|(_, p)| p.live(now)).count()
    }

    /// 見張りの刻みが飛んでいたら(スリープ)、画面の音沙汰を数え直す
    pub fn skip_sleep(&mut self, wall: f64, mono: f64) -> bool {
        let Some(last) = self.last.replace((wall, mono)) else { return false };
        if (wall - last.0).max(mono - last.1) < WAKE_GAP_SEC {
            return false;
        }
        self.pages.iter_mut().for_each(|(_, p)| p.at = mono);
        true
    }
}
