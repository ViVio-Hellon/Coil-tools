//! 画面が居なくなったら終わる(元: `common/idle_exit.py`。決まりの理由はそちらの説明)。
//!
//! 画面の名乗りごとに生き死にを持ち、**1枚でも生きていれば終わらない**。名乗らない画面は全部で1枚

use crate::log;

/// 心拍が途切れてから終わるまで(秒)。表の画面は3分、裏の画面は12時間(連携契約 v1 §10)
pub const IDLE_SEC: f64 = 180.0;
pub const HIDDEN_SEC: f64 = 12.0 * 60.0 * 60.0;
/// 「閉じました」を受けてから終わるまで(秒)。再読込でも閉じた合図は飛ぶ
pub const GRACE_SEC: f64 = 8.0;
pub const TICK_SEC: f64 = 2.0;
/// 見張りの刻みがこれ以上飛んだら、スリープから戻ったとみなす
pub const WAKE_GAP_SEC: f64 = 15.0;
/// 覚えておく画面の数の上限
pub const MAX_SCREENS: usize = 64;

const LOG: &str = "coil_packing_tools.idle_exit";
const CLOSED: &str = "画面が閉じられました";

#[derive(Default)]
struct Screen {
    /// 最後の心拍。None = まだ1度も
    seen: Option<f64>,
    leaving_at: Option<f64>,
    /// 裏に回っている。心拍が間引かれるので待たない
    hidden: bool,
}

/// 画面の名乗りを、覚えてよい形にする
pub fn client_name(client: &str) -> String {
    client.chars().take(64).filter(|c| c.is_alphanumeric() || "-_.".contains(*c)).collect()
}

fn named(client: &str) -> String {
    if client.is_empty() { String::new() } else { format!("({client})") }
}

#[derive(Default)]
pub struct Watch {
    /// 覚えた順
    screens: Vec<(String, Screen)>,
    last: Option<(f64, f64)>,
    /// スリープから戻って、まだどの画面からも心拍が届いていない
    after_wake: bool,
}

impl Watch {
    fn at(&self, client: &str) -> Option<usize> {
        self.screens.iter().position(|(k, _)| k == client)
    }

    /// 画面からの合図1つ(元: `signal`)。`replaces` は同じタブの前の名乗り
    pub fn signal(&mut self, client: &str, leaving: bool, hidden: Option<bool>, replaces: &str, mono: f64) {
        let old = client_name(replaces);
        if !old.is_empty() && old != client_name(client) {
            self.forget(&old);
        }
        if leaving {
            self.leaving(client, mono);
        } else {
            // 「裏に回った」は閉じた合図を取り消さない(閉じるときは両方が、決まっていない順で届く)
            self.beat(client, hidden, hidden == Some(true), mono);
        }
    }

    pub fn beat(&mut self, client: &str, hidden: Option<bool>, keep_leaving: bool, now: f64) {
        let client = client_name(client);
        if self.at(&client).is_none() {
            while self.screens.len() >= MAX_SCREENS {
                let seen = |s: &Screen| s.seen.unwrap_or(0.0);
                let oldest = (0..self.screens.len()).min_by(|&a, &b| seen(&self.screens[a].1).total_cmp(&seen(&self.screens[b].1)));
                self.screens.remove(oldest.unwrap_or(0));
            }
            self.screens.push((client.clone(), Screen::default()));
            if !client.is_empty() {
                log::info(LOG, &format!("画面が開きました: {client}(見ている画面 {} 枚)", self.screens.len()));
            }
        }
        if std::mem::take(&mut self.after_wake) {
            // ブラウザが動き出した。ここから全部の画面を数え直す
            self.screens.iter_mut().filter(|(_, s)| s.seen.is_some()).for_each(|(_, s)| s.seen = Some(now));
            log::info(LOG, &format!("スリープから戻って最初の心拍が届きました{}。ここから心拍を待つ時間を数えます", named(&client)));
        }
        let Some(i) = self.at(&client) else { return };
        let s = &mut self.screens[i].1;
        s.seen = Some(now);
        if !keep_leaving {
            s.leaving_at = None;
        }
        if let Some(hidden) = hidden.filter(|h| *h != s.hidden) {
            s.hidden = hidden;
            log::info(LOG, &format!("画面{}が{}に回りました{}", named(&client), if hidden { "裏" } else { "前" },
                                    if hidden { "(心拍が止まっても終了しません)" } else { "" }));
        }
    }

