//! 要約・答えに付いた根拠の時刻 `[mm:ss]`（`[h:mm:ss]` も）を見つけ、本文のどの行かを割り当てる。
//! 本文にない時刻（モデルが作ってしまったもの）は「該当なし」にして、画面で押せない印にする。

use crate::transcript::RecordingMeta;
use serde::Serialize;

/// 表示用の断片。`ms` があれば根拠の時刻（`line` が Some なら押せる）。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Piece {
    pub text: String,
    pub ms: Option<u64>,
    /// 飛び先の本文の行（meta.lines の添字）。本文に見つからなければ None
    pub line: Option<usize>,
}

/// 時刻の文字列 `12:30` / `1:02:03` をミリ秒に
pub(crate) fn parse_stamp(s: &str) -> Option<u64> {
    let nums: Option<Vec<u64>> = s.split(':').map(|p| if p.is_empty() || p.len() > 3 { None } else { p.parse().ok() }).collect();
    let nums = nums?;
    let secs = match nums.as_slice() {
        [m, s] if *s < 60 => m * 60 + s,
        [h, m, s] if *m < 60 && *s < 60 => h * 3600 + m * 60 + s,
        _ => return None,
    };
    Some(secs * 1000)
}

/// `[` から始まる時刻（`[12:30]`、`[12:30〜13:00]` の前半は別扱いにしない）を探す。(開始, 終了, ミリ秒) をバイト位置で返す。
/// `[12:30, 14:05]` のように 1 つのかっこに複数の時刻があるときは、それぞれを別の参照として返す。
pub fn find_stamps(text: &str) -> Vec<(usize, usize, u64)> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'[' {
            i += 1;
            continue;
        }
        let Some(close) = text[i + 1..].find(']') else { break };
        let inner = &text[i + 1..i + 1 + close];
        // かっこの中が「時刻」と区切り（, 、 ; 空白 〜 - ~）だけでできているものだけ
        let ok = !inner.is_empty() && inner.chars().all(|c| c.is_ascii_digit() || matches!(c, ':' | ',' | '、' | '，' | ';' | ' ' | '〜' | '~' | '-' | '－'));
        if ok {
            let base = i + 1;
            let mut pos = 0;
            for tok in inner.split(|c: char| matches!(c, ',' | '、' | '，' | ';' | ' ' | '〜' | '~' | '-' | '－')) {
                if !tok.is_empty() {
                    let start = inner[pos..].find(tok).map(|k| k + pos).unwrap_or(pos);
                    if tok.contains(':') {
                        if let Some(ms) = parse_stamp(tok) {
                            out.push((base + start, base + start + tok.len(), ms));
                        }
                    }
                    pos = start + tok.len();
                }
            }
        }
        i += close + 2;
    }
    out
}

/// 時刻 `ms` に合う本文の行。秒の単位で一致する行（開始時刻）があればその行、
/// なければ開始時刻が `tolerance_ms` 以内でいちばん近い行、それも無ければ None。
pub fn find_line(meta: &RecordingMeta, ms: u64, tolerance_ms: u64) -> Option<usize> {
    let sec = ms / 1000;
    if let Some(i) = meta.lines.iter().position(|l| l.start_ms / 1000 == sec && !l.text.trim().is_empty()) {
        return Some(i);
    }
    meta.lines
        .iter()
        .enumerate()
        .filter(|(_, l)| !l.text.trim().is_empty())
        .map(|(i, l)| (i, l.start_ms.abs_diff(ms)))
        .filter(|(_, d)| *d <= tolerance_ms)
        .min_by_key(|(_, d)| *d)
        .map(|(i, _)| i)
}

/// テキストを、時刻の参照とそれ以外の断片に分ける。`[` `]` も参照の断片に含める（かっこごと 1 つの印にする）。
pub fn split_pieces(text: &str, meta: &RecordingMeta) -> Vec<Piece> {
    let stamps = find_stamps(text);
    let mut out = Vec::new();
    let mut at = 0;
    for (s, e, ms) in stamps {
        // 直前の `[`・直後の `]` は、1 つのかっこに 1 つだけのときに印へ含める
        let open = s > 0 && text.as_bytes()[s - 1] == b'[';
        let close = text.as_bytes().get(e) == Some(&b']');
        let (s2, e2) = if open && close { (s - 1, e + 1) } else { (s, e) };
        if s2 < at {
            continue;
        }
        if s2 > at {
            out.push(Piece { text: text[at..s2].to_string(), ms: None, line: None });
        }
        out.push(Piece { text: text[s2..e2].to_string(), ms: Some(ms), line: find_line(meta, ms, 10_000) });
        at = e2;
    }
    if at < text.len() {
        out.push(Piece { text: text[at..].to_string(), ms: None, line: None });
    }
    out
}

