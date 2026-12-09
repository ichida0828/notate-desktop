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
    /// 本人が直した行（作り直しで消えるので、作り直す前に確認が要る）
    #[serde(default, skip_serializing_if = "is_false")]
    pub edited: bool,
    /// 相手の話者の区別をかけたときの番号（1 始まり。「相手1」「相手2」…）。区別していなければ None。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other_no: Option<u32>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// 保存する録音 1 件のメタ情報（meta.json）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordingMeta {
    pub version: u32,
    /// 題名。空なら開始日時を題名として扱う
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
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
    /// 相手の話者に付けた名前（添字 0 が「相手1」）。空の項目は既定の「相手N」。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub other_names: Vec<String>,
    pub lines: Vec<Line>,
}

/// 相手 N の既定名
pub fn default_other_name(no: u32) -> String {
    format!("相手{no}")
}

impl RecordingMeta {
    pub fn star_count(&self) -> usize {
        let marked = self.lines.iter().filter(|l| l.star).count();
        marked.max(self.stars_ms.len())
    }

    /// 本人が直した行の数
    pub fn edited_count(&self) -> usize {
        self.lines.iter().filter(|l| l.edited).count()
    }

    /// 行の話者の表示名。自分は「自分」、相手は区別済みなら付けた名前（無ければ「相手N」）、未区別なら「相手」。
    pub fn line_label(&self, line: &Line) -> String {
        match (line.speaker, line.other_no) {
            (Speaker::Me, _) => Speaker::Me.label().to_string(),
            (Speaker::Other, None) => Speaker::Other.label().to_string(),
            (Speaker::Other, Some(n)) => self.other_name(n),
        }
    }

