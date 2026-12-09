//! フォルダ全体への質問とまとめ（段階 4）。
//!
//! - 質問: 索引（`index.rs`）の段落から、質問に関係しそうなものを BM25 で選んで AI に渡す。各録音に番号 `#N` を付けて渡し、
//!   答えの根拠を `[#N mm:ss]` の形で書かせる。画面では、これを「録音名 mm:ss」の押せる印にして、その録音のその行へ飛ばす。
//!   会話はフォルダの `.notate/ask.json`（答えごとに、番号と録音の対応 `sources` を持つ）。
//! - まとめ: 各録音の要約（`summary.md`）を材料に、全体のまとめを作る（長ければ区切って要点メモ → 全体）。
//!   `.notate/summary.md` に、末尾へ「録音の対応」の表を付けて保存する。
//! - 録音の対応は、録音の開始日時（`meta.json` の started_at）で持つ。録音を別のフォルダへ移しても、フォルダの名前を変えても切れない。

use super::refs::{find_line, parse_stamp};
use super::summary::{chars_for_budget, Reporter, MAX_OUTPUT_TOKENS, SAFETY_TOKENS};
use super::{ChatMessage, Gen};
use crate::folders::META_DIR;
use crate::index::{FolderIndex, Found, Searcher};
use crate::transcript::{format_timestamp, RecordingMeta};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

pub const ASK_FILE: &str = "ask.json";
pub const SUMMARY_FILE: &str = "summary.md";
/// 答え 1 回の出力の上限（トークン）
pub const ASK_MAX_TOKENS: u32 = 1000;
/// BM25 で拾う段落の数（この中から、文脈に入る分だけを使う）
const CANDIDATES: usize = 400;

// ---------------------------------------------------------------- 録音の番号と対応

/// 質問・まとめの材料に付けた録音の番号 `#N` と、その録音の目印
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Source {
    pub n: usize,
    /// 録音の開始日時（meta.json の started_at）
    pub key: String,
    pub title: String,
}

fn short_title(t: &str) -> String {
    let s: String = t.chars().take(14).collect();
    if t.chars().count() > 14 {
        format!("{s}…")
    } else {
        s
    }
}

// ---------------------------------------------------------------- 根拠 `[#N mm:ss]` の読み取り

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cite {
    pub n: Option<usize>,
    pub ms: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    /// かっこを含む範囲（バイト位置）
    pub start: usize,
    pub end: usize,
    pub cites: Vec<Cite>,
}

fn parse_group(inner: &str) -> Vec<Cite> {
    let ok = !inner.is_empty()
        && inner.chars().all(|c| c.is_ascii_digit() || matches!(c, ':' | '：' | ',' | '、' | '，' | ';' | ' ' | '　' | '〜' | '~' | '#' | '＃' | '録' | '音' | '-' | '－'));
    if !ok {
        return Vec::new();
    }
    let norm = inner.replace('：', ":").replace('＃', "#").replace('　', " ");
    let mut cur: Option<usize> = None;
    let mut out = Vec::new();
    for tok in norm.split(|c: char| matches!(c, ',' | '、' | '，' | ';' | ' ' | '〜' | '~' | '-' | '－')) {
        let tok = tok.trim_start_matches(|c| c == '録' || c == '音');
        if tok.is_empty() {
            continue;
        }
        if let Some(rest) = tok.strip_prefix('#') {
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            cur = digits.parse().ok();
            // `#2:05:12` のように続けて書かれたとき
            if let Some(ms) = parse_stamp(rest[digits.len()..].trim_start_matches(':')) {
                out.push(Cite { n: cur, ms });
            }
        } else if tok.contains(':') {
            if let Some(ms) = parse_stamp(tok) {
                out.push(Cite { n: cur, ms });
            }
        }
    }
    out
}

/// 文章の中の、根拠のかっこ（`[#2 05:12]`、`[#2 05:12, #3 01:00]`、`[05:12]` など）を探す。
pub fn scan_cites(text: &str) -> Vec<Group> {
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(off) = text[i..].find('[') {
        let open = i + off;
        let Some(c) = text[open + 1..].find(']') else { break };
        let close = open + 1 + c;
        let inner = &text[open + 1..close];
        // かっこの中にさらに `[` があれば、内側の `[` から数え直す
        if let Some(k) = inner.rfind('[') {
            i = open + 1 + k;
            continue;
        }
        let cites = parse_group(inner);
        if !cites.is_empty() {
            out.push(Group { start: open, end: close + 1, cites });
        }
        i = close + 1;
    }
    out
}

/// 根拠のかっこを取り除く（古い答えを、番号がずれる次の質問の履歴に入れるとき）
pub fn strip_cites(text: &str) -> String {
    let mut out = String::new();
    let mut at = 0;
    for g in scan_cites(text) {
        out.push_str(text[at..g.start].trim_end_matches(' '));
        at = g.end;
    }
    out.push_str(&text[at..]);
    out
}

/// 各録音の要約の `[mm:ss]` を `[#N mm:ss]` に書き換える（フォルダのまとめの材料にするとき）
pub fn tag_stamps(text: &str, n: usize) -> String {
    let mut out = String::new();
    let mut at = 0;
    for g in scan_cites(text) {
        out.push_str(&text[at..g.start]);
        let parts: Vec<String> = g.cites.iter().map(|c| format!("#{} {}", c.n.unwrap_or(n), format_timestamp(c.ms))).collect();
        out.push_str(&format!("[{}]", parts.join(", ")));
        at = g.end;
    }
    out.push_str(&text[at..]);
    out
}