/// 文章を行ごとに分け、それぞれを `split_pieces` した結果（画面で見出し・箇条書きを組み立てるため、行は元のまま）
pub fn split_text_lines(text: &str, meta: &RecordingMeta) -> Vec<Vec<Piece>> {
    text.lines().map(|l| split_pieces(l, meta)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::{Line, Speaker};

    fn meta() -> RecordingMeta {
        let l = |s: u64, t: &str| Line { start_ms: s, end_ms: s + 3000, speaker: Speaker::Me, text: t.into(), star: false, edited: false, other_no: None };
        RecordingMeta {
            version: 1,
            title: String::new(),
            id: "x".into(),
            started_at: "2026-12-09 10:00:00".into(),
            duration_ms: 7_300_000,
            model: "2b".into(),
            refine: "done".into(),
            stars_ms: vec![],
            other_names: vec![],
            lines: vec![l(65_400, "a"), l(300_000, "b"), l(310_000, " "), l(3_725_000, "c")],
        }
    }

    #[test]
    fn 時刻の形を見つける() {
        let t = "決まった[01:05]。次は [5:00]、[1:02:05] と [12:30, 14:05] と [abc] [12] [99:99:99]";
        let v: Vec<u64> = find_stamps(t).into_iter().map(|x| x.2).collect();
        assert_eq!(v, vec![65_000, 300_000, 3_725_000, 750_000, 845_000]);
    }

    #[test]
    fn 位置は元の文字列の切り出しと合う() {
        let t = "あ[01:05]い";
        let (s, e, _) = find_stamps(t)[0];
        assert_eq!(&t[s..e], "01:05");
    }

    #[test]
    fn 行の割り当ては秒の一致を優先し_近い行まで許し_無ければ該当なし() {
        let m = meta();
        assert_eq!(find_line(&m, 65_000, 10_000), Some(0)); // 65.4 秒の行は秒の単位で 65
        assert_eq!(find_line(&m, 300_000, 10_000), Some(1));
        assert_eq!(find_line(&m, 302_000, 10_000), Some(1)); // 近い
        assert_eq!(find_line(&m, 308_000, 10_000), Some(1)); // 空の行（310 秒）は選ばない
        assert_eq!(find_line(&m, 600_000, 10_000), None); // 本文にない時刻
        assert_eq!(find_line(&m, 3_725_000, 10_000), Some(3));
    }

    #[test]
    fn 断片に分けると_かっこごと印になり_該当なしも見分けられる() {
        let m = meta();
        let p = split_pieces("要点です [01:05] と、作られた [09:00]。", &m);
        assert_eq!(p.len(), 5);
        assert_eq!(p[0].text, "要点です ");
        assert_eq!(p[1].text, "[01:05]");
        assert_eq!(p[1].line, Some(0));
        assert_eq!(p[3].text, "[09:00]");
        assert_eq!(p[3].ms, Some(540_000));
        assert_eq!(p[3].line, None);
        assert_eq!(p[4].text, "。");
        // つなげると元に戻る
        assert_eq!(p.iter().map(|x| x.text.as_str()).collect::<String>(), "要点です [01:05] と、作られた [09:00]。");
    }

    #[test]
    fn 行ごとに分ける() {
        let v = split_text_lines("## 要点
- 決定 [05:00]

末尾", &meta());
        assert_eq!(v.len(), 4);
        assert!(v[2].is_empty());
        assert_eq!(v[1][1].line, Some(1));
    }

    #[test]
    fn 時刻がなければ1つの断片() {
        let p = split_pieces("時刻なし", &meta());
        assert_eq!(p, vec![Piece { text: "時刻なし".into(), ms: None, line: None }]);
        assert!(split_pieces("", &meta()).is_empty());
    }

    #[test]
    fn 複数の時刻を1つのかっこに並べても分けて印になる() {
        let p = split_pieces("[01:05, 05:00]", &meta());
        let refs: Vec<_> = p.iter().filter(|x| x.ms.is_some()).collect();
        assert_eq!(refs.len(), 2);
        assert_eq!(refs[0].line, Some(0));
        assert_eq!(refs[1].line, Some(1));
        assert_eq!(p.iter().map(|x| x.text.as_str()).collect::<String>(), "[01:05, 05:00]");
    }
}