    /// 同じタブで開き直された画面を、すぐ忘れる(捨てられたタブは何の合図も出さない)
    pub fn forget(&mut self, client: &str) -> bool {
        let client = client_name(client);
        let Some(i) = self.at(&client).filter(|_| !client.is_empty()) else { return false };
        self.screens.remove(i);
        log::info(LOG, &format!("画面({client})は同じタブで開き直されたので、数えるのをやめます"));
        true
    }

    pub fn leaving(&mut self, client: &str, now: f64) {
        let client = client_name(client);
        let Some(i) = self.at(&client).filter(|&i| self.screens[i].1.seen.is_some()) else { return };
        self.screens[i].1.leaving_at = Some(now);
        let others = self.screens.iter().filter(|(k, s)| *k != client && s.seen.is_some() && s.leaving_at.is_none()).count();
        log::info(LOG, &if others > 0 {
            format!("画面{}が閉じました。ほかに {others} 枚開いているあいだは終了しません", named(&client))
        } else {
            format!("画面が閉じました。{}秒 待って終了します", GRACE_SEC.round_ties_even())
        });
    }

    /// 見張りの刻みが飛んでいたら、スリープから戻ったとみなす。飛んだ秒数(飛んでいなければ 0)
    pub fn check_wake(&mut self, wall: f64, mono: f64) -> f64 {
        let Some((last_wall, last_mono)) = self.last.replace((wall, mono)) else { return 0.0 };
        let gap = (wall - last_wall).max(mono - last_mono) - TICK_SEC;
        if gap < WAKE_GAP_SEC {
            return 0.0;
        }
        for (_, s) in &mut self.screens {
            s.seen = s.seen.map(|_| mono);
            s.leaving_at = None;
        }
        self.after_wake = self.screens.iter().any(|(_, s)| s.seen.is_some());
        log::info(LOG, &format!("スリープ(または長い停止)から戻りました(約{}秒)。画面の心拍が届くまで終了しません", gap.round_ties_even()));
        gap
    }

    fn gone(&self, s: &Screen, now: f64) -> Option<String> {
        let seen = s.seen?;
        if s.leaving_at.is_some_and(|at| now - at >= GRACE_SEC) {
            return Some(CLOSED.into());
        }
        if self.after_wake {
            return None;
        }
        if s.hidden {
            return (now - seen >= HIDDEN_SEC).then(|| format!("裏に回ったまま {}時間 心拍がありません", (HIDDEN_SEC / 3600.0).round_ties_even()));
        }
        (now - seen >= IDLE_SEC).then(|| format!("{}秒 心拍がありません", IDLE_SEC.round_ties_even()))
    }

    /// 終わってよければ理由。1枚でも生きていれば None(居なくなった画面はここで忘れる)
    pub fn overdue(&mut self, now: f64) -> Option<String> {
        let live = self.screens.iter().filter(|(_, s)| s.seen.is_some()).count();
        let gone: Vec<(String, String)> = self.screens.iter().filter_map(|(k, s)| Some((k.clone(), self.gone(s, now)?))).collect();
        if live == 0 {
            return None;
        }
        if gone.len() < live {
            if !gone.is_empty() {
                self.screens.retain(|(k, _)| !gone.iter().any(|(g, _)| g == k));
                let left: Vec<String> = self.screens.iter().map(|(k, s)| {
                    format!("{}{}", if k.is_empty() { "名乗らない画面" } else { k }, if s.hidden { "(裏)" } else { "" })
                }).collect();
                log::info(LOG, &format!("画面を {} 枚見送りました(残り {} 枚: {})", gone.len(), self.screens.len(), left.join(", ")));
            }
            return None;
        }
        // 閉じた画面があれば、それを理由にする
        gone.iter().find(|(_, why)| why == CLOSED).or(gone.first()).map(|(_, why)| why.clone())
    }
}