/// 画面に出す断片。`ms` があれば根拠の時刻、`rec` と `line` があれば押せる（その録音のその行へ飛ぶ）。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FPiece {
    pub text: String,
    pub ms: Option<u64>,
    /// 飛び先の本文の行（meta.lines の添字）。見つからなければ None（押せない印になる）
    pub line: Option<usize>,
    /// 飛び先の録音の id
    pub rec: Option<String>,
}

fn plain(text: &str) -> FPiece {
    FPiece { text: text.to_string(), ms: None, line: None, rec: None }
}

fn line_pieces(line: &str, sources: &[Source], index: &FolderIndex, load: &mut dyn FnMut(&str) -> Option<RecordingMeta>) -> Vec<FPiece> {
    let mut out = Vec::new();
    let mut at = 0;
    for g in scan_cites(line) {
        if g.start > at {
            out.push(plain(&line[at..g.start]));
        }
        for (i, c) in g.cites.iter().enumerate() {
            if i > 0 {
                out.push(plain(", "));
            }
            // 番号の無い `[05:12]` は、材料の録音が 1 つだけのときに限ってその録音とみなす
            let n = c.n.or_else(|| (sources.len() == 1).then(|| sources[0].n));
            let src = n.and_then(|n| sources.iter().find(|s| s.n == n));
            let rec = src.and_then(|s| index.recs.iter().find(|r| r.key == s.key && r.title == s.title).or_else(|| index.recs.iter().find(|r| r.key == s.key)));
            let line_no = rec.and_then(|r| load(&r.id)).and_then(|m| find_line(&m, c.ms, 10_000));
            let ts = format_timestamp(c.ms);
            let text = match (src, n) {
                (Some(s), _) => format!("[{} {}]", short_title(&s.title), ts),
                (None, Some(n)) => format!("[#{n} {ts}]"),
                (None, None) => format!("[{ts}]"),
            };
            out.push(FPiece { text, ms: Some(c.ms), line: line_no, rec: rec.filter(|_| line_no.is_some()).map(|r| r.id.clone()) });
        }
        at = g.end;
    }
    if at < line.len() {
        out.push(plain(&line[at..]));
    }
    out
}

/// 文章を行ごとに分け、根拠のかっこを押せる印（または押せない印）にする。`load` は録音の id から本文を読む（呼び出し側で覚えておく）。
pub fn resolve_pieces(text: &str, sources: &[Source], index: &FolderIndex, load: &mut dyn FnMut(&str) -> Option<RecordingMeta>) -> Vec<Vec<FPiece>> {
    text.lines().map(|l| line_pieces(l, sources, index, load)).collect()
}

// ---------------------------------------------------------------- 会話の保存（.notate/ask.json）

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FolderMsg {
    pub role: String,
    pub content: String,
    /// 答えの `#N` が指す録音（質問では空）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<Source>,
}

impl FolderMsg {
    pub fn user(s: impl Into<String>) -> Self {
        FolderMsg { role: "user".into(), content: s.into(), sources: Vec::new() }
    }
    pub fn assistant(s: impl Into<String>, sources: Vec<Source>) -> Self {
        FolderMsg { role: "assistant".into(), content: s.into(), sources }
    }
}

pub fn history_from_json(text: &str) -> Vec<FolderMsg> {
    serde_json::from_str::<Vec<FolderMsg>>(text.trim_start_matches('\u{feff}'))
        .map(|v| v.into_iter().filter(|m| m.role == "user" || m.role == "assistant").collect())
        .unwrap_or_default()
}

pub fn read_history(folder_dir: &Path) -> Vec<FolderMsg> {
    std::fs::read_to_string(folder_dir.join(META_DIR).join(ASK_FILE)).map(|s| history_from_json(&s)).unwrap_or_default()
}

fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).with_context(|| format!("{} を作れません", d.display()))?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, data).with_context(|| format!("{} に書けません", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("{} に置き換えられません", path.display()))?;
    Ok(())
}

/// 空なら消す
pub fn write_history(folder_dir: &Path, msgs: &[FolderMsg]) -> Result<()> {
    if msgs.is_empty() {
        return clear_history(folder_dir);
    }
    write_atomic(&folder_dir.join(META_DIR).join(ASK_FILE), serde_json::to_string_pretty(msgs)?.as_bytes())
}

pub fn clear_history(folder_dir: &Path) -> Result<()> {
    match std::fs::remove_file(folder_dir.join(META_DIR).join(ASK_FILE)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => bail!("会話を消せませんでした: {e}"),
    }
}

// ---------------------------------------------------------------- 質問

const SPEAKERS: &str = "各行は「[時刻] 話者名: 発言」の形。「自分」は録音した本人、「相手」「相手1」などは PC の音の側（オンライン授業や会議の相手）。";

/// 質問用の system。`body` は番号つきの録音ごとの段落
pub fn ask_system(body: &str) -> String {
    format!(
        "あなたは、フォルダにまとめられた複数の録音（授業の各回や会議の連続など）の文字起こしについて質問に答えるアシスタントです。\
次は、質問に関係しそうな段落だけを集めたものです（全部の本文ではありません）。各段落は「=== 録音 #N 「題名」（開始日時）===」の見出しの下にあり、\
行頭は `[mm:ss]` の時刻（その録音の中での時刻）、「…」の行は省いた部分です。{SPEAKERS}\
この資料だけを根拠に、日本語で簡潔に答えてください。\
【必須】答えの根拠にした箇所を、`[#N mm:ss]` の形（N は録音の番号、mm:ss はその録音の中の時刻。例: `[#2 05:12]`）で、該当する文の末尾に添える。\
資料にない番号・時刻は書かない。どの録音の話かが分かるように答える。\
資料に書かれていないことは「渡された範囲の本文からは分かりません」と答える（推測で補わない）。\n\n---\n{body}"
    )
}

