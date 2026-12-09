//! 書き出し。録音 1 件を Markdown・テキスト・字幕（SRT）の文字にする。保存先の選択は画面側（ダイアログ）の仕事。

use crate::notes::{normalize, Note};
use crate::transcript::{format_timestamp, RecordingMeta};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportKind {
    Markdown,
    Text,
    Srt,
}

impl ExportKind {
    pub fn parse(s: &str) -> Option<ExportKind> {
        match s {
            "md" | "markdown" => Some(ExportKind::Markdown),
            "txt" | "text" => Some(ExportKind::Text),
            "srt" => Some(ExportKind::Srt),
            _ => None,
        }
    }
    pub fn ext(self) -> &'static str {
        match self {
            ExportKind::Markdown => "md",
            ExportKind::Text => "txt",
            ExportKind::Srt => "srt",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            ExportKind::Markdown => "Markdown",
            ExportKind::Text => "テキスト",
            ExportKind::Srt => "字幕（SRT）",
        }
    }
}

pub fn render(kind: ExportKind, meta: &RecordingMeta, notes: &[Note]) -> String {
    match kind {
        ExportKind::Markdown => markdown(meta, notes),
        ExportKind::Text => plain_text(meta, notes),
        ExportKind::Srt => srt(meta),
    }
}

/// メモ本文。2 行目以降は字下げ
fn note_body(text: &str) -> String {
    text.lines().collect::<Vec<_>>().join("\n  ")
}

/// Markdown。題名・日時・長さ、本文（時刻・話者・★）、★の一覧、メモの順。
pub fn markdown(meta: &RecordingMeta, notes: &[Note]) -> String {
    let lines: Vec<_> = meta.lines.iter().filter(|l| !l.text.trim().is_empty()).collect();
    let mut out = format!("# {}\n\n", meta.display_title());
    out.push_str(&format!("- 日時: {}\n- 長さ: {}\n\n", meta.started_short(), format_timestamp(meta.duration_ms)));
    out.push_str("## 文字起こし\n\n");
    if lines.is_empty() {
        out.push_str("（文字起こしはありません）\n\n");
    }
    for l in &lines {
        out.push_str(&format!("**[{}]** {}: {}", format_timestamp(l.start_ms), meta.line_label(l), l.text.trim().replace('\n', " ")));
        if l.star {
            out.push_str(" ★");
        }
        out.push_str("\n\n");
    }
    let stars: Vec<_> = lines.iter().filter(|l| l.star).collect();
    if !stars.is_empty() {
        out.push_str("## ★\n\n");
        for l in stars {
            out.push_str(&format!("- [{}] {}: {}\n", format_timestamp(l.start_ms), meta.line_label(l), l.text.trim().replace('\n', " ")));
        }
        out.push('\n');
    }
    let notes = normalize(notes);
    if !notes.is_empty() {
        out.push_str("## メモ\n\n");
        for n in &notes {
            out.push_str(&format!("- [{}] {}\n", format_timestamp(n.ms), note_body(&n.text)));
        }
    }
    out.trim_end().to_string() + "\n"
}

/// テキスト。1 行 1 区間で `[mm:ss] 自分: 本文`（★は末尾）。メモがあれば最後に並べる。
pub fn plain_text(meta: &RecordingMeta, notes: &[Note]) -> String {
    let mut out = format!("{}\n\n", meta.display_title());
    for l in meta.lines.iter().filter(|l| !l.text.trim().is_empty()) {
        out.push_str(&format!("[{}] {}: {}", format_timestamp(l.start_ms), meta.line_label(l), l.text.trim().replace('\n', " ")));
        if l.star {
            out.push_str(" ★");
        }
        out.push('\n');
    }
    let notes = normalize(notes);
    if !notes.is_empty() {
        out.push_str("\nメモ\n");
        for n in &notes {
            out.push_str(&format!("[{}] {}\n", format_timestamp(n.ms), note_body(&n.text)));
        }
    }
    out
}

