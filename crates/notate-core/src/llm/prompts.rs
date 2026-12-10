//! 言語モデルへの指示文と、本文を渡す形。スマホ版 Notate の `LlmPrompts.kt` の考え方を移し、
//! 要約・質問の各項目に根拠の時刻 `[mm:ss]` を付けさせるようにした（人物の取り違えを本文で確かめられるように）。

use super::ChatMessage;
use crate::transcript::{format_timestamp, Line, RecordingMeta};
use serde::{Deserialize, Serialize};

/// 指示文に渡す本文の 1 行
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PromptLine {
    pub start_ms: u64,
    /// 話者の表示名（自分・相手・山田さん など）
    pub who: String,
    pub text: String,
}

impl PromptLine {
    /// `[mm:ss] 話者: 本文`
    pub fn render(&self) -> String {
        format!("[{}] {}: {}", format_timestamp(self.start_ms), self.who, self.text)
    }
}

/// 録音の本文から、空でない行を渡す形にする（本人が付けた話者名も反映）
pub fn prompt_lines(meta: &RecordingMeta) -> Vec<PromptLine> {
    meta.lines
        .iter()
        .filter(|l: &&Line| !l.text.trim().is_empty())
        .map(|l| PromptLine { start_ms: l.start_ms, who: meta.line_label(l), text: l.text.trim().replace('\n', " ") })
        .collect()
}

pub fn render_lines(lines: &[PromptLine]) -> String {
    lines.iter().map(|l| l.render()).collect::<Vec<_>>().join("\n")
}

/// 「12:30〜20:05」のような時刻の範囲
pub fn range_label(start_ms: u64, end_ms: u64) -> String {
    format!("{}〜{}", format_timestamp(start_ms), format_timestamp(end_ms))
}

const FACTS: &str = "本文に書かれていない事実は書かない。推測で補わない。分からない項目は「記載なし」と書く。人物や発言者を取り違えないよう、誰の発言かを本文の話者名で確かめる。";

const SPEAKERS: &str = "本文の各行は「[時刻] 話者名: 発言」の形。「自分」は録音した本人、「相手」「相手1」などは PC の音の側（オンライン授業や会議の相手）。担当や発言者を書くときは、この話者名をそのまま使う。";

const EVIDENCE: &str = "【必須】概要を除くすべての箇条書きの末尾に、根拠になった本文の時刻を、本文にある `[mm:ss]` の形のまま 1〜2 個付ける（例: `- 1974 年にアフリカへ渡航した。[05:12]`）。時刻のない項目は不可。本文にない時刻は書かない。";

/// 添付資料（本人が録音に添えたファイルと画像の文字）を system に足す節。資料が無ければ空。
pub fn refs_section(refs: &str) -> String {
    if refs.trim().is_empty() {
        return String::new();
    }
    format!(
        "\n\n【添付資料】\n以下は、本人がこの録音に添えたファイルや画像から読み取った文字です（発言ではなく参考資料。画像の文字は読み取りの誤りを含みます）。\
資料の内容を使うときは、出典名（■ の後のファイル名）を示し、発言と取り違えない。資料から書く項目には、時刻の代わりに `[出典: 名前]` を付けてよい。\n\n{}",
        refs.trim()
    )
}

/// 最終の要約の指示（system）
pub fn summary_system() -> String {
    format!(
        "あなたは講義や会議などの録音の文字起こしを要約するアシスタントです。次の見出しで、Markdown・日本語で出力してください。\n\
\n\
## 概要\n（3〜5 行）\n\
## 要点\n（箇条書き）\n\
## 重要な用語と説明\n（用語ごとに箇条書きで短く説明）\n\
## 強調されたこと・試験やテストに関わりそうなこと\n（箇条書き）\n\
## 決まったこと・ToDo\n（担当・期限が分かれば書く。無ければ見出しごと省く）\n\
## 課題・締め切り・連絡事項\n（日時は本文のとおりに書く。無ければ見出しごと省く）\n\
\n\
{EVIDENCE}
{SPEAKERS}
{FACTS}
（最後にもう一度: 各箇条書きの末尾に `[mm:ss]` を付けること。）"
    )
}