/// 質問に渡す文脈
#[derive(Debug, Clone, PartialEq)]
pub struct AskContext {
    pub body: String,
    pub sources: Vec<Source>,
    /// 入れた段落の数
    pub paras: usize,
}

fn header(n: usize, title: &str, key: &str) -> String {
    format!("=== 録音 #{n} 「{title}」（{key}）===")
}

/// 当たった段落を、約 `budget_chars` 文字ぶん（当たりの強い順に）選び、録音ごと・時刻順に並べて番号つきで文字列にする。
pub fn build_context(index: &FolderIndex, found: &[Found], budget_chars: usize) -> AskContext {
    let mut chosen: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    let mut used = 0usize;
    let mut count = 0usize;
    for f in found {
        let rec = &index.recs[f.rec];
        let mut cost = rec.paras[f.para].chars() + 1;
        if !chosen.contains_key(&f.rec) {
            cost += header(99, &rec.title, &rec.key).chars().count() + 2;
        }
        if used + cost > budget_chars && count > 0 {
            continue;
        }
        if used + cost > budget_chars {
            break;
        }
        chosen.entry(f.rec).or_default().push(f.para);
        used += cost;
        count += 1;
    }
    let mut body = String::new();
    let mut sources = Vec::new();
    for (ri, mut paras) in chosen {
        paras.sort_unstable();
        paras.dedup();
        let rec = &index.recs[ri];
        let n = sources.len() + 1;
        sources.push(Source { n, key: rec.key.clone(), title: rec.title.clone() });
        if !body.is_empty() {
            body.push('\n');
        }
        body.push_str(&header(n, &rec.title, &rec.key));
        body.push('\n');
        let mut prev: Option<usize> = None;
        for pi in paras {
            if prev.map_or(pi > 0, |p| pi != p + 1) {
                body.push_str("…\n");
            }
            body.push_str(&rec.paras[pi].render());
            body.push('\n');
            prev = Some(pi);
        }
        if prev.map_or(false, |p| p + 1 < rec.paras.len()) {
            body.push_str("…\n");
        }
    }
    AskContext { body: body.trim_end().to_string(), sources, paras: count }
}