/// `HH:MM:SS,mmm`
pub fn srt_time(ms: u64) -> String {
    format!("{:02}:{:02}:{:02},{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
}

/// 字幕（SRT）。各行を 1 つの字幕にし、文頭に話者を付ける。終わりが始まり以前の行は 0.5 秒だけ出す。
pub fn srt(meta: &RecordingMeta) -> String {
    let mut out = String::new();
    let mut n = 0;
    for l in meta.lines.iter().filter(|l| !l.text.trim().is_empty()) {
        n += 1;
        let end = if l.end_ms > l.start_ms { l.end_ms } else { l.start_ms + 500 };
        out.push_str(&format!(
            "{n}\n{} --> {}\n{}: {}\n\n",
            srt_time(l.start_ms),
            srt_time(end),
            meta.line_label(l),
            l.text.trim().replace(['\r', '\n'], " ")
        ));
    }
    out
}

/// ファイル名に使えない文字を `_` にして、長すぎたら切る。空なら `recording`。
pub fn safe_file_name(title: &str) -> String {
    let cleaned: String = title.chars().map(|c| if "\\/:*?\"<>|".contains(c) || c.is_control() { '_' } else { c }).collect();
    let cleaned: String = cleaned.trim().trim_matches('.').chars().take(60).collect();
    let cleaned = cleaned.trim().to_string();
    if cleaned.is_empty() {
        "recording".into()
    } else {
        cleaned
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::{Line, Speaker};

    fn meta() -> RecordingMeta {
        let l = |s: u64, e: u64, sp: Speaker, t: &str, star: bool| Line { start_ms: s, end_ms: e, speaker: sp, text: t.into(), star, edited: false, other_no: None };
        RecordingMeta {
            version: 1,
            title: "第3回: 需要と供給".into(),
            id: "2026-12-09_1930".into(),
            started_at: "2026-12-09 19:30:12".into(),
            duration_ms: 3_725_000,
            model: "2b".into(),
            refine: "done".into(),
            stars_ms: vec![],
            other_names: Vec::new(),
            lines: vec![
                l(1_000, 3_500, Speaker::Me, "こんにちは。", false),
                l(62_000, 70_250, Speaker::Other, "はい、聞こえます。", true),
                l(80_000, 80_000, Speaker::Other, "  ", false),
                l(3_661_001, 3_661_001, Speaker::Me, "終わり", false),
            ],
        }
    }

    #[test]
    fn markdown_は時刻_話者_星_メモを含む() {
        let notes = vec![Note { ms: 65_000, text: "あとで調べる\n図を見る".into() }];
        let md = markdown(&meta(), &notes);
        let want = "# 第3回: 需要と供給\n\n- 日時: 2026-12-09 19:30\n- 長さ: 62:05\n\n## 文字起こし\n\n\
**[00:01]** 自分: こんにちは。\n\n**[01:02]** 相手: はい、聞こえます。 ★\n\n**[61:01]** 自分: 終わり\n\n\
## ★\n\n- [01:02] 相手: はい、聞こえます。\n\n## メモ\n\n- [01:05] あとで調べる\n  図を見る\n";
        assert_eq!(md, want);
    }

    #[test]
    fn markdown_は題名が無ければ日時_本文もメモも無くても作れる() {
        let mut m = meta();
        m.title.clear();
        m.lines.clear();
        let md = markdown(&m, &[]);
        assert!(md.starts_with("# 2026-12-09 19:30\n"));
        assert!(md.contains("（文字起こしはありません）"));
        assert!(!md.contains("## メモ") && !md.contains("## ★"));
    }

    #[test]
    fn テキストは_1行1区間() {
        let t = plain_text(&meta(), &[Note { ms: 5_000, text: "メモ".into() }]);
        assert_eq!(
            t,
            "第3回: 需要と供給\n\n[00:01] 自分: こんにちは。\n[01:02] 相手: はい、聞こえます。 ★\n[61:01] 自分: 終わり\n\nメモ\n[00:05] メモ\n"
        );
    }

    #[test]
    fn srt_の時刻と連番() {
        assert_eq!(srt_time(0), "00:00:00,000");
        assert_eq!(srt_time(3_661_001), "01:01:01,001");
        let s = srt(&meta());
        let want = "1\n00:00:01,000 --> 00:00:03,500\n自分: こんにちは。\n\n\
2\n00:01:02,000 --> 00:01:10,250\n相手: はい、聞こえます。\n\n\
3\n01:01:01,001 --> 01:01:01,501\n自分: 終わり\n\n";
        assert_eq!(s, want);
    }

    #[test]
    fn ファイル名に使えない文字は置き換える() {
        assert_eq!(safe_file_name("第3回: 需要/供給?"), "第3回_ 需要_供給_");
        assert_eq!(safe_file_name("  ...  "), "recording");
        assert_eq!(safe_file_name(&"あ".repeat(100)).chars().count(), 60);
    }

    #[test]
    fn 形式の名前() {
        assert_eq!(ExportKind::parse("srt"), Some(ExportKind::Srt));
        assert_eq!(ExportKind::parse("md").unwrap().ext(), "md");
        assert!(ExportKind::parse("pdf").is_none());
    }
}
