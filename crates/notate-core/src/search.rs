//! 検索。全録音の本文・メモ・題名から、文字列の部分一致で探す。
//! 日本語なので形態素解析はせず、全角半角・ひらがなカタカナ・大文字小文字の違いだけ吸収する。
//! 空白で区切った語は、すべて含む項目（本文の 1 行・メモ 1 件・題名）だけが当たる。

use crate::attach::{self, Attachment};
use crate::library;
use crate::notes::{self, Note};
use crate::transcript::{RecordingMeta, Speaker};
use serde::Serialize;
use std::path::Path;

/// 正規化した文字列。`spans[i]` は i 文字目が元の文字列の何文字目から何文字目まで（終端を含まない）に当たるか。
pub struct Normalized {
    pub chars: Vec<char>,
    pub spans: Vec<(usize, usize)>,
}

/// 半角カタカナ（U+FF66..=FF9D）を、ひらがなの基本形に
fn halfwidth_kana_to_hira(c: char) -> Option<char> {
    const TABLE: &str = "をぁぃぅぇぉゃゅょっーあいうえおかきくけこさしすせそたちつてとなにぬねのはひふへほまみむめもやゆよらりるれろわん";
    let code = c as u32;
    if !(0xFF66..=0xFF9D).contains(&code) {
        return None;
    }
    // 半角の並びは「ｦ ｧｨｩｪｫ ｬｭｮ ｯ ｰ ｱｲｳｴｵ …」。ｰ だけは長音符のまま返す
    let i = (code - 0xFF66) as usize;
    TABLE.chars().nth(i).map(|h| if h == 'ー' { 'ー' } else { h })
}

/// 濁点を付けた形（付けられなければ None）
fn with_dakuten(c: char) -> Option<char> {
    let code = c as u32;
    match c {
        'う' => Some('ゔ'),
        'か'..='ち' if code % 2 == 1 => char::from_u32(code + 1),
        'つ' | 'て' | 'と' => char::from_u32(code + 1),
        'は' | 'ひ' | 'ふ' | 'へ' | 'ほ' => char::from_u32(code + 1),
        _ => None,
    }
}

/// 半濁点を付けた形
fn with_handakuten(c: char) -> Option<char> {
    match c {
        'は' | 'ひ' | 'ふ' | 'へ' | 'ほ' => char::from_u32(c as u32 + 2),
        _ => None,
    }
}

/// 全角英数記号→半角、半角カナ→全角、カタカナ→ひらがな、大文字→小文字、空白類→半角空白
pub fn normalize(s: &str) -> Normalized {
    let mut chars: Vec<char> = Vec::new();
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for (i, c) in s.chars().enumerate() {
        // 半角の濁点・半濁点は、直前の文字に合わせる
        if c == '\u{FF9E}' || c == '\u{FF9F}' {
            if let Some(last) = chars.last_mut() {
                let joined = if c == '\u{FF9E}' { with_dakuten(*last) } else { with_handakuten(*last) };
                if let Some(j) = joined {
                    *last = j;
                    spans.last_mut().unwrap().1 = i + 1;
                    continue;
                }
            }
        }
        let mut n = c;
        let code = c as u32;
        if c == '\u{3000}' || c.is_whitespace() {
            n = ' ';
        } else if (0xFF01..=0xFF5E).contains(&code) {
            n = char::from_u32(code - 0xFEE0).unwrap_or(c);
        } else if let Some(h) = halfwidth_kana_to_hira(c) {
            n = h;
        } else if (0x30A1..=0x30F6).contains(&code) || code == 0x30FD || code == 0x30FE {
            n = char::from_u32(code - 0x60).unwrap_or(c);
        }
        let mut lower = n.to_lowercase();
        let n = match (lower.next(), lower.next()) {
            (Some(l), None) => l,
            _ => n,
        };
        chars.push(n);
        spans.push((i, i + 1));
    }
    Normalized { chars, spans }
}

/// 正規化した文字列の文字列検索用に、文字列を正規化して文字の並びにする
pub fn normalize_to_string(s: &str) -> String {
    normalize(s).chars.into_iter().collect()
}

/// 検索語を空白で分けて正規化する（空の語は除く）
pub fn parse_query(q: &str) -> Vec<Vec<char>> {
    normalize(q)
        .chars
        .split(|c| *c == ' ')
        .filter(|w| !w.is_empty())
        .map(|w| w.to_vec())
        .collect()
}