    /// 相手 N（1 始まり）の名前
    pub fn other_name(&self, no: u32) -> String {
        self.other_names
            .get(no.saturating_sub(1) as usize)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| default_other_name(no))
    }

    /// 話者の区別をした相手の人数（番号の最大）。していなければ 0。
    pub fn other_count(&self) -> u32 {
        self.lines.iter().filter_map(|l| l.other_no).max().unwrap_or(0)
    }

    /// 相手 N の名前を付け替える。空なら既定名に戻す。番号が範囲外なら false。
    pub fn rename_other(&mut self, no: u32, name: &str) -> bool {
        if no == 0 || no > self.other_count() {
            return false;
        }
        let i = (no - 1) as usize;
        while self.other_names.len() <= i {
            self.other_names.push(String::new());
        }
        let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
        self.other_names[i] = if name == default_other_name(no) { String::new() } else { name };
        while self.other_names.last().map_or(false, |s| s.is_empty()) {
            self.other_names.pop();
        }
        true
    }

    /// 話者の区別の結果を消す（作り直しで行が入れ替わるとき）
    pub fn clear_other_split(&mut self) {
        for l in &mut self.lines {
            l.other_no = None;
        }
        self.other_names.clear();
    }

    /// 開始日時の短い形（`YYYY-MM-DD HH:MM`）
    pub fn started_short(&self) -> &str {
        self.started_at.get(..16).unwrap_or(&self.started_at)
    }

    /// 見出し・一覧に出す題名。付けていなければ日時。
    pub fn display_title(&self) -> String {
        let t = self.title.trim();
        if t.is_empty() {
            self.started_short().to_string()
        } else {
            t.to_string()
        }
    }

    /// transcript.md の見出し。題名が無ければ「日時 の録音」。
    pub fn heading(&self) -> String {
        let t = self.title.trim();
        if t.is_empty() {
            format!("{} の録音", self.started_short())
        } else {
            t.to_string()
        }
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
pub fn build_transcript_md(title: &str, lines: &[Line], label: &dyn Fn(&Line) -> String) -> String {
    build_transcript_md_with(title, lines, label, &[])
}

/// 添付（スクショ・時刻に差し込んだファイル）を、話された順の該当位置に差し込む版。
/// スクショは画像のリンク（と、読めた文字）、ファイルはリンクになる。時刻のないファイルは末尾に一覧で付ける。
pub fn build_transcript_md_with(title: &str, lines: &[Line], label: &dyn Fn(&Line) -> String, attachments: &[crate::attach::Attachment]) -> String {
    let shown: Vec<Line> = lines.iter().filter(|l| !l.text.trim().is_empty()).cloned().collect();
    let inserts = crate::attach::transcript_inserts(attachments);
    let times: Vec<u64> = inserts.iter().map(|(ms, _)| *ms).collect();
    let pos = crate::attach::insert_positions(&shown, &times);
    let mut out = format!("# {title}\n\n");
    let put_inserts = |out: &mut String, at: usize| {
        for (k, p) in pos.iter().enumerate() {
            if *p == at {
                out.push_str(&format!("\n{}\n\n", inserts[k].1));
            }
        }
    };
    for (i, l) in shown.iter().enumerate() {
        put_inserts(&mut out, i);
        out.push_str(&format!("[{}] {}: {}", format_timestamp(l.start_ms), label(l), l.text.trim()));
        if l.star {
            out.push_str(" ★");
        }
        out.push('\n');
    }
    put_inserts(&mut out, shown.len());
    out.push_str(&crate::attach::transcript_file_list(attachments));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(start: u64, end: u64, sp: Speaker, text: &str) -> Line {
        Line { start_ms: start, end_ms: end, speaker: sp, text: text.into(), star: false, edited: false, other_no: None }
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
        let md = build_transcript_md("2026-12-09 19:30", &lines, &|l: &Line| l.speaker.label().to_string());
        assert_eq!(md, "# 2026-12-09 19:30\n\n[00:01] 自分: こんにちは。\n[01:02] 相手: はい、聞こえます。 ★\n");
    }

    #[test]
    fn 添付は話された順の位置に差し込まれる() {
        use crate::attach::{Attachment, Kind};
        let lines = vec![line(1_000, 3_000, Speaker::Me, "一つ目"), line(10_000, 12_000, Speaker::Other, "二つ目"), line(20_000, 22_000, Speaker::Me, "三つ目")];
        let a = |kind, name: &str, path: &str, ms| Attachment { id: "a1".into(), kind, name: name.into(), path: path.into(), ms, read_ai: false, desc: String::new(), text_file: None, note: String::new() };
        let items = vec![
            a(Kind::Shot, "スクショ 00:12", "images/shot-001.png", Some(12_000)),
            a(Kind::Shot, "スクショ 00:00", "images/shot-002.png", Some(0)),
            a(Kind::File, "末尾.pdf", "C:\\x\\末尾.pdf", Some(99_000)),
            a(Kind::File, "印なし.pdf", "C:\\x\\印なし.pdf", None),
        ];
        let label = |l: &Line| l.speaker.label().to_string();
        let md = build_transcript_md_with("題", &lines, &label, &items);
        let expect = "# 題\n\n\n![スクショ 00:00](images/shot-002.png)\n\n[00:01] 自分: 一つ目\n[00:10] 相手: 二つ目\n\n![スクショ 00:12](images/shot-001.png)\n\n[00:20] 自分: 三つ目\n\n📎 [末尾.pdf](<C:/x/末尾.pdf>)\n\n\n## 添付ファイル\n\n- [印なし.pdf](<C:/x/印なし.pdf>)\n";
        assert_eq!(md, expect);
        // 添付なしは従来と同じ
        assert_eq!(build_transcript_md("題", &lines, &label), build_transcript_md_with("題", &lines, &label, &[]));
    }

    #[test]
    fn 空の行は出さない() {
        let lines = vec![line(0, 100, Speaker::Me, "  "), line(200, 300, Speaker::Me, "あ")];
        let md = build_transcript_md("t", &lines, &|l: &Line| l.speaker.label().to_string());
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
            title: String::new(),
            id: "2026-12-09_1930".into(),
            started_at: "2026-12-09 19:30:00".into(),
            duration_ms: 1234,
            model: "nano".into(),
            refine: "none".into(),
            stars_ms: vec![500],
            other_names: Vec::new(),
            lines: vec![line(0, 1000, Speaker::Other, "テスト")],
        };
        let s = serde_json::to_string(&meta).unwrap();
        assert!(s.contains("\"other\""));
        let back: RecordingMeta = serde_json::from_str(&s).unwrap();
        assert_eq!(back.lines[0].text, "テスト");
        assert_eq!(back.star_count(), 1);
    }
}
