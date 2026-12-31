//! Code 39 のバーコード(元: `services/barcode39.py`)。SVG で描く形と、バーコードのフォントで出す形

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

use crate::pynum::strip;

/// 5本の線と4つの間。n = 細い・w = 太い
const PATTERNS: [(char, &str); 44] = [
    ('0', "nnnwwnwnn"), ('1', "wnnwnnnnw"), ('2', "nnwwnnnnw"), ('3', "wnwwnnnnn"), ('4', "nnnwwnnnw"), ('5', "wnnwwnnnn"),
    ('6', "nnwwwnnnn"), ('7', "nnnwnnwnw"), ('8', "wnnwnnwnn"), ('9', "nnwwnnwnn"), ('A', "wnnnnwnnw"), ('B', "nnwnnwnnw"),
    ('C', "wnwnnwnnn"), ('D', "nnnnwwnnw"), ('E', "wnnnwwnnn"), ('F', "nnwnwwnnn"), ('G', "nnnnnwwnw"), ('H', "wnnnnwwnn"),
    ('I', "nnwnnwwnn"), ('J', "nnnnwwwnn"), ('K', "wnnnnnnww"), ('L', "nnwnnnnww"), ('M', "wnwnnnnwn"), ('N', "nnnnwnnww"),
    ('O', "wnnnwnnwn"), ('P', "nnwnwnnwn"), ('Q', "nnnnnnwww"), ('R', "wnnnnnwwn"), ('S', "nnwnnnwwn"), ('T', "nnnnwnwwn"),
    ('U', "wwnnnnnnw"), ('V', "nwwnnnnnw"), ('W', "wwwnnnnnn"), ('X', "nwnnwnnnw"), ('Y', "wwnnwnnnn"), ('Z', "nwwnwnnnn"),
    ('-', "nwnnnnwnw"), ('.', "wwnnnnwnn"), (' ', "nwwnnnwnn"), ('$', "nwnwnwnnn"), ('/', "nwnwnnnwn"), ('+', "nwnnnwnwn"),
    ('%', "nnnwnwnwn"), ('*', "nwnnwnwnn"),
];

/// 太い線は細い線の何倍か
/// 下に出す文字の高さ(mm)
pub const TEXT_MM: f64 = 3.0;
const WIDE_RATIO: f64 = 2.5;
const INTER_CHAR_GAP: f64 = 1.0;
/// 静止帯の下限(0.1 インチ)と、細い線の何本ぶんか
pub const MIN_QUIET_MM: f64 = 2.54;
const QUIET_RATIO: f64 = 10.0;
/// 横に引き伸ばす上限
const MAX_FONT_STRETCH: f64 = 4.0;

fn pattern(c: char) -> Option<&'static str> {
    PATTERNS.iter().find(|p| p.0 == c).map(|p| p.1)
}

/// Code 39 で表せない文字が入っている
#[derive(Debug, Clone, PartialEq)]
pub struct Code39Error(pub String);

/// 前後の `*` を取って大文字に
pub fn normalize(text: &str) -> String {
    let s = strip(text);
    let inner = (s.chars().count() >= 2).then(|| s.strip_prefix('*').and_then(|t| t.strip_suffix('*'))).flatten();
    inner.unwrap_or(s).to_uppercase()
}

/// バーの下に添える文字
pub fn caption(text: &str) -> String {
    let data = normalize(text);
    if data.is_empty() { data } else { format!("*{data}*") }
}

pub fn encodable(text: &str) -> bool {
    normalize(text).chars().all(|c| pattern(c).is_some())
}

pub fn unsupported_chars(text: &str) -> Vec<char> {
    normalize(text).chars().filter(|c| pattern(*c).is_none()).collect::<std::collections::BTreeSet<_>>().into_iter().collect()
}

/// (線か, 幅)の並び。幅は細い線が 1
fn elements(data: &str) -> Vec<(bool, f64)> {
    let chars: Vec<char> = format!("*{data}*").chars().collect();
    let mut out = vec![];
    for (i, c) in chars.iter().enumerate() {
        for (j, kind) in pattern(*c).unwrap_or("").chars().enumerate() {
            out.push((j % 2 == 0, if kind == 'w' { WIDE_RATIO } else { 1.0 }));
        }
        if i + 1 != chars.len() {
            out.push((false, INTER_CHAR_GAP));
        }
    }
    out
}