/// 正規化済みの `hay` の中の `needle` の位置（重ならない順、[開始, 終了) の文字位置）
fn find_all(hay: &[char], needle: &[char]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    if needle.is_empty() || hay.len() < needle.len() {
        return out;
    }
    let mut i = 0;
    while i + needle.len() <= hay.len() {
        if hay[i..i + needle.len()] == *needle {
            out.push((i, i + needle.len()));
            i += needle.len();
        } else {
            i += 1;
        }
    }
    out
}

/// `text` が語をすべて含むなら、当たった範囲（元の文字列の文字位置、重なりをまとめ、開始順）
pub fn match_ranges(text: &str, words: &[Vec<char>]) -> Option<Vec<(usize, usize)>> {
    if words.is_empty() {
        return None;
    }
    let norm = normalize(text);
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for w in words {
        let found = find_all(&norm.chars, w);
        if found.is_empty() {
            return None;
        }
        for (s, e) in found {
            ranges.push((norm.spans[s].0, norm.spans[e - 1].1));
        }
    }
    ranges.sort();
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (s, e) in ranges {
        match merged.last_mut() {
            Some(last) if s <= last.1 => last.1 = last.1.max(e),
            _ => merged.push((s, e)),
        }
    }
    Some(merged)
}

/// 長い行は最初の当たりの周りだけ切り出す。返す範囲は UTF-16 の位置（画面の JavaScript の文字列と同じ数え方）。
pub fn snippet(text: &str, ranges: &[(usize, usize)], max_chars: Option<usize>) -> (String, Vec<[usize; 2]>) {
    let chars: Vec<char> = text.chars().collect();
    let (mut from, mut to) = (0usize, chars.len());
    if let (Some(max), Some(first)) = (max_chars, ranges.first()) {
        if chars.len() > max {
            from = first.0.saturating_sub(max / 4);
            to = (from + max).min(chars.len());
            from = to.saturating_sub(max);
        }
    }
    let mut out = String::new();
    let mut offset16 = 0usize;
    if from > 0 {
        out.push('…');
        offset16 = 1;
    }
    // 元の文字位置 → 切り出し後の UTF-16 位置
    let mut pos16: Vec<usize> = Vec::with_capacity(to - from + 1);
    let mut acc = offset16;
    for c in &chars[from..to] {
        pos16.push(acc);
        acc += c.len_utf16();
        out.push(*c);
    }
    pos16.push(acc);
    if to < chars.len() {
        out.push('…');
    }
    let mut r16 = Vec::new();
    for &(s, e) in ranges {
        let (s, e) = (s.max(from), e.min(to));
        if s < e {
            r16.push([pos16[s - from], pos16[e - from]]);
        }
    }
    (out, r16)
}

/// 当たり 1 件
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Hit {
    /// `title`（題名）／`line`（本文の行）／`note`（メモ）／`attach`（添付の名前と画像の文字）
    pub kind: String,
    /// 行・メモ・添付の番号（題名は 0）
    pub index: usize,
    /// 飛び先の時刻（ミリ秒）。題名は 0
    pub ms: u64,
    pub speaker: Option<Speaker>,
    pub star: bool,
    /// 表示する文字（長いと切り出す）
    pub text: String,
    /// 強調する範囲（`text` の UTF-16 位置）
    pub ranges: Vec<[usize; 2]>,
    /// 前後の行（文脈）
    pub prev: Option<String>,
    pub next: Option<String>,
}

/// 1 つの録音の当たり
#[derive(Debug, Clone, Serialize)]
pub struct RecordingHits {
    pub id: String,
    pub title: String,
    pub started_at: String,
    pub hits: Vec<Hit>,
    /// 上限で切る前の当たりの数
    pub total: usize,
}

fn short(s: &str) -> String {
    let t: String = s.chars().take(40).collect();
    if s.chars().count() > 40 {
        format!("{t}…")
    } else {
        t
    }
}

/// 録音 1 件の中を探す。`snippet_len` が None なら行の全文を返す（録音の中を探す用）。
pub fn search_meta(meta: &RecordingMeta, notes: &[Note], query: &str, snippet_len: Option<usize>, max_hits: usize) -> (Vec<Hit>, usize) {
    search_meta_with(meta, notes, &[], query, snippet_len, max_hits)
}