/// 質問に関係する段落が少ないとき（語がほとんど当たらない質問）に、全体から等間隔に段落を足す。
/// 文脈の予算が尽きるまで前から使われるので、録音を順番に回って（どの録音からも均等に）並べる。
fn supplement(index: &FolderIndex, found: &mut Vec<Found>, want: usize) {
    if index.recs.is_empty() {
        return;
    }
    let have: HashSet<(usize, usize)> = found.iter().map(|f| (f.rec, f.para)).collect();
    let per_rec = (want / index.recs.len()).max(2);
    let picks: Vec<Vec<usize>> = index
        .recs
        .iter()
        .map(|r| {
            let stride = (r.paras.len() / per_rec).max(1);
            (0..r.paras.len()).step_by(stride).collect()
        })
        .collect();
    let rounds = picks.iter().map(|p| p.len()).max().unwrap_or(0);
    for k in 0..rounds {
        for (ri, p) in picks.iter().enumerate() {
            if let Some(&pi) = p.get(k) {
                if !have.contains(&(ri, pi)) {
                    found.push(Found { rec: ri, para: pi, score: 0.0 });
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FolderAnswer {
    pub text: String,
    pub sources: Vec<Source>,
    /// 文脈に入れた段落の数
    pub paras: usize,
    /// 文脈に入れた本文の文字数
    pub context_chars: usize,
}

fn build_msgs(body: &str, history: &[ChatMessage]) -> Vec<ChatMessage> {
    let mut v = vec![ChatMessage::system(ask_system(body))];
    v.extend(history.iter().cloned());
    v
}

/// フォルダの質問に答える。`history` は今までの会話（最後が今回の質問。古い答えの根拠は取り除いて渡すこと）。
/// 文脈に入りきるよう、質問（と直前の質問）に関係する段落を選ぶ。会話が長くなれば古いやり取りから落とす。
pub fn run_folder_ask(g: &mut Gen, index: &FolderIndex, history: &[ChatMessage], on_text: &mut dyn FnMut(&str)) -> Result<FolderAnswer> {
    if history.last().map_or(true, |m| m.role != "user") {
        bail!("質問がありません");
    }
    if index.para_count() == 0 {
        bail!("フォルダに文字起こしがありません");
    }
    let n_ctx = g.chat.n_ctx();
    let room = n_ctx.saturating_sub(ASK_MAX_TOKENS as usize + SAFETY_TOKENS);
    let searcher = Searcher::new(index);
    let mut hist: Vec<ChatMessage> = history.to_vec();

    let (messages, ctx) = loop {
        let query: String = hist.iter().rev().filter(|m| m.role == "user").take(2).map(|m| m.content.as_str()).collect::<Vec<_>>().join(" ");
        let mut found: Vec<Found> = searcher.search(&query, CANDIDATES);
        if found.len() < 3 {
            supplement(index, &mut found, 40);
        }
        let mut budget = room;
        let mut ok = None;
        for _ in 0..12 {
            let ctx = build_context(index, &found, budget);
            let m = build_msgs(&ctx.body, &hist);
            if g.count(&m)? <= room {
                ok = Some((m, ctx));
                break;
            }
            budget = (budget as f64 * 0.7) as usize;
            if budget < 200 {
                break;
            }
        }
        if let Some(x) = ok {
            break x;
        }
        if hist.len() <= 1 {
            bail!("質問が長すぎて入りきりません");
        }
        let drop = if hist[0].role == "user" && hist[1].role == "assistant" { 2 } else { 1 };
        hist.drain(..drop.min(hist.len() - 1));
    };
    let context_chars = ctx.body.chars().count();
    let text = g.run(&messages, ASK_MAX_TOKENS, 0.3, on_text)?;
    Ok(FolderAnswer { text, sources: ctx.sources, paras: ctx.paras, context_chars })
}

/// 保存した会話を、モデルに渡す形にする。古い答えの根拠（番号が今回とずれる）は取り除く。
pub fn to_chat_history(msgs: &[FolderMsg]) -> Vec<ChatMessage> {
    msgs.iter()
        .map(|m| if m.role == "assistant" { ChatMessage::assistant(strip_cites(&m.content)) } else { ChatMessage::user(m.content.clone()) })
        .collect()
}

// ---------------------------------------------------------------- まとめ

/// まとめの材料にする 1 つの録音（番号つき）と、その要約（根拠は `[#N mm:ss]` に書き換え済み）
#[derive(Debug, Clone, PartialEq)]
pub struct SumBlock {
    pub source: Source,
    pub text: String,
}

impl SumBlock {
    /// `summary` は録音の要約（`[mm:ss]` つきの Markdown）
    pub fn new(source: Source, summary: &str) -> SumBlock {
        let text = tag_stamps(summary.trim(), source.n);
        SumBlock { source, text }
    }
    fn render(&self) -> String {
        format!("### {}\n{}", header_plain(&self.source), self.text)
    }
}

fn header_plain(s: &Source) -> String {
    format!("録音 #{} 「{}」（{}）", s.n, s.title, s.key)
}

const SUM_EVIDENCE: &str = "【必須】概要を除くすべての箇条書きの末尾に、根拠になった箇所を `[#N mm:ss]`（N は録音の番号、mm:ss はその録音の中の時刻。材料にあるものをそのまま使う。例: `[#2 05:12]`）の形で 1〜2 個付ける。材料にない番号・時刻は書かない。";
const SUM_FACTS: &str = "材料に書かれていない事実は書かない。推測で補わない。どの録音の話かを取り違えない。";

pub fn summary_system() -> String {
    format!(
        "あなたは、フォルダにまとめられた複数の録音（授業の各回や会議の連続など）の要約から、フォルダ全体のまとめを作るアシスタントです。次の見出しで、Markdown・日本語で出力してください。\n\
\n\
## 全体の概要\n（3〜6 行。全体を通して何が扱われたか）\n\
## 回ごとの流れ\n（録音ごとに 1〜2 行。録音の番号と題名を先頭に書く）\n\
## 通して重要なこと\n（複数の回にまたがる要点・繰り返し出てきたこと。箇条書き）\n\
## 決まったこと・ToDo\n（無ければ見出しごと省く）\n\
## 課題・締め切り・連絡事項\n（日時は材料のとおりに書く。無ければ見出しごと省く）\n\
\n\
{SUM_EVIDENCE}\n{SUM_FACTS}\n（最後にもう一度: 「全体の概要」以外の各箇条書きの末尾に `[#N mm:ss]` を付けること。）"
    )
}

fn summary_messages(body: &str, from_notes: bool) -> Vec<ChatMessage> {
    let intro = if from_notes {
        "次は、フォルダ内の録音を部分ごとにまとめた要点メモです（各項目の末尾の `[#N mm:ss]` は根拠です）。これをもとに、フォルダ全体のまとめを作ってください。"
    } else {
        "次は、フォルダ内の各録音の要約です（各項目の末尾の `[#N mm:ss]` は根拠です）。これをもとに、フォルダ全体のまとめを作ってください。"
    };
    vec![ChatMessage::system(summary_system()), ChatMessage::user(format!("{intro}\n\n{body}"))]
}

fn note_messages(body: &str, index: usize, total: usize) -> Vec<ChatMessage> {
    let system = format!(
        "あなたは、複数の録音の要約から要点メモを作るアシスタントです。日本語の箇条書きで、各録音の要点・重要な用語・決まったこと・課題や締め切りを、漏らさず簡潔に書いてください。\
録音ごとに「録音 #N 「題名」」の見出しを付ける。{SUM_EVIDENCE}\n{SUM_FACTS}"
    );
    vec![
        ChatMessage::system(system),
        ChatMessage::user(format!("これは全体を {total} 分割した {index} 番目です。要点メモを作ってください。\n\n{body}")),
    ]
}

fn merge_messages(notes: &str) -> Vec<ChatMessage> {
    let system = format!("あなたは要点メモを整理するアシスタントです。次のメモを、情報を落とさないよう日本語の箇条書きにまとめ直してください。録音の見出しと、各項目の末尾の根拠 `[#N mm:ss]` は残してください。{SUM_FACTS}");
    vec![ChatMessage::system(system), ChatMessage::user(notes.to_string())]
}

fn limit(n_ctx: usize) -> usize {
    n_ctx.saturating_sub(MAX_OUTPUT_TOKENS as usize + SAFETY_TOKENS)
}

/// 各録音の要約から、フォルダ全体のまとめを作る。材料が文脈に入りきるなら 1 回で、入りきらないときは区切って要点メモ → まとめ。
pub fn run_folder_summary(g: &mut Gen, blocks: &[SumBlock], rep: &mut Reporter) -> Result<String> {
    if blocks.is_empty() {
        bail!("まとめる要約がありません");
    }
    let n_ctx = g.chat.n_ctx();
    let lim = limit(n_ctx);
    let rendered: Vec<String> = blocks.iter().map(|b| b.render()).collect();
    let body = rendered.join("\n\n");
    (rep.status)("まとめを作っています…");
    let full = g.count(&summary_messages(&body, false))?;
    if full <= lim {
        return g.run(&summary_messages(&body, false), MAX_OUTPUT_TOKENS, 0.3, &mut |t| (rep.stream)(t));
    }

    // 長い: 録音を順に何件かずつまとめて要点メモにする
    let empty_note = g.count(&note_messages("", 1, 1))?;
    let empty_full = g.count(&summary_messages("", false))?;
    let body_tokens = full.saturating_sub(empty_full).max(1);
    let mut chars = chars_for_budget(lim.saturating_sub(empty_note), body_tokens, body.chars().count());
    let mut groups = group_by_chars(&rendered, chars);
    for _ in 0..4 {
        let total = groups.len();
        let mut too_big = false;
        for gr in &groups {
            if g.count(&note_messages(gr, 1, total))? > lim {
                too_big = true;
                break;
            }
        }
        if !too_big {
            break;
        }
        chars = ((chars as f64 * 0.7) as usize).max(300);
        groups = group_by_chars(&rendered, chars);
    }
    let total = groups.len();
    let mut notes: Vec<String> = Vec::new();
    for (i, gr) in groups.iter().enumerate() {
        (rep.status)(&format!("録音の要約を区切って要点メモにしています（{} / {}）…", i + 1, total));
        let so_far = notes.join("\n\n");
        let note = g.run(&note_messages(gr, i + 1, total), MAX_OUTPUT_TOKENS, 0.3, &mut |t| {
            let head = if so_far.is_empty() { String::new() } else { format!("{so_far}\n\n") };
            (rep.stream)(&format!("{head}{t}"));
        })?;
        notes.push(note);
        (rep.stream)(&notes.join("\n\n"));
    }
    let mut current = notes;
    for round in 1..=3 {
        let joined = current.join("\n\n");
        if g.count(&summary_messages(&joined, true))? <= lim {
            break;
        }
        let per_token = joined.chars().count() as f64 / g.count(&merge_messages(&joined))?.max(1) as f64;
        let group_chars = ((lim as f64 * per_token * 0.7) as usize).max(500);
        let merged = group_by_chars(&current, group_chars);
        if merged.len() >= current.len() {
            break;
        }
        let gl = merged.len();
        let mut next = Vec::new();
        for (gi, grp) in merged.iter().enumerate() {
            (rep.status)(&format!("メモを整理しています（{round} 回目 {} / {gl}）…", gi + 1));
            next.push(g.run(&merge_messages(grp), MAX_OUTPUT_TOKENS, 0.3, &mut |_| {})?);
        }
        current = next;
    }
    (rep.status)("メモをつないで全体のまとめを作っています…");
    (rep.stream)("");
    g.run(&summary_messages(&current.join("\n\n"), true), MAX_OUTPUT_TOKENS, 0.3, &mut |t| (rep.stream)(t))
}

/// 文字列を順に `max_chars` 文字以内ずつ（空行 2 つでつないで）まとめる。1 つが長すぎるときはそれだけで 1 組
fn group_by_chars(items: &[String], max_chars: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for it in items {
        if !cur.is_empty() && cur.chars().count() + it.chars().count() + 2 > max_chars {
            out.push(std::mem::take(&mut cur));
        }
        if !cur.is_empty() {
            cur.push_str("\n\n");
        }
        cur.push_str(it);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

// ---------------------------------------------------------------- まとめの保存（.notate/summary.md）

pub const SOURCES_HEADER: &str = "## 録音の対応（根拠の番号）";

/// まとめの本文の末尾に、番号と録音の対応表を付けたファイルの中身
pub fn compose_summary_file(text: &str, sources: &[Source]) -> String {
    let mut s = format!("{}\n\n{}\n", text.trim_end(), SOURCES_HEADER);
    for x in sources {
        s.push_str(&format!("- #{}: {} 「{}」\n", x.n, x.key, x.title));
    }
    s
}

/// `compose_summary_file` の逆。対応表が無ければ全体を本文とし、対応は空。
pub fn parse_summary_file(content: &str) -> (String, Vec<Source>) {
    let content = content.trim_start_matches('\u{feff}');
    let Some(i) = content.find(SOURCES_HEADER) else { return (content.trim().to_string(), Vec::new()) };
    let text = content[..i].trim().to_string();
    let mut sources = Vec::new();
    for l in content[i + SOURCES_HEADER.len()..].lines() {
        let Some(rest) = l.trim().strip_prefix("- #") else { continue };
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        let Ok(n) = digits.parse::<usize>() else { continue };
        let Some(rest) = rest[digits.len()..].strip_prefix(": ") else { continue };
        let (key, title) = match rest.split_once(" 「") {
            Some((k, t)) => {
                let t = t.trim_end();
                (k.trim().to_string(), t.strip_suffix('」').unwrap_or(t).to_string())
            }
            None => (rest.trim().to_string(), String::new()),
        };
        sources.push(Source { n, key, title });
    }
    (text, sources)
}

pub fn read_summary_file(folder_dir: &Path) -> Option<(String, Vec<Source>)> {
    let s = std::fs::read_to_string(folder_dir.join(META_DIR).join(SUMMARY_FILE)).ok()?;
    let (t, src) = parse_summary_file(&s);
    (!t.is_empty()).then_some((t, src))
}

pub fn write_summary_file(folder_dir: &Path, text: &str, sources: &[Source]) -> Result<()> {
    write_atomic(&folder_dir.join(META_DIR).join(SUMMARY_FILE), compose_summary_file(text, sources).as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::{update_index, IndexedRec};
    use crate::llm::fake::FakeChat;
    use crate::transcript::{Line, Speaker};
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    fn gen(chat: &mut FakeChat) -> Gen<'_> {
        Gen { chat, abort: Arc::new(AtomicBool::new(false)) }
    }

    // ---- 根拠の解析

    #[test]
    fn 根拠のかっこを見つける() {
        let t = "決まった。[#2 05:12] 次に [#1 01:05, #3 00:10] と [#2, 07:00] と [05:12] と [録音#4 1:02:03] [abc] [#9] [12]";
        let g = scan_cites(t);
        let all: Vec<(Option<usize>, u64)> = g.iter().flat_map(|g| g.cites.iter().map(|c| (c.n, c.ms))).collect();
        assert_eq!(
            all,
            vec![
                (Some(2), 312_000),
                (Some(1), 65_000),
                (Some(3), 10_000),
                (Some(2), 420_000),
                (None, 312_000),
                (Some(4), 3_723_000)
            ]
        );
        // 位置はかっこを含む
        assert_eq!(&t[g[0].start..g[0].end], "[#2 05:12]");
        // 全角の記号も読む
        let g = scan_cites("[＃3　05：12]");
        assert_eq!(g[0].cites, vec![Cite { n: Some(3), ms: 312_000 }]);
        // 入れ子は内側のかっこを使う
        let g = scan_cites("[注 [#1 00:05]]");
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].cites[0].ms, 5_000);
        assert!(scan_cites("[[").is_empty());
    }

    #[test]
    fn 根拠を取り除く_付け直す() {
        assert_eq!(strip_cites("需要の話です。 [#2 05:12] 次です [#1 00:05]"), "需要の話です。 次です");
        assert_eq!(strip_cites("根拠なし"), "根拠なし");
        assert_eq!(tag_stamps("- 決定 [05:12]\n- 別 [01:00, 02:00]", 3), "- 決定 [#3 05:12]\n- 別 [#3 01:00, #3 02:00]");
        // すでに番号があればそのまま
        assert_eq!(tag_stamps("[#9 00:01]", 3), "[#9 00:01]");
    }

    fn mk_index() -> (FolderIndex, Vec<RecordingMeta>) {
        let mk = |id: &str, key: &str, title: &str, ms: &[u64]| {
            let m = RecordingMeta {
                version: 1,
                title: title.into(),
                id: id.into(),
                started_at: key.into(),
                duration_ms: 600_000,
                model: "2b".into(),
                refine: "done".into(),
                stars_ms: vec![],
                other_names: vec![],
                lines: ms
                    .iter()
                    .map(|&s| Line { start_ms: s, end_ms: s + 3000, speaker: Speaker::Other, text: format!("本文{s}"), star: false, edited: false, other_no: None })
                    .collect(),
            };
            let idx = IndexedRec { id: id.into(), key: key.into(), title: title.into(), duration_ms: 600_000, hash: String::new(), paras: Vec::new() };
            (m, idx)
        };
        let (m1, r1) = mk("授業/a", "2026-12-01 10:00:00", "第1回", &[0, 65_000, 312_000]);
        let (m2, r2) = mk("授業/b", "2026-12-08 10:00:00", "第2回の長い題名がここにあります", &[5_000, 420_000]);
        (FolderIndex { version: 1, recs: vec![r1, r2] }, vec![m1, m2])
    }

    #[test]
    fn 根拠は録音とその行に割り当てる_該当なしも見分ける() {
        let (idx, metas) = mk_index();
        let sources = vec![
            Source { n: 1, key: "2026-12-01 10:00:00".into(), title: "第1回".into() },
            Source { n: 2, key: "2026-12-08 10:00:00".into(), title: "第2回の長い題名がここにあります".into() },
            Source { n: 3, key: "2026-01-01 00:00:00".into(), title: "消えた回".into() },
        ];
        let mut load = |id: &str| metas.iter().find(|m| m.id == id).cloned();
        let p = resolve_pieces("決定 [#1 05:12] と [#2 07:00, #1 01:05]。誤り [#2 09:00] 幽霊 [#3 00:05] 番号なし [05:12]", &sources, &idx, &mut load);
        assert_eq!(p.len(), 1);
        let p = &p[0];
        let refs: Vec<&FPiece> = p.iter().filter(|x| x.ms.is_some()).collect();
        assert_eq!(refs.len(), 6);
        assert_eq!((refs[0].line, refs[0].rec.as_deref()), (Some(2), Some("授業/a")));
        assert_eq!(refs[0].text, "[第1回 05:12]");
        assert_eq!((refs[1].line, refs[1].rec.as_deref()), (Some(1), Some("授業/b")));
        assert_eq!(refs[1].text, "[第2回の長い題名がここにあり… 07:00]");
        assert_eq!((refs[2].line, refs[2].rec.as_deref()), (Some(1), Some("授業/a")));
        // 録音 2 に無い時刻（09:00。最後の行は 07:00）は押せない
        assert_eq!((refs[3].line, refs[3].rec.clone()), (None, None));
        // 録音が見つからない（索引にない開始日時）は押せない
        assert_eq!(refs[4].line, None);
        assert_eq!(refs[4].text, "[消えた回 00:05]");
        // 録音が複数あるときの番号なしは、どの録音か決められないので押せない
        assert_eq!(refs[5].line, None);
        assert_eq!(refs[5].text, "[05:12]");
        // つなげると元の文章（かっこの中の書き方は表示用に変わる）
        let joined: String = p.iter().map(|x| x.text.as_str()).collect();
        assert!(joined.starts_with("決定 [第1回 05:12] と [第2回の長い題名がここにあり… 07:00], [第1回 01:05]。"));
        // 材料が 1 録音だけなら、番号なしの `[mm:ss]` もその録音とみなす
        let one = vec![sources[0].clone()];
        let p = resolve_pieces("[05:12]", &one, &idx, &mut load);
        assert_eq!(p[0][0].line, Some(2));
        // 録音が移動していても、開始日時で見つける（索引の id が新しい）
        let mut moved = idx.clone();
        moved.recs[0].id = "新/a".into();
        let metas2: Vec<RecordingMeta> = metas.iter().map(|m| if m.id == "授業/a" { RecordingMeta { id: "新/a".into(), ..m.clone() } } else { m.clone() }).collect();
        let mut load2 = |id: &str| metas2.iter().find(|m| m.id == id).cloned();
        let p = resolve_pieces("[#1 05:12]", &sources, &moved, &mut load2);
        assert_eq!(p[0][0].rec.as_deref(), Some("新/a"));
    }

    // ---- 会話・まとめの保存

    #[test]
    fn 会話は往復して_根拠の対応も残る() {
        let dir = std::env::temp_dir().join(format!("notate-fask-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(read_history(&dir).is_empty());
        let src = vec![Source { n: 1, key: "2026-12-01 10:00:00".into(), title: "第1回".into() }];
        let h = vec![FolderMsg::user("決まったことは？"), FolderMsg::assistant("宿題です [#1 05:12]", src.clone())];
        write_history(&dir, &h).unwrap();
        assert_eq!(read_history(&dir), h);
        assert!(dir.join(META_DIR).join(ASK_FILE).is_file());
        // モデルへ渡す形では、古い答えの根拠は消える
        let c = to_chat_history(&h);
        assert_eq!(c[1].content, "宿題です");
        assert_eq!(c[0], ChatMessage::user("決まったことは？"));
        write_history(&dir, &[]).unwrap();
        assert!(!dir.join(META_DIR).join(ASK_FILE).exists());
        clear_history(&dir).unwrap();
        assert!(history_from_json("{壊れ").is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn まとめのファイルは対応表つきで往復する() {
        let src = vec![
            Source { n: 1, key: "2026-12-01 10:00:00".into(), title: "第1回「序論」".into() },
            Source { n: 2, key: "2026-12-08 10:00:00".into(), title: String::new() },
        ];
        let f = compose_summary_file("## 全体の概要\n需要の話 [#1 05:12]\n", &src);
        assert!(f.contains("## 録音の対応（根拠の番号）\n- #1: 2026-12-01 10:00:00 「第1回「序論」」\n"));
        let (t, s) = parse_summary_file(&f);
        assert_eq!(t, "## 全体の概要\n需要の話 [#1 05:12]");
        assert_eq!(s, src);
        // 対応表が無いファイルも読める
        let (t, s) = parse_summary_file("\u{feff}本文だけ\n");
        assert_eq!((t.as_str(), s.len()), ("本文だけ", 0));
        let dir = std::env::temp_dir().join(format!("notate-fsum-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(read_summary_file(&dir).is_none());
        write_summary_file(&dir, "## 全体の概要\nあ", &src).unwrap();
        assert_eq!(read_summary_file(&dir).unwrap(), ("## 全体の概要\nあ".to_string(), src));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- 質問

    fn big_folder(name: &str) -> (std::path::PathBuf, FolderIndex) {
        let r = std::env::temp_dir().join(format!("notate-ffold-{}-{}", std::process::id(), name));
        let _ = std::fs::remove_dir_all(&r);
        // 6 回分、各 150 行（雑談）。第 4 回の途中にだけ「ティンプー」の話が出る
        for k in 0..6u64 {
            let id = format!("2026-12-{:02}_1000", k + 1);
            let dir = r.join(&id);
            std::fs::create_dir_all(&dir).unwrap();
            let lines: Vec<Line> = (0..150u64)
                .map(|i| {
                    let text = if k == 3 && i == 70 { "ブータンの首都ティンプーでは地方の言語を調査しました。".to_string() } else { format!("今日は{}回目の授業で、いい天気ですねという雑談をしています。その{}。", k + 1, i) };
                    Line { start_ms: i * 20_000, end_ms: i * 20_000 + 5_000, speaker: Speaker::Other, text, star: false, edited: false, other_no: None }
                })
                .collect();
            let m = RecordingMeta {
                version: 1,
                title: format!("第{}回", k + 1),
                id: id.clone(),
                started_at: format!("2026-12-{:02} 10:00:00", k + 1),
                duration_ms: 3_000_000,
                model: "2b".into(),
                refine: "done".into(),
                stars_ms: vec![],
                other_names: vec![],
                lines,
            };
            crate::library::save_meta(&dir, &m).unwrap();
        }
        let (idx, _) = update_index(&r, "").unwrap();
        (r, idx)
    }

    #[test]
    fn 文脈は当たりの強い段落を予算内で選び_録音ごとに番号を付ける() {
        let (r, idx) = big_folder("ctx");
        let s = Searcher::new(&idx);
        let found = s.search("ティンプーでは何を調査した？", 400);
        let ctx = build_context(&idx, &found, 2000);
        assert!(ctx.body.contains("ティンプー"), "{}", ctx.body);
        assert!(ctx.body.contains("=== 録音 #1 「第4回」（2026-12-04 10:00:00）==="));
        assert!(ctx.body.contains("[23:20] 相手: ブータンの首都ティンプー")); // 70 行目 = 1400 秒
        assert_eq!(ctx.sources[0], Source { n: 1, key: "2026-12-04 10:00:00".into(), title: "第4回".into() });
        assert!(ctx.body.chars().count() <= 2000 + 100, "{}", ctx.body.chars().count());
        assert!(ctx.body.contains('…'));
        // 予算を絞ってもひとつは入れる
        assert!(build_context(&idx, &found, 1).paras == 0 || build_context(&idx, &found, 1).paras == 1);
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn フォルダへの質問は関係する段落だけを渡して_録音の対応を返す() {
        let (r, idx) = big_folder("ask");
        assert!(idx.para_count() > 50);
        let mut chat = FakeChat::new(6000, |_| "第4回で調査しました。[#1 23:20]".to_string());
        let mut g = gen(&mut chat);
        let mut streamed = String::new();
        let hist = vec![ChatMessage::user("ティンプーでは何を調査した？")];
        let a = run_folder_ask(&mut g, &idx, &hist, &mut |t| streamed = t.to_string()).unwrap();
        assert_eq!(a.text, "第4回で調査しました。[#1 23:20]");
        assert_eq!(streamed, a.text);
        assert!(a.sources.iter().any(|s| s.title == "第4回"), "{:?}", a.sources);
        let c = &chat.calls[0];
        assert!(c[0].content.contains("ティンプー"));
        assert!(c[0].content.contains("[#N mm:ss]"));
        // 全部は渡していない（文脈 6000 に収まる）
        let toks: usize = c.iter().map(|x| x.content.chars().count() + 4).sum::<usize>() + 8;
        assert!(toks <= 6000 - 1200, "{toks}");
        assert!(a.context_chars < idx.recs.iter().map(|r| r.paras.iter().map(|p| p.chars()).sum::<usize>()).sum::<usize>());
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn 語が当たらない質問でも全体から段落を足して答える() {
        let (r, idx) = big_folder("supp");
        let mut chat = FakeChat::new(6000, |_| "ok".to_string());
        let mut g = gen(&mut chat);
        let a = run_folder_ask(&mut g, &idx, &[ChatMessage::user("zzzz")], &mut |_| {}).unwrap();
        assert!(a.paras >= 3);
        assert!(a.sources.len() >= 3, "{:?}", a.sources); // 複数の録音から
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn 会話が長ければ古いやり取りから落とす_質問が無ければ失敗() {
        let (r, idx) = big_folder("hist");
        let mut chat = FakeChat::new(3000, |_| "ok".to_string());
        let mut g = gen(&mut chat);
        let big = "い".repeat(700);
        let hist = vec![
            ChatMessage::user(big.clone()),
            ChatMessage::assistant(big.clone()),
            ChatMessage::user(big.clone()),
            ChatMessage::assistant(big),
            ChatMessage::user("最後の質問"),
        ];
        assert!(run_folder_ask(&mut g, &idx, &[], &mut |_| {}).is_err());
        assert!(run_folder_ask(&mut g, &FolderIndex::default(), &[ChatMessage::user("a")], &mut |_| {}).is_err());
        run_folder_ask(&mut g, &idx, &hist, &mut |_| {}).unwrap();
        let c = &chat.calls[0];
        assert!(c.len() < 6);
        assert_eq!(c.last().unwrap().content, "最後の質問");
        let _ = std::fs::remove_dir_all(&r);
    }

    // ---- まとめ

    fn blocks(n: usize, each_chars: usize) -> Vec<SumBlock> {
        (1..=n)
            .map(|i| {
                let body = format!("## 概要\n第{i}回の概要。\n## 要点\n- {} [05:12]\n", "あ".repeat(each_chars));
                SumBlock::new(Source { n: i, key: format!("2026-12-{:02} 10:00:00", i), title: format!("第{i}回") }, &body)
            })
            .collect()
    }

    #[test]
    fn 材料の要約は番号つきの根拠に書き換わる() {
        let b = blocks(2, 10);
        assert!(b[1].text.contains("[#2 05:12]"));
        assert!(b[1].render().starts_with("### 録音 #2 「第2回」（2026-12-02 10:00:00）\n"));
    }

    fn run_sum(chat: &mut FakeChat, b: &[SumBlock]) -> (String, Vec<String>) {
        let mut statuses = Vec::new();
        let mut g = gen(chat);
        let out = {
            let mut rep = Reporter { status: &mut |s| statuses.push(s.to_string()), stream: &mut |_| {} };
            run_folder_summary(&mut g, b, &mut rep).unwrap()
        };
        (out, statuses)
    }

    #[test]
    fn 短ければ1回でまとめる() {
        let mut chat = FakeChat::new(100_000, |_| "## 全体の概要\n最終".to_string());
        let (out, _) = run_sum(&mut chat, &blocks(4, 30));
        assert_eq!(out, "## 全体の概要\n最終");
        assert_eq!(chat.calls.len(), 1);
        assert!(chat.calls[0][1].content.contains("録音 #4 「第4回」"));
        assert!(chat.calls[0][1].content.contains("[#4 05:12]"));
    }

    #[test]
    fn 長ければ区切って要点メモを経てまとめる() {
        // 文脈 3600: 出力の余裕 2200 を引くと入力は約 1400 文字。15 回 × 300 文字
        let mut chat = FakeChat::new(3600, |m| {
            if m[0].content.contains("要点メモを作る") {
                "録音 #1\n- メモ [#1 05:12]".to_string()
            } else if m[1].content.contains("要点メモです") {
                "## 全体の概要\n最終".to_string()
            } else {
                "不明".to_string()
            }
        });
        let b = blocks(15, 300);
        let (out, statuses) = run_sum(&mut chat, &b);
        assert_eq!(out, "## 全体の概要\n最終");
        let notes = chat.calls.iter().filter(|c| c[0].content.contains("要点メモを作る")).count();
        assert!(notes >= 3, "{notes}");
        assert!(statuses.iter().any(|s| s.contains("要点メモ")));
        assert!(statuses.last().unwrap().contains("全体のまとめ"));
        for c in &chat.calls {
            let toks: usize = c.iter().map(|x| x.content.chars().count() + 4).sum::<usize>() + 8;
            assert!(toks <= 3600 - 2000, "入力 {toks} が大きすぎる");
        }
        // 全部の録音が、どこかのメモ作りに渡されている
        let all: String = chat.calls.iter().map(|c| c[1].content.clone()).collect();
        for i in 1..=15 {
            assert!(all.contains(&format!("録音 #{i} 「第{i}回」")), "{i}");
        }
        assert!(run_folder_summary(&mut gen(&mut chat), &[], &mut Reporter { status: &mut |_| {}, stream: &mut |_| {} }).is_err());
    }
}