fn check(text: &str) -> Result<String, Code39Error> {
    let data = normalize(text);
    // Python は normalize を2回通した文字で確かめる(中にもう1組の * があっても同じ答えにする)
    if encodable(&data) {
        return Ok(data);
    }
    Err(Code39Error(format!("Code 39 で表せない文字: {}", unsupported_chars(text).into_iter().collect::<String>())))
}

/// 細い線の何本ぶんの幅か
pub fn modules(text: &str) -> Result<f64, Code39Error> {
    Ok(elements(&check(text)?).iter().map(|e| e.1).sum())
}

/// 静止帯(mm)
pub fn quiet_zone_mm(width_mm: f64, total: f64) -> f64 {
    if total <= 0.0 || width_mm <= 0.0 {
        return MIN_QUIET_MM;
    }
    (QUIET_RATIO * width_mm / (total + QUIET_RATIO * 2.0)).max(MIN_QUIET_MM).min(width_mm * 0.4)
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// SVG で描く。`text_mm` は下に添える文字の大きさ
pub fn svg(text: &str, width: f64, height: f64, text_mm: f64) -> Result<String, Code39Error> {
    if normalize(text).is_empty() {
        return Ok(String::new());
    }
    let data = check(text)?;
    let elems = elements(&data);
    let total: f64 = elems.iter().map(|e| e.1).sum();
    let quiet = quiet_zone_mm(width, total);
    let unit = (width - quiet * 2.0).max(0.1) / total;
    let bar_h = (height - (text_mm + 0.6)).max(1.0);
    let mut out = format!(
        "<svg class=\"bc39\" viewBox=\"0 0 {width:.4} {height:.4}\" width=\"{width:.4}mm\" height=\"{height:.4}mm\" \
         preserveAspectRatio=\"none\" shape-rendering=\"crispEdges\" role=\"img\" aria-label=\"{}\">\
         <rect x=\"0\" y=\"0\" width=\"{width:.4}\" height=\"{height:.4}\" fill=\"#fff\"/>", esc(&data));
    let mut x = quiet;
    for (bar, w) in elems {
        let bw = w * unit;
        if bar {
            out.push_str(&format!("<rect x=\"{x:.4}\" y=\"0\" width=\"{bw:.4}\" height=\"{bar_h:.4}\" fill=\"#000\"/>"));
        }
        x += bw;
    }
    out.push_str(&format!("<text x=\"{:.4}\" y=\"{:.4}\" font-size=\"{text_mm:.3}\" text-anchor=\"middle\" \
                           font-family=\"Consolas, monospace\" fill=\"#000\">{}</text></svg>",
                          width / 2.0, height - 0.4, esc(&caption(&data))));
    Ok(out)
}

/// バーコードのフォントで出す。フォントの幅が分かれば、枠いっぱいへ横に伸ばす(太い細いの比は変わらない)
pub fn font_html(text: &str, width: f64, height: f64, family: &str, text_mm: f64, font: Option<&Path>) -> String {
    let data = normalize(text);
    if data.is_empty() {
        return String::new();
    }
    let bar_h = (height - (text_mm + 0.6)).max(1.0);
    let size = bar_h * 0.92;
    let mut style = format!("height:{bar_h:.3}mm;font-family:{};font-size:{size:.3}mm;line-height:{bar_h:.3}mm;", css_family(family));
    let framed = format!("*{data}*");
    if let Some(em) = font.and_then(|f| text_width_em(f, &framed)).filter(|em| *em > 0.0) {
        let natural = em * size;
        let quiet = modules(&data).map_or(MIN_QUIET_MM, |m| quiet_zone_mm(width, m));
        let target = ((width - quiet * 2.0) * 0.97).max(0.1);
        if natural > 0.0 {
            let stretch = (target / natural).min(MAX_FONT_STRETCH);
            if (stretch - 1.0).abs() > 0.01 {
                style.push_str(&format!("display:inline-block;transform:scaleX({stretch:.4});transform-origin:center center;"));
            }
        }
    }
    format!("<div class=\"bcwrap\" style=\"width:100%;text-align:center;\"><div class=\"bcfont\" style=\"{}\">{}</div></div>\
             <div class=\"bctext\" style=\"font-size:{text_mm:.3}mm;\">{}</div>", esc(&style), esc(&framed), esc(&caption(&data)))
}

/// フォント名を CSS の引用符の中へ入れられる形に。`'` は落とさない(名前が合わなくなる)
pub fn css_family_name(family: &str) -> String {
    strip(&family.replace(['"', '\\', '<', '>', '\r', '\n', '\t'], "")).into()
}

/// `url("…")` の中へ入れられる形に
pub fn css_url_path(name: &str) -> String {
    strip(&name.replace(['"', '\\', '<', '>', '(', ')', '\r', '\n', '\t', ' '], "")).into()
}

fn css_family(family: &str) -> String {
    let f = css_family_name(family);
    if f.is_empty() { "monospace".into() } else { format!("\"{f}\", monospace") }
}

// ------------------------------------------------------------------ フォントのファイル
fn u16at(d: &[u8], p: usize) -> Option<u16> {
    Some(u16::from_be_bytes(d.get(p..p.checked_add(2)?)?.try_into().ok()?))
}
fn u32at(d: &[u8], p: usize) -> Option<u32> {
    Some(u32::from_be_bytes(d.get(p..p.checked_add(4)?)?.try_into().ok()?))
}

/// ファイルの中の名前(ファミリー名)。読めなければ空
pub fn font_family_of(path: &Path) -> String {
    std::fs::read(path).ok().and_then(|d| family_in(&d)).unwrap_or_default()
}

fn family_in(d: &[u8]) -> Option<String> {
    if d.len() < 12 {
        return None;
    }
    let mut found = None;
    for i in 0..u16at(d, 4)? as usize {
        let p = 12 + 16 * i;
        if p + 16 > d.len() {
            return None;
        }
        if &d[p..p + 4] == b"name" {
            found = Some((u32at(d, p + 8)? as usize, u32at(d, p + 12)?));
            break;
        }
    }
    let (off, _) = found.filter(|(off, len)| *len > 0 && off + 6 <= d.len())?;
    let (count, strings) = (u16at(d, off + 2)? as usize, u16at(d, off + 4)? as usize);
    let mut best = String::new();
    for i in 0..count {
        let p = off + 6 + 12 * i;
        if p + 12 > d.len() {
            break;
        }
        let (platform, name_id) = (u16at(d, p)?, u16at(d, p + 6)?);
        if name_id != 1 {
            continue;
        }
        let from = (off + strings + u16at(d, p + 10)? as usize).min(d.len());
        let raw = &d[from..(from + u16at(d, p + 8)? as usize).min(d.len())];
        let name = if platform == 3 {
            if raw.len() % 2 == 1 {
                continue;
            }
            match String::from_utf16(&raw.chunks(2).map(|b| u16::from_be_bytes([b[0], b[1]])).collect::<Vec<_>>()) {
                Ok(n) => n,
                Err(_) => continue,
            }
        } else {
            raw.iter().map(|b| *b as char).collect()
        };
        let name = strip(&name);
        // Windows の名前を優先する
        if !name.is_empty() && (platform == 3 || best.is_empty()) {
            best = name.into();
            if platform == 3 {
                break;
            }
        }
    }
    Some(best)
}

/// フォント置き場の (ファイル名, 中の名前)。名前の順
pub fn list_fonts(dir: &Path) -> Vec<(String, String)> {
    let mut names: Vec<String> = std::fs::read_dir(dir).into_iter().flatten().flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| { let l = n.to_lowercase(); l.ends_with(".ttf") || l.ends_with(".otf") })
        .filter(|n| dir.join(n).is_file()).collect();
    names.sort();
    names.into_iter().map(|n| { let f = font_family_of(&dir.join(&n)); (n, f) }).collect()
}