/// 添付（名前と、画像の文字＝OCR で読めた説明）も探す版。
pub fn search_meta_with(
    meta: &RecordingMeta,
    notes: &[Note],
    attachments: &[Attachment],
    query: &str,
    snippet_len: Option<usize>,
    max_hits: usize,
) -> (Vec<Hit>, usize) {
    let words = parse_query(query);
    let mut hits = Vec::new();
    if words.is_empty() {
        return (hits, 0);
    }
    if !meta.title.trim().is_empty() {
        if let Some(r) = match_ranges(&meta.title, &words) {
            let (text, ranges) = snippet(&meta.title, &r, None);
            hits.push(Hit { kind: "title".into(), index: 0, ms: 0, speaker: None, star: false, text, ranges, prev: None, next: None });
        }
    }
    for (i, l) in meta.lines.iter().enumerate() {
        if let Some(r) = match_ranges(&l.text, &words) {
            let (text, ranges) = snippet(&l.text, &r, snippet_len);
            hits.push(Hit {
                kind: "line".into(),
                index: i,
                ms: l.start_ms,
                speaker: Some(l.speaker),
                star: l.star,
                text,
                ranges,
                prev: i.checked_sub(1).and_then(|j| meta.lines.get(j)).map(|p| short(&p.text)),
                next: meta.lines.get(i + 1).map(|p| short(&p.text)),
            });
        }
    }
    for (i, n) in notes.iter().enumerate() {
        if let Some(r) = match_ranges(&n.text, &words) {
            let (text, ranges) = snippet(&n.text, &r, snippet_len);
            hits.push(Hit { kind: "note".into(), index: i, ms: n.ms, speaker: None, star: false, text, ranges, prev: None, next: None });
        }
    }
    for (i, a) in attachments.iter().enumerate() {
        let hay = if a.desc.trim().is_empty() { a.name.clone() } else { format!("{} {}", a.name, a.desc.split_whitespace().collect::<Vec<_>>().join(" ")) };
        if let Some(r) = match_ranges(&hay, &words) {
            let (text, ranges) = snippet(&hay, &r, snippet_len);
            hits.push(Hit { kind: "attach".into(), index: i, ms: a.ms.unwrap_or(0), speaker: None, star: false, text, ranges, prev: None, next: None });
        }
    }
    let total = hits.len();
    hits.truncate(max_hits);
    (hits, total)
}