/// 最終の要約を作る入力。`body` は本文、または部分ごとの要点メモをつないだもの。
pub fn summary_messages(body: &str, from_notes: bool) -> Vec<ChatMessage> {
    summary_messages_with_refs(body, from_notes, "")
}

/// 添付資料（`refs`、出典名つきの文字）も渡す版
pub fn summary_messages_with_refs(body: &str, from_notes: bool, refs: &str) -> Vec<ChatMessage> {
    let intro = if from_notes {
        "次は、長い文字起こしを部分ごとにまとめた要点メモです（各項目の末尾の `[mm:ss]` は根拠の時刻です）。これをもとに、全体の要約を作ってください。"
    } else {
        "次は文字起こしの本文です。要約してください。"
    };
    vec![ChatMessage::system(format!("{}{}", summary_system(), refs_section(refs))), ChatMessage::user(format!("{intro}\n\n{body}"))]
}

/// 本文の 1 部分を要点メモにする入力
pub fn note_messages(body: &str, range: &str, index: usize, total: usize) -> Vec<ChatMessage> {
    let system = format!(
        "あなたは録音の文字起こしから要点メモを作るアシスタントです。日本語の箇条書きで、\
要点・重要な用語とその説明・強調されたこと・課題や締め切りや連絡事項（日時はそのまま）・\
決まったことや ToDo を、漏らさず簡潔に書いてください。{SPEAKERS}\n{EVIDENCE}\n{FACTS}"
    );
    vec![
        ChatMessage::system(system),
        ChatMessage::user(format!("これは全体を {total} 分割した {index} 番目（時刻 {range}）です。要点メモを作ってください。\n\n{body}")),
    ]
}

/// メモどうしをさらに短くまとめる入力（メモが長すぎて 1 回に入らないとき）
pub fn merge_notes_messages(notes: &str) -> Vec<ChatMessage> {
    let system = format!(
        "あなたは要点メモを整理するアシスタントです。次のメモを、情報を落とさないよう日本語の箇条書きにまとめ直してください。\
各メモの先頭の時刻の範囲と、各項目の末尾の根拠の時刻 `[mm:ss]` は残してください。{FACTS}"
    );
    vec![ChatMessage::system(system), ChatMessage::user(notes)]
}

/// 要約から録音の題名を 1 つ作らせる入力
pub fn title_messages(summary: &str) -> Vec<ChatMessage> {
    let system = "あなたは録音に題名を付けるアシスタントです。次の要約を読み、録音の内容が一目で分かる日本語の題名を 1 つだけ作ってください。20 文字以内の名詞句にし、題名だけを 1 行で出力してください。かぎかっこ・記号・説明・日付は付けないでください。";
    vec![ChatMessage::system(system), ChatMessage::user(format!("要約:\n\n{}", summary.trim()))]
}

/// 質問用の system。`body` は時刻付きの本文（または、長いときは関係しそうな部分と要約）
pub fn ask_system(body: &str, partial: bool) -> String {
    ask_system_with_refs(body, partial, "")
}

/// 添付資料（`refs`）も根拠に使わせる版。資料は本文の前に置く（本文が末尾）。
pub fn ask_system_with_refs(body: &str, partial: bool, refs: &str) -> String {
    let kind = if partial {
        "文字起こしの本文のうち質問に関係しそうな部分（長いため一部だけを渡します。行頭は `[mm:ss]` の時刻。「…」の行は省いた部分）と、あれば要約"
    } else {
        "文字起こしの本文（行頭は `[mm:ss]` の時刻）"
    };
    format!(
        "あなたは録音された講義や会議について質問に答えるアシスタントです。次の{kind}だけを根拠に、日本語で簡潔に答えてください。\
答えの根拠になった箇所の時刻を、本文にある `[mm:ss]` の形のまま添えてください（本文にない時刻は書かない）。\
本文に書かれていないことは「本文からは分かりません」と答えてください。{SPEAKERS}誰の発言かも答えに含めてください。{}\n\n---\n{body}",
        refs_section(refs)
    )
}