/// 設定のフォント名と**中の名前が合う**ファイル。合わなければ None(別のフォントで刷らない)
pub fn pick_font_file<'a>(fonts: &'a [(String, String)], family: &str) -> Option<&'a str> {
    let norm = |s: &str| s.to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect::<String>();
    let want = norm(family);
    if want.is_empty() {
        return None;
    }
    fonts.iter().find(|f| norm(&f.1) == want).map(|f| f.0.as_str())
}

/// 文字の幅を測るのに使う分だけ
struct Metrics {
    upem: u16,
    cmap: HashMap<u32, u32>,
    advance: Vec<u16>,
}

fn cmap_in(d: &[u8], off: usize) -> Option<HashMap<u32, u32>> {
    let mut best: Option<(u8, usize)> = None;
    for i in 0..u16at(d, off + 2)? as usize {
        let p = off + 4 + 8 * i;
        if p + 8 > d.len() {
            break;
        }
        let score = match (u16at(d, p)?, u16at(d, p + 2)?) {
            (3, 10) => 5,
            (3, 1) => 4,
            (0, 4) | (0, 3) => 3,
            (3, 0) => 2,
            (1, 0) => 1,
            _ => 0,
        };
        if best.is_none_or(|b| score > b.0) {
            best = Some((score, off + u32at(d, p + 4)? as usize));
        }
    }
    let mut m = HashMap::new();
    let Some((_, so)) = best.filter(|b| b.1 + 2 <= d.len()) else { return Some(m) };
    match u16at(d, so)? {
        4 => {
            let seg2 = u16at(d, so + 6)? as usize;
            let (ends, starts) = (so + 14, so + 16 + seg2);
            let (deltas, ranges) = (starts + seg2, starts + seg2 * 2);
            d.get(ranges..ranges + seg2 / 2 * 2)?;
            for i in 0..seg2 / 2 {
                let (end, start) = (u16at(d, ends + i * 2)?, u16at(d, starts + i * 2)?);
                let (delta, range) = (u16at(d, deltas + i * 2)?, u16at(d, ranges + i * 2)? as usize);
                for c in start..=end {
                    let g = if range == 0 {
                        c.wrapping_add(delta)
                    } else {
                        match u16at(d, ranges + i * 2 + range + (c - start) as usize * 2) {
                            None => continue,
                            Some(0) => 0,
                            Some(g) => g.wrapping_add(delta),
                        }
                    };
                    if g != 0 {
                        m.insert(c as u32, g as u32);
                    }
                }
            }
        }
        12 => {
            for i in 0..(u32at(d, so + 12)? as usize).min(10000) {
                let p = so + 16 + 12 * i;
                if p + 12 > d.len() {
                    break;
                }
                let (start, end, first) = (u32at(d, p)?, u32at(d, p + 4)?, u32at(d, p + 8)?);
                for c in start..=end.min(start.saturating_add(0xFFFF)) {
                    m.insert(c, first.wrapping_add(c - start));
                }
            }
        }
        6 => {
            let (first, count) = (u16at(d, so + 6)? as u32, u16at(d, so + 8)? as usize);
            for i in 0..count {
                m.insert(first + i as u32, u16at(d, so + 10 + i * 2)? as u32);
            }
        }
        0 => m.extend((0..256).filter_map(|c| Some((c as u32, *d.get(so + 6 + c)? as u32)))),
        _ => {}
    }
    Some(m)
}

