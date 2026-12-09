//! 文字起こしの行・メタ情報（meta.json）と、読める形の transcript.md を作る。

use serde::{Deserialize, Serialize};

/// 話者。マイクなら自分、PC の音なら相手。モデルでは判定しない。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Speaker {
    Me,
    Other,
}

impl Speaker {
    pub fn label(self) -> &'static str {
        match self {
            Speaker::Me => "自分",
            Speaker::Other => "相手",
        }
    }
    /// どちらの音声ファイル由来か
    pub fn track_file(self) -> &'static str {
        match self {
            Speaker::Me => "mic.wav",
            Speaker::Other => "system.wav",
        }
    }
}

/// 区切り 1 つぶんの文字起こし
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Line {
    pub start_ms: u64,
    pub end_ms: u64,
    pub speaker: Speaker,
    pub text: String,
    #[serde(default)]
    pub star: bool,
}

/// 保存する録音 1 件のメタ情報（meta.json）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordingMeta {
    pub version: u32,
    /// フォルダ名（`YYYY-MM-DD_HHMM`）
    pub id: String,
    /// 開始日時（ローカル時刻、`YYYY-MM-DD HH:MM:SS`）
    pub started_at: String,
    pub duration_ms: u64,
    /// 本文がどのモデルの結果か: `nano`（その場）／`2b`（作り直し後）
    pub model: String,
    /// 作り直しの状態: `none`（まだ）／`done`／`failed`（2B を読めず Nano のまま）
    #[serde(default)]
    pub refine: String,
    /// ショートカットで付けた★の時刻（ミリ秒）
    #[serde(default)]
    pub stars_ms: Vec<u64>,
    pub lines: Vec<Line>,
}

impl RecordingMeta {
    pub fn star_count(&self) -> usize {
        let marked = self.lines.iter().filter(|l| l.star).count();
        marked.max(self.stars_ms.len())
    }
}

/// `[mm:ss]` の中身。分は 60 を超えてもそのまま増える（90 分なら `90:00`）。
pub fn format_timestamp(ms: u64) -> String {
    let total = ms / 1000;
    format!("{:02}:{:02}", total / 60, total % 60)
}

/// 開始時刻の順（同じなら自分を先）に並べる
pub fn sort_lines(lines: &mut [Line]) {
    lines.sort_by_key(|l| (l.start_ms, if l.speaker == Speaker::Me { 0 } else { 1 }));
}

/// ショートカットの★を、そのとき話されていた行に付ける。
/// 時刻を含む区間があればその行、無ければ直前に終わった行、それも無ければ最初の行。
pub fn assign_stars(lines: &mut [Line], stars_ms: &[u64]) {
    if lines.is_empty() {
        return;
    }
    for &t in stars_ms {
        let hit = lines
            .iter()
            .position(|l| l.start_ms <= t && t <= l.end_ms)
            .or_else(|| {
                // 直前に終わった行のうち、いちばん後ろのもの
                lines
                    .iter()
                    .enumerate()
                    .filter(|(_, l)| l.end_ms < t)
                    .max_by_key(|(_, l)| l.end_ms)
                    .map(|(i, _)| i)
            })
            .unwrap_or(0);
        lines[hit].star = true;
    }
}

/// transcript.md を組み立てる。各行は `[mm:ss] 自分: 本文`、★の行は末尾に ` ★`。
pub fn build_transcript_md(title: &str, lines: &[Line]) -> String {
    let mut out = format!("# {title}\n\n");
    for l in lines {
        let text = l.text.trim();
        if text.is_empty() {
            continue;
        }
        out.push_str(&format!("[{}] {}: {}", format_timestamp(l.start_ms), l.speaker.label(), text));
        if l.star {
            out.push_str(" ★");
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(start: u64, end: u64, sp: Speaker, text: &str) -> Line {
        Line { start_ms: start, end_ms: end, speaker: sp, text: text.into(), star: false }
    }

    #[test]
    fn 時刻の書式() {
        assert_eq!(format_timestamp(0), "00:00");
        assert_eq!(format_timestamp(65_400), "01:05");
        assert_eq!(format_timestamp(5_400_000), "90:00");
    }

    #[test]
    fn 行の形は_時刻_話者_本文() {
        let mut lines = vec![line(1_000, 3_000, Speaker::Me, "こんにちは。"), line(62_000, 70_000, Speaker::Other, "はい、聞こえます。")];
        lines[1].star = true;
        let md = build_transcript_md("2026-12-09 19:30", &lines);
        assert_eq!(md, "# 2026-12-09 19:30\n\n[00:01] 自分: こんにちは。\n[01:02] 相手: はい、聞こえます。 ★\n");
    }

    #[test]
    fn 空の行は出さない() {
        let lines = vec![line(0, 100, Speaker::Me, "  "), line(200, 300, Speaker::Me, "あ")];
        let md = build_transcript_md("t", &lines);
        assert_eq!(md.lines().filter(|l| l.starts_with('[')).count(), 1);
    }

    #[test]
    fn 並べ替えは時刻順で同時刻なら自分が先() {
        let mut lines = vec![
            line(5_000, 6_000, Speaker::Other, "b"),
            line(1_000, 2_000, Speaker::Other, "a"),
            line(5_000, 6_000, Speaker::Me, "c"),
        ];
        sort_lines(&mut lines);
        let texts: Vec<_> = lines.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(texts, ["a", "c", "b"]);
    }

    #[test]
    fn 星は含む区間_なければ直前の行に付く() {
        let mut lines = vec![
            line(0, 4_000, Speaker::Me, "a"),
            line(10_000, 14_000, Speaker::Other, "b"),
            line(20_000, 24_000, Speaker::Me, "c"),
        ];
        assign_stars(&mut lines, &[12_000, 17_000, 30_000]);
        assert!(!lines[0].star);
        assert!(lines[1].star); // 12 秒は b の中、17 秒は直前の b
        assert!(lines[2].star); // 30 秒は直前の c
    }

    #[test]
    fn 星が最初の行より前なら最初の行に付く() {
        let mut lines = vec![line(5_000, 6_000, Speaker::Me, "a")];
        assign_stars(&mut lines, &[1_000]);
        assert!(lines[0].star);
    }

    #[test]
    fn メタは往復できる() {
        let meta = RecordingMeta {
            version: 1,
            id: "2026-12-09_1930".into(),
            started_at: "2026-12-09 19:30:00".into(),
            duration_ms: 1234,
            model: "nano".into(),
            refine: "none".into(),
            stars_ms: vec![500],
            lines: vec![line(0, 1000, Speaker::Other, "テスト")],
        };
        let s = serde_json::to_string(&meta).unwrap();
        assert!(s.contains("\"other\""));
        let back: RecordingMeta = serde_json::from_str(&s).unwrap();
        assert_eq!(back.lines[0].text, "テスト");
        assert_eq!(back.star_count(), 1);
    }
}