/// 用語集を抜き出す入力
pub fn glossary_messages(body: &str, max_terms: usize) -> Vec<ChatMessage> {
    let system = format!(
        "あなたは録音の文字起こしから専門用語を抜き出すアシスタントです。講義や会議で出てくる専門用語・固有名詞・略語を、\
重要なものから最大 {max_terms} 個選び、1 行に 1 つ「用語: 短い説明（1 文）」の形で書いてください。\
箇条書きの記号や番号、前置き、見出しは付けない。説明は本文の内容に沿って書き、本文に書かれていない事実は足さない。\
音声認識の誤りで綴りが揺れている語は、いちばん確からしい表記に直す。"
    );
    vec![ChatMessage::system(system), ChatMessage::user(format!("次の文字起こしから用語を抜き出してください。\n\n{body}"))]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::{Line, Speaker};

    fn meta() -> RecordingMeta {
        let l = |s, sp, o: Option<u32>, t: &str| Line { start_ms: s, end_ms: s + 1000, speaker: sp, text: t.into(), star: false, edited: false, other_no: o };
        RecordingMeta {
            version: 1,
            title: String::new(),
            id: "x".into(),
            started_at: "2026-12-09 10:00:00".into(),
            duration_ms: 100_000,
            model: "2b".into(),
            refine: "done".into(),
            stars_ms: vec![],
            other_names: vec!["山田さん".into()],
            lines: vec![
                l(1_000, Speaker::Me, None, "はじめます。"),
                l(65_000, Speaker::Other, Some(1), "よろしく\nお願いします。"),
                l(70_000, Speaker::Other, Some(2), "  "),
                l(80_000, Speaker::Other, None, "どうも。"),
            ],
        }
    }

    #[test]
    fn 本文は時刻と話者名つきの行になる() {
        let lines = prompt_lines(&meta());
        assert_eq!(lines.len(), 3); // 空の行は除く
        assert_eq!(
            render_lines(&lines),
            "[00:01] 自分: はじめます。\n[01:05] 山田さん: よろしく お願いします。\n[01:20] 相手: どうも。"
        );
    }

    #[test]
    fn 要約の指示は根拠の時刻と取り違え防止を含む() {
        let m = summary_messages("[00:01] 自分: あ", false);
        assert_eq!(m[0].role, "system");
        assert!(m[0].content.contains("## 概要"));
        assert!(m[0].content.contains("[mm:ss]"));
        assert!(m[0].content.contains("取り違えない"));
        assert!(m[1].content.contains("文字起こしの本文"));
        assert!(m[1].content.ends_with("[00:01] 自分: あ"));
        let n = summary_messages("メモ", true);
        assert!(n[1].content.contains("要点メモ"));
    }

    #[test]
    fn 部分のメモの指示は番号と時刻の範囲を含む() {
        let m = note_messages("本文", &range_label(0, 330_000), 2, 5);
        assert!(m[1].content.contains("5 分割した 2 番目（時刻 00:00〜05:30）"));
    }

    #[test]
    fn 質問の指示は本文を末尾に置き_一部のときは断る() {
        let s = ask_system("[00:01] 自分: あ", false);
        assert!(s.ends_with("[00:01] 自分: あ"));
        assert!(s.contains("本文からは分かりません"));
        assert!(!s.contains("一部だけを渡します"));
        assert!(ask_system("x", true).contains("一部だけを渡します"));
    }

    #[test]
    fn 添付資料は出典名つきで_要約と質問の指示に入る() {
        let refs = "■ 出典: レジュメ.pdf\n第3回の資料";
        let m = summary_messages_with_refs("[00:01] 自分: あ", false, refs);
        assert!(m[0].content.contains("【添付資料】") && m[0].content.contains("■ 出典: レジュメ.pdf\n第3回の資料"));
        assert!(m[0].content.contains("[出典: 名前]"));
        assert!(m[1].content.ends_with("[00:01] 自分: あ"));
        // 資料なしは従来どおり
        assert_eq!(summary_messages_with_refs("x", false, " "), summary_messages("x", false));
        assert!(!summary_messages("x", false)[0].content.contains("添付資料"));
        let a = ask_system_with_refs("[00:01] 自分: あ", false, refs);
        assert!(a.contains("■ 出典: レジュメ.pdf"));
        assert!(a.ends_with("\n\n---\n[00:01] 自分: あ"));
        assert_eq!(ask_system_with_refs("b", true, ""), ask_system("b", true));
    }

    #[test]
    fn 用語集の指示は個数を含む() {
        assert!(glossary_messages("本文", 15)[0].content.contains("最大 15 個"));
    }
}