fn metrics_in(d: &[u8]) -> Option<Metrics> {
    let mut tables = HashMap::new();
    for i in 0..u16at(d, 4)? as usize {
        let p = 12 + 16 * i;
        if p + 16 > d.len() {
            break;
        }
        tables.insert(&d[p..p + 4], u32at(d, p + 8)? as usize);
    }
    let at = |tag: &str| tables.get(tag.as_bytes()).copied();
    let (head, hhea, hmtx) = (at("head")?, at("hhea")?, at("hmtx")?);
    let upem = u16at(d, head + 18)?;
    let count = u16at(d, hhea + 34)? as usize;
    let cmap = cmap_in(d, at("cmap")?)?;
    let advance: Vec<u16> = (0..count).map_while(|g| u16at(d, hmtx + 4 * g)).collect();
    (upem != 0 && !cmap.is_empty()).then_some(Metrics { upem, cmap, advance })
}

/// (大きさ・更新日時, 測った結果)。フォントが置き換わったら読み直す
type Cached = ((u64, Option<SystemTime>), Option<Arc<Metrics>>);

fn metrics(path: &Path) -> Option<Arc<Metrics>> {
    static CACHE: OnceLock<Mutex<HashMap<std::path::PathBuf, Cached>>> = OnceLock::new();
    let st = std::fs::metadata(path).ok()?;
    let stamp = (st.len(), st.modified().ok());
    let mut cache = CACHE.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, got)) = cache.get(path).filter(|c| c.0 == stamp) {
        return got.clone();
    }
    let got = std::fs::read(path).ok().and_then(|d| metrics_in(&d)).map(Arc::new);
    cache.insert(path.into(), (stamp, got.clone()));
    got
}

/// その文字を出したときの幅(em)。1文字でも無ければ None
pub fn text_width_em(path: &Path, text: &str) -> Option<f64> {
    let m = metrics(path)?;
    let last = m.advance.last().copied().unwrap_or(0);
    let mut total = 0u64;
    for c in text.chars() {
        let g = *m.cmap.get(&(c as u32))? as usize;
        total += m.advance.get(g).copied().unwrap_or(last) as u64;
    }
    Some(total as f64 / m.upem as f64)
}
