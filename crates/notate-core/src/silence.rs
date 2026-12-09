//! 無音を飛ばす再生のための、飛ばす区間の計算。
//!
//! 本文の各行は VAD が声と判定した区間（前後に余白つき）なので、行と行のすき間が
//! 「両トラックとも無音」の区間になる。すき間が一定以上のものを、前後に余白を残して飛ばす区間にする。

use crate::transcript::Line;

/// 飛ばす最小の無音の長さ（ミリ秒）
pub const MIN_GAP_MS: u64 = 800;
/// 飛ばす区間の前後に残す余白（ミリ秒）。声の出だしを切らないため
pub const MARGIN_MS: u64 = 100;

/// 飛ばしてよい区間 `[開始, 終了)`（ミリ秒）。時刻順で重ならない。
pub fn silence_ranges(lines: &[Line], duration_ms: u64) -> Vec<[u64; 2]> {
    // 声のある区間を開始順に並べて重なりをまとめる（自分と相手が同時に話す所など）
    let mut spans: Vec<(u64, u64)> = lines.iter().map(|l| (l.start_ms, l.end_ms.max(l.start_ms))).collect();
    spans.sort();
    let mut merged: Vec<(u64, u64)> = Vec::new();
    for (s, e) in spans {
        match merged.last_mut() {
            Some(last) if s <= last.1 => last.1 = last.1.max(e),
            _ => merged.push((s, e)),
        }
    }
    let mut out = Vec::new();
    let mut cursor = 0u64;
    let push_gap = |from: u64, to: u64, out: &mut Vec<[u64; 2]>| {
        if to > from && to - from >= MIN_GAP_MS {
            let (a, b) = (from + MARGIN_MS, to.saturating_sub(MARGIN_MS));
            if b > a {
                out.push([a, b]);
            }
        }
    };
    for (s, e) in merged {
        push_gap(cursor, s, &mut out);
        cursor = cursor.max(e);
    }
    push_gap(cursor, duration_ms, &mut out);
    out
}

/// 再生位置 `pos_ms` が飛ばす区間の中なら、飛ばす先（区間の終わり）
pub fn skip_target(ranges: &[[u64; 2]], pos_ms: u64) -> Option<u64> {
    let idx = ranges.partition_point(|r| r[0] <= pos_ms);
    if idx == 0 {
        return None;
    }
    let r = ranges[idx - 1];
    (pos_ms < r[1]).then_some(r[1])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::Speaker;

    fn l(s: u64, e: u64, sp: Speaker) -> Line {
        Line { start_ms: s, end_ms: e, speaker: sp, text: "x".into(), star: false, edited: false, other_no: None }
    }

    #[test]
    fn 行のすき間が_0_8秒以上なら飛ばす区間になる() {
        let lines = vec![l(1_000, 3_000, Speaker::Me), l(3_700, 5_000, Speaker::Other), l(8_000, 9_000, Speaker::Me)];
        // 3.0→3.7 は 0.7 秒なので飛ばさない。5.0→8.0 は 3 秒。先頭 0→1.0 は 1 秒。末尾 9→12 は 3 秒
        let r = silence_ranges(&lines, 12_000);
        assert_eq!(r, vec![[100, 900], [5_100, 7_900], [9_100, 11_900]]);
    }

    #[test]
    fn ちょうど_0_8秒は飛ばす_余白で消える短さは除く() {
        let r = silence_ranges(&[l(0, 1_000, Speaker::Me), l(1_800, 2_000, Speaker::Me)], 2_000);
        assert_eq!(r, vec![[1_100, 1_700]]);
        // すき間が 0.799 秒（最小の 0.8 秒未満）なら飛ばさない
        assert!(silence_ranges(&[l(0, 1_000, Speaker::Me), l(1_799, 2_000, Speaker::Me)], 2_000).is_empty());
    }

    #[test]
    fn 自分と相手が重なる所はまとめて_両方が無音の所だけ飛ばす() {
        let lines = vec![l(0, 10_000, Speaker::Other), l(2_000, 3_000, Speaker::Me), l(12_000, 13_000, Speaker::Me)];
        let r = silence_ranges(&lines, 13_000);
        assert_eq!(r, vec![[10_100, 11_900]]);
    }

    #[test]
    fn 行が無ければ全体が無音_長さ0なら空() {
        assert_eq!(silence_ranges(&[], 5_000), vec![[100, 4_900]]);
        assert!(silence_ranges(&[], 0).is_empty());
    }

    #[test]
    fn 再生位置が区間の中なら終わりへ飛ぶ() {
        let r = vec![[100, 900], [5_100, 7_900]];
        assert_eq!(skip_target(&r, 50), None);
        assert_eq!(skip_target(&r, 100), Some(900));
        assert_eq!(skip_target(&r, 899), Some(900));
        assert_eq!(skip_target(&r, 900), None);
        assert_eq!(skip_target(&r, 6_000), Some(7_900));
        assert_eq!(skip_target(&r, 8_000), None);
        assert_eq!(skip_target(&[], 1), None);
    }
}
