//! 試し刷りの測った値から、印刷の補正(倍率・ずらし)を出す(元: `services/label_align.py`)。

use serde_json::{json, Value as J};

use crate::pynum::{py_float, strip};

/// 測定線の長さ(mm)
pub const SPAN_MM: f64 = 100.0;
/// 基準十字の位置(紙の左上から・mm)
pub const CROSS_MM: f64 = 20.0;
const OFFSET: (f64, f64) = (-50.0, 50.0);
const SCALE: (f64, f64) = (50.0, 150.0);
const SPAN_TOLERANCE: f64 = 25.0;
const CROSS_TOLERANCE: f64 = 40.0;
const AXIS_DIFF_WARN_MM: f64 = 0.5;

/// 補正
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Calibration {
    pub offset_x: f64,
    pub offset_y: f64,
    pub scale_pct: f64,
}

impl Default for Calibration {
    fn default() -> Self {
        Self { offset_x: 0.0, offset_y: 0.0, scale_pct: 100.0 }
    }
}

#[derive(Clone, Debug)]
pub struct AlignResult {
    pub cal: Calibration,
    pub messages: Vec<String>,
    pub clamped: bool,
}

impl AlignResult {
    pub fn to_json(&self) -> J {
        json!({"offsetXMm": self.cal.offset_x, "offsetYMm": self.cal.offset_y, "scalePct": self.cal.scale_pct,
               "messages": self.messages, "clamped": self.clamped})
    }
}

/// 打った値。空は None・数でなければ断る。全角の数字も読む
fn number(raw: &J, label: &str) -> Result<Option<f64>, String> {
    if raw.is_null() {
        return Ok(None);
    }
    let shown = crate::pyjson::py_str(raw);
    let s: String = strip(&shown).chars().map(|c| match c {
        '０'..='９' => char::from(b'0' + (c as u32 - '０' as u32) as u8),
        '．' => '.',
        '－' => '-',
        c => c,
    }).collect();
    if s.is_empty() {
        return Ok(None);
    }
    py_float(&s).map(Some).ok_or(format!("{label} は数字で入れてください（入力: {shown}）"))
}

fn round2(v: f64) -> f64 {
    if !v.is_finite() {
        return v;
    }
    format!("{:.2}", v + 0.0).parse().unwrap_or(v)
}

fn clamp(v: f64, (lo, hi): (f64, f64)) -> (f64, bool) {
    if v < lo {
        (lo, true)
    } else if v > hi {
        (hi, true)
    } else {
        (v, false)
    }
}

fn or(v: f64, instead: f64) -> f64 {
    if v == 0.0 { instead } else { v }
}