/// フォルダ `folder`（空なら保存先の全体）とその下の録音（新しい順）を探す。当たりのある録音だけ返す。
pub fn search_all(root: &Path, folder: &str, query: &str, max_per_recording: usize, max_recordings: usize) -> Vec<RecordingHits> {
    let mut out = Vec::new();
    if parse_query(query).is_empty() {
        return out;
    }
    for s in library::list_in(root, folder) {
        let Ok(dir) = library::recording_dir(root, &s.id) else { continue };
        let Ok(meta) = library::load_meta(&dir) else { continue };
        let notes = notes::load_notes(&dir).unwrap_or_default();
        let items = attach::load_or_empty(&dir);
        let (hits, total) = search_meta_with(&meta, &notes, &items, query, Some(90), max_per_recording);
        if !hits.is_empty() {
            out.push(RecordingHits { id: s.id, title: meta.display_title(), started_at: meta.started_at.clone(), hits, total });
            if out.len() >= max_recordings {
                break;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::Line;

    fn ns(s: &str) -> String {
        normalize_to_string(s)
    }

    #[test]
    fn 全角半角_かなカナ_大文字小文字を吸収する() {
        assert_eq!(ns("ＡＢＣ１２３"), "abc123");
        assert_eq!(ns("Ｐｙｔｈｏｎ　入門"), "python 入門");
        assert_eq!(ns("カタカナ"), "かたかな");
        assert_eq!(ns("ｱｲｳｴｵ"), "あいうえお");
        assert_eq!(ns("ｶﾞｷﾞｸﾞ ﾊﾟﾋﾟﾌﾟ ｳﾞ"), "がぎぐ ぱぴぷ ゔ");
        assert_eq!(ns("ﾊﾝｶｸ ｶﾅ"), "はんかく かな");
        assert_eq!(ns("ヴァイオリン"), "ゔぁいおりん");
        assert_eq!(ns("コーヒー"), "こーひー"); // 長音符はそのまま
    }

    #[test]
    fn 正規化しても元の文字の位置に戻せる() {
        // 半角の「ｶﾞ」は 2 文字で 1 つの「が」になる
        let text = "ＡＢｶﾞｷﾞ講義";
        let words = parse_query("がぎ");
        let r = match_ranges(text, &words).unwrap();
        assert_eq!(r, vec![(2, 6)]);
        let chars: Vec<char> = text.chars().collect();
        assert_eq!(chars[r[0].0..r[0].1].iter().collect::<String>(), "ｶﾞｷﾞ");
    }

    #[test]
    fn 語はすべて含むときだけ当たる_重なりはまとめる() {
        let words = parse_query("経済 ＧＤＰ");
        assert!(match_ranges("今日は経済の話です", &words).is_none());
        let r = match_ranges("経済とGDPの関係。経済", &words).unwrap();
        assert_eq!(r, vec![(0, 2), (3, 6), (10, 12)]);
        let overlap = parse_query("経済 済学");
        assert_eq!(match_ranges("経済学", &overlap).unwrap(), vec![(0, 3)]);
        assert!(match_ranges("何でも", &parse_query("   ")).is_none());
    }

    #[test]
    fn 長い行は当たりの周りだけ切り出し_位置は_utf16() {
        let text = format!("{}検索語{}", "あ".repeat(60), "い".repeat(60));
        let r = match_ranges(&text, &parse_query("検索語")).unwrap();
        let (s, r16) = snippet(&text, &r, Some(30));
        assert!(s.starts_with('…') && s.ends_with('…'));
        let u: Vec<u16> = s.encode_utf16().collect();
        assert_eq!(String::from_utf16(&u[r16[0][0]..r16[0][1]]).unwrap(), "検索語");
        // 切らないとき
        let (s2, r2) = snippet("短い検索語", &match_ranges("短い検索語", &parse_query("検索")).unwrap(), Some(30));
        assert_eq!(s2, "短い検索語");
        assert_eq!(r2, vec![[2, 4]]);
        // サロゲートペア（𠮷）を含んでも、強調の位置は UTF-16 でずれない
        let (s3, r3) = snippet("𠮷野家で食事", &match_ranges("𠮷野家で食事", &parse_query("食事")).unwrap(), None);
        let u3: Vec<u16> = s3.encode_utf16().collect();
        assert_eq!(String::from_utf16(&u3[r3[0][0]..r3[0][1]]).unwrap(), "食事");
    }

    fn meta() -> RecordingMeta {
        let l = |s: u64, sp: Speaker, t: &str, star: bool| Line { start_ms: s, end_ms: s + 1000, speaker: sp, text: t.into(), star, edited: false, other_no: None };
        RecordingMeta {
            version: 1,
            title: "ミクロ経済学 第３回".into(),
            id: "2026-12-09_1930".into(),
            started_at: "2026-12-09 19:30:00".into(),
            duration_ms: 20_000,
            model: "2b".into(),
            refine: "done".into(),
            stars_ms: vec![],
            other_names: Vec::new(),
            lines: vec![
                l(0, Speaker::Other, "今日は需要と供給の話をします。", false),
                l(5_000, Speaker::Me, "ｹｲｻﾞｲ学の基礎ですね", true),
                l(9_000, Speaker::Other, "需要曲線は右下がりです。", false),
            ],
        }
    }

    #[test]
    fn 録音の中を探す_本文_メモ_題名() {
        let notes = vec![Note { ms: 7_000, text: "需要曲線の図を見直す".into() }];
        let (hits, total) = search_meta(&meta(), &notes, "需要", None, 50);
        assert_eq!(total, 3);
        assert_eq!(hits.iter().map(|h| (h.kind.as_str(), h.index)).collect::<Vec<_>>(), [("line", 0), ("line", 2), ("note", 0)]);
        assert_eq!(hits[2].ms, 7_000);
        assert_eq!(hits[0].next.as_deref(), Some("ｹｲｻﾞｲ学の基礎ですね"));
        assert_eq!(hits[0].prev, None);
        // 題名（全角の数字と半角の数字の違いを吸収）・半角カナの行にも当たる
        let (h, _) = search_meta(&meta(), &[], "第3回 ミクロ", None, 50);
        assert_eq!(h[0].kind, "title");
        let (h, _) = search_meta(&meta(), &[], "けいざい", None, 50);
        assert_eq!(h.len(), 1); // 半角カナの行にひらがなの語で当たる。題名は漢字なので当たらない
        assert!(h[0].star);
        let (h, _) = search_meta(&meta(), &[], "経済", None, 50);
        assert_eq!(h.iter().map(|x| x.kind.as_str()).collect::<Vec<_>>(), ["title"]);
        // 当たりが無い・空の検索語
        assert!(search_meta(&meta(), &[], "存在しない", None, 50).0.is_empty());
        assert!(search_meta(&meta(), &[], "", None, 50).0.is_empty());
        // 上限
        let (h, total) = search_meta(&meta(), &notes, "需要", None, 1);
        assert_eq!((h.len(), total), (1, 3));
    }

    #[test]
    fn 全録音から探す() {
        let r = std::env::temp_dir().join(format!("notate-search-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&r);
        for (id, title) in [("2026-12-08_1000", ""), ("2026-12-09_1930", "ミクロ経済学 第３回")] {
            let dir = r.join(id);
            std::fs::create_dir_all(&dir).unwrap();
            let mut m = meta();
            m.id = id.into();
            m.title = title.into();
            m.started_at = format!("{} 10:00:00", &id[..10]);
            library::save_meta(&dir, &m).unwrap();
        }
        notes::save_notes(&r.join("2026-12-08_1000"), &[Note { ms: 3_000, text: "ケイザイ学の復習".into() }]).unwrap();
        let res = search_all(&r, "", "けいざい", 10, 10);
        assert_eq!(res.len(), 2);
        assert_eq!(res[0].id, "2026-12-09_1930"); // 新しい順
        assert_eq!(res[0].hits.len(), 1); // 半角カナの行
        assert_eq!(res[1].hits.len(), 2);
        assert_eq!(res[1].hits.iter().filter(|h| h.kind == "note").count(), 1); // メモのカタカナにも当たる
        assert_eq!(search_all(&r, "", "経済", 10, 10).len(), 1); // 題名に当たるのは題名を付けた録音だけ
        assert_eq!(res[1].title, "2026-12-08 10:00");
        assert!(search_all(&r, "", "  ", 10, 10).is_empty());
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn 検索はフォルダ_とその下_に絞れる() {
        let r = std::env::temp_dir().join(format!("notate-search-f-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&r);
        for id in ["2026-12-08_1000", "授業/2026-12-09_1930", "授業/経済/2026-12-10_0900", "会議/2026-12-11_1300"] {
            let dir = r.join(id);
            std::fs::create_dir_all(&dir).unwrap();
            let mut m = meta();
            m.id = id.into();
            m.started_at = format!("{} 10:00:00", &id[id.len() - 15..id.len() - 5]);
            library::save_meta(&dir, &m).unwrap();
        }
        let ids = |folder: &str| search_all(&r, folder, "経済", 10, 10).into_iter().map(|h| h.id).collect::<Vec<_>>();
        assert_eq!(ids("").len(), 4);
        assert_eq!(ids("授業"), vec!["授業/経済/2026-12-10_0900", "授業/2026-12-09_1930"]);
        assert_eq!(ids("授業/経済"), vec!["授業/経済/2026-12-10_0900"]);
        assert_eq!(ids("会議"), vec!["会議/2026-12-11_1300"]);
        assert!(ids("ない").is_empty());
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn 添付の名前と画像の文字も探せる() {
        use crate::attach::{Attachment, Kind};
        let meta = RecordingMeta {
            version: 1,
            title: String::new(),
            id: "x".into(),
            started_at: "2026-12-09 10:00:00".into(),
            duration_ms: 1000,
            model: "2b".into(),
            refine: "done".into(),
            stars_ms: vec![],
            other_names: vec![],
            lines: vec![],
        };
        let a = |kind, name: &str, ms, desc: &str| Attachment { id: "a1".into(), kind, name: name.into(), path: "p".into(), ms, read_ai: false, desc: desc.into(), text_file: None, note: String::new() };
        let items = vec![a(Kind::Shot, "スクショ 00:05", Some(5_000), "狩猟採集社会の食物分配"), a(Kind::File, "第3回レジュメ.pdf", None, "")];
        let (hits, total) = search_meta_with(&meta, &[], &items, "採集社会", None, 10);
        assert_eq!(total, 1);
        assert_eq!((hits[0].kind.as_str(), hits[0].index, hits[0].ms), ("attach", 0, 5_000));
        let (hits, _) = search_meta_with(&meta, &[], &items, "レジュメ", None, 10);
        assert_eq!((hits[0].kind.as_str(), hits[0].index), ("attach", 1));
        // 添付なしの従来の呼び方は変わらない
        assert!(search_meta(&meta, &[], "レジュメ", None, 10).0.is_empty());
    }
}