/// 測った値から新しい補正を出す。空の欄は触らない
pub fn plan(cur: Calibration, span_x: &J, span_y: &J, cross_x: &J, cross_y: &J) -> Result<AlignResult, String> {
    let sx = number(span_x, "横の測定線")?;
    let sy = number(span_y, "縦の測定線")?;
    let cx = number(cross_x, "基準十字までの横")?;
    let cy = number(cross_y, "基準十字までの縦")?;
    let old = Some(or(cur.scale_pct, 100.0)).filter(|s| !(*s <= 0.0)).unwrap_or(100.0);
    let (mut msgs, mut clamped, mut scale) = (vec![], false, old);

    let mut spans = vec![];
    for (v, name) in [(sx, "横"), (sy, "縦")] {
        let Some(v) = v else { continue };
        if (v - SPAN_MM).abs() > SPAN_TOLERANCE {
            return Err(format!("{name}の測定線の実測 {v:.1}mm は {SPAN_MM:.0}mm から離れすぎています。測る線を間違えていないか確認してください。"));
        }
        spans.push(v);
    }
    if !spans.is_empty() {
        if spans.len() == 2 && (spans[0] - spans[1]).abs() >= AXIS_DIFF_WARN_MM {
            msgs.push(format!("横 {:.1}mm と縦 {:.1}mm で {:.1}mm 違います。倍率は 1 つしか持てないので平均で合わせました。\
                               段の位置を優先するなら縦だけを入れてください。", spans[0], spans[1], (spans[0] - spans[1]).abs()));
        }
        let avg = spans.iter().sum::<f64>() / spans.len() as f64;
        let (s, c) = clamp(round2(old * SPAN_MM / avg), SCALE);
        (scale, clamped) = (s, c);
        if c {
            msgs.push(format!("倍率は {:.0}〜{:.0}% までです。上限で止めました。", SCALE.0, SCALE.1));
        }
    }

    let (mut x, mut y) = (cur.offset_x, cur.offset_y);
    for (v, name, at) in [(cx, "横", &mut x), (cy, "縦", &mut y)] {
        let Some(v) = v else { continue };
        if (v - CROSS_MM).abs() > CROSS_TOLERANCE {
            return Err(format!("基準十字までの{name} {v:.1}mm は {CROSS_MM:.0}mm から離れすぎています。\
                                紙の端から十字の線までを測っているか確認してください。"));
        }
        *at = round2(*at + (CROSS_MM * (old / 100.0) - v * (scale / 100.0)));
    }
    let ((x, c1), (y, c2)) = (clamp(x, OFFSET), clamp(y, OFFSET));
    if c1 || c2 {
        clamped = true;
        msgs.push(format!("補正は {:+.0}〜{:+.0}mm までです。端で止めました。", OFFSET.0, OFFSET.1));
    }
    if [sx, sy, cx, cy].iter().all(Option::is_none) {
        return Err("実測値をどれか 1 つは入れてください。".into());
    }
    let cal = Calibration { offset_x: round2(x), offset_y: round2(y), scale_pct: round2(scale) };
    Ok(AlignResult { cal, messages: msgs, clamped })
}

/// いまの補正から少し動かす
pub fn nudge(cur: Calibration, dx: &J, dy: &J, dscale: &J) -> Result<AlignResult, String> {
    let dx = number(dx, "横の移動量")?.unwrap_or(0.0);
    let dy = number(dy, "縦の移動量")?.unwrap_or(0.0);
    let ds = number(dscale, "倍率の増減")?.unwrap_or(0.0);
    let (offset_x, c1) = clamp(round2(cur.offset_x + dx), OFFSET);
    let (offset_y, c2) = clamp(round2(cur.offset_y + dy), OFFSET);
    let (scale_pct, c3) = clamp(round2(or(cur.scale_pct, 100.0) + ds), SCALE);
    let clamped = c1 || c2 || c3;
    let messages = if clamped { vec!["設定できる範囲の端で止めました。".into()] } else { vec![] };
    Ok(AlignResult { cal: Calibration { offset_x, offset_y, scale_pct }, messages, clamped })
}

/// いまの補正を現場の言葉で。`html` なら量を太字に
pub fn describe(cal: Calibration, html: bool) -> String {
    let strong = |t: String| if html { format!("<b>{t}</b>") } else { t };
    let (x, y, s) = (cal.offset_x, cal.offset_y, or(cal.scale_pct, 100.0));
    let mut parts = vec![];
    if x.abs() >= 0.005 {
        parts.push(format!("{}へ {}", if x > 0.0 { "右" } else { "左" }, strong(format!("{:.1}mm", x.abs()))));
    }
    if y.abs() >= 0.005 {
        parts.push(format!("{}へ {}", if y > 0.0 { "下" } else { "上" }, strong(format!("{:.1}mm", y.abs()))));
    }
    let sized = (s - 100.0).abs() >= 0.005;
    let size = format!("大きさ {}", strong(format!("{s:.2}%")));
    match (parts.is_empty(), sized) {
        (true, false) => format!("いまは{}で刷っています。", strong("ずらさず・等倍".into())),
        (false, true) => format!("いまは {} ずらし、{size} で刷っています。", parts.join("・")),
        (false, false) => format!("いまは {} ずらして刷っています。", parts.join("・")),
        (true, true) => format!("いまは 位置はそのまま、{size} で刷っています。"),
    }
}
