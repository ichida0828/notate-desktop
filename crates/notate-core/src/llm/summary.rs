//! 要約。本文が文脈に入りきるなら 1 回で、入りきらないときは区切って部分ごとの要点メモ → 全体の要約（map-reduce）。
//! スマホ版 Notate の `LlmJobs.runSummary` と `TranscriptText.chunk` の考え方を移したもの。

use super::prompts::{self, PromptLine};
use super::Gen;
use crate::library;
use anyhow::{Context, Result};
use std::path::Path;

pub const SUMMARY_FILE: &str = "summary.md";
/// 要約・メモ 1 回の出力の上限（トークン）
pub const MAX_OUTPUT_TOKENS: u32 = 2000;
/// 文脈に残しておく余裕（トークン）
pub const SAFETY_TOKENS: usize = 200;

/// 本文の一部分（長い本文を区切ったとき）。時刻はミリ秒。
#[derive(Debug, Clone, PartialEq)]
pub struct TextChunk {
    pub start_ms: u64,
    pub end_ms: u64,
    /// `[mm:ss] 話者: 本文` の行を並べたもの
    pub text: String,
}

/// 行を `max_chars` 文字以内の部分に分ける（行の途中では切らない。1 行が長すぎるときだけ文字数で切る）。
/// 各部分の時刻は、含まれる行の開始時刻（終わりは次の部分の開始、最後は `total_end_ms`）。
pub fn chunk_lines(lines: &[PromptLine], max_chars: usize, total_end_ms: u64) -> Vec<TextChunk> {
    let max_chars = max_chars.max(1);
    let mut groups: Vec<(u64, String)> = Vec::new();
    let mut cur = String::new();
    let mut cur_chars = 0usize;
    let mut cur_start = 0u64;
    for line in lines {
        let rendered = line.render();
        let mut rest: Vec<char> = rendered.chars().collect();
        if rest.is_empty() {
            continue;
        }
        // 長すぎる 1 行は文字数で切る（切った後ろの部分にも時刻を付け直さないので、前の部分と同じ時刻に属す）
        while rest.len() > max_chars {
            if cur_chars > 0 {
                groups.push((cur_start, std::mem::take(&mut cur)));
                cur_chars = 0;
            }
            groups.push((line.start_ms, rest[..max_chars].iter().collect()));
            rest.drain(..max_chars);
        }
        let add = rest.len() + if cur_chars == 0 { 0 } else { 1 };
        if cur_chars > 0 && cur_chars + add > max_chars {
            groups.push((cur_start, std::mem::take(&mut cur)));
            cur_chars = 0;
        }
        if cur_chars == 0 {
            cur_start = line.start_ms;
        } else {
            cur.push('\n');
            cur_chars += 1;
        }
        cur.extend(rest.iter());
        cur_chars += rest.len();
    }
    if cur_chars > 0 {
        groups.push((cur_start, cur));
    }
    let n = groups.len();
    let starts: Vec<u64> = groups.iter().map(|g| g.0).collect();
    groups
        .into_iter()
        .enumerate()
        .map(|(i, (start, text))| {
            let end = if i + 1 < n { starts[i + 1] } else { total_end_ms.max(start) };
            TextChunk { start_ms: start, end_ms: end, text }
        })
        .collect()
}

/// 1 部分に入れてよい文字数。本文全体のトークン数・文字数から文字あたりのトークン数を求め、
/// 余裕（0.85 倍）を見て `token_budget` に収まる文字数にする。
pub fn chars_for_budget(token_budget: usize, body_tokens: usize, body_chars: usize) -> usize {
    if body_tokens == 0 || body_chars == 0 {
        return token_budget.max(500);
    }
    let chars_per_token = body_chars as f64 / body_tokens as f64;
    ((token_budget as f64 * chars_per_token * 0.85) as usize).max(500)
}

/// 進み具合の知らせ先
pub struct Reporter<'a> {
    /// 「部分 2 / 5 を処理中」などの状況
    pub status: &'a mut dyn FnMut(&str),
    /// 途中経過（生成中の全文）
    pub stream: &'a mut dyn FnMut(&str),
}

fn limit(n_ctx: usize) -> usize {
    n_ctx.saturating_sub(MAX_OUTPUT_TOKENS as usize + SAFETY_TOKENS)
}

/// 要約を作る。`lines` は本文、`duration_ms` は録音の長さ。結果は Markdown。
pub fn run_summary(g: &mut Gen, lines: &[PromptLine], duration_ms: u64, rep: &mut Reporter) -> Result<String> {
    run_summary_with_refs(g, lines, duration_ms, "", rep)
}

/// 添付資料（`refs`、出典名つき。収まる長さに切り詰めて渡す）も入れて要約する。最終の要約にだけ資料を入れる
/// （部分ごとの要点メモは、その部分の発言だけを見る）。
pub fn run_summary_with_refs(g: &mut Gen, lines: &[PromptLine], duration_ms: u64, refs: &str, rep: &mut Reporter) -> Result<String> {
    let n_ctx = g.chat.n_ctx();
    let body = prompts::render_lines(lines);
    let lim = limit(n_ctx);

    let full = g.count(&prompts::summary_messages_with_refs(&body, false, refs))?;
    (rep.status)("要約しています…");
    if full <= lim {
        let msgs = prompts::summary_messages_with_refs(&body, false, refs);
        return g.run(&msgs, MAX_OUTPUT_TOKENS, 0.3, &mut |t| (rep.stream)(t));
    }

    // 長い本文: 部分ごとに要点メモ → メモをつないで最終の要約
    let empty_note = g.count(&prompts::note_messages("", "00:00〜00:00", 1, 1))?;
    let empty_full = g.count(&prompts::summary_messages_with_refs("", false, refs))?;
    let body_tokens = full.saturating_sub(empty_full).max(1);
    let mut chars = chars_for_budget(lim.saturating_sub(empty_note), body_tokens, body.chars().count());
    let mut chunks = chunk_lines(lines, chars, duration_ms);
    // 見積もりが外れて 1 部分が入りきらないときは、小さく切り直す
    for _ in 0..4 {
        let total = chunks.len();
        let mut too_big = false;
        for c in &chunks {
            let m = prompts::note_messages(&c.text, &prompts::range_label(c.start_ms, c.end_ms), 1, total);
            if g.count(&m)? > lim {
                too_big = true;
                break;
            }
        }
        if !too_big {
            break;
        }
        chars = ((chars as f64 * 0.7) as usize).max(300);
        chunks = chunk_lines(lines, chars, duration_ms);
    }

    let total = chunks.len();
    let mut notes: Vec<String> = Vec::new();
    for (i, c) in chunks.iter().enumerate() {
        let range = prompts::range_label(c.start_ms, c.end_ms);
        (rep.status)(&format!("部分 {} / {}（{}）を要点メモにしています…", i + 1, total, range));
        let msgs = prompts::note_messages(&c.text, &range, i + 1, total);
        let so_far = notes.join("\n\n");
        let note = g.run(&msgs, MAX_OUTPUT_TOKENS, 0.3, &mut |t| {
            let head = if so_far.is_empty() { String::new() } else { format!("{so_far}\n\n") };
            (rep.stream)(&format!("{head}### {range}\n{t}"));
        })?;
        notes.push(format!("### {range}\n{note}"));
        (rep.stream)(&notes.join("\n\n"));
    }

    // メモが 1 回に入らないときは、メモどうしをさらにまとめる（最大 3 回）
    let mut current = notes;
    for round in 1..=3 {
        let joined = current.join("\n\n");
        if g.count(&prompts::summary_messages_with_refs(&joined, true, refs))? <= lim {
            break;
        }
        let per_token = joined.chars().count() as f64 / g.count(&prompts::merge_notes_messages(&joined))?.max(1) as f64;
        let group_chars = ((lim as f64 * per_token * 0.7) as usize).max(500);
        let mut groups: Vec<String> = Vec::new();
        let mut cur = String::new();
        for n in &current {
            if !cur.is_empty() && cur.chars().count() + n.chars().count() > group_chars {
                groups.push(std::mem::take(&mut cur));
            }
            if !cur.is_empty() {
                cur.push_str("\n\n");
            }
            cur.push_str(n);
        }
        if !cur.is_empty() {
            groups.push(cur);
        }
        if groups.len() >= current.len() {
            break; // これ以上まとまらない
        }
        let gl = groups.len();
        let mut next = Vec::new();
        for (gi, grp) in groups.iter().enumerate() {
            (rep.status)(&format!("メモを整理しています（{round} 回目 {} / {gl}）…", gi + 1));
            next.push(g.run(&prompts::merge_notes_messages(grp), MAX_OUTPUT_TOKENS, 0.3, &mut |_| {})?);
        }
        current = next;
    }

    (rep.status)("メモをつないで最終の要約を作っています…");
    (rep.stream)("");
    let msgs = prompts::summary_messages_with_refs(&current.join("\n\n"), true, refs);
    g.run(&msgs, MAX_OUTPUT_TOKENS, 0.3, &mut |t| (rep.stream)(t))
}

/// 録音に添えた資料（画像の文字と「AI に読ませる」にしたファイルの文字）を、文脈の長さ（トークン）に合わせて切り詰めた文字列にする。
/// 文脈の 4 分の 1 ほどの文字数までにする（日本語は 1 文字がおよそ 1 トークン前後）。
pub fn refs_for_ai(n_ctx: usize, dir: &Path) -> String {
    crate::attach::format_refs(&crate::attach::ref_docs(dir), (n_ctx / 4).max(500))
}

/// summary.md の書き込み（別名に書いてから置き換える）
pub fn write_summary(dir: &Path, text: &str) -> Result<()> {
    let p = dir.join(SUMMARY_FILE);
    let tmp = dir.join("summary.md.tmp");
    std::fs::write(&tmp, format!("{}\n", text.trim_end())).with_context(|| format!("{} に書けません", tmp.display()))?;
    std::fs::rename(&tmp, &p).with_context(|| format!("{} に置き換えられません", p.display()))?;
    Ok(())
}

pub fn read_summary(dir: &Path) -> Option<String> {
    let s = std::fs::read_to_string(dir.join(SUMMARY_FILE)).ok()?;
    let s = s.trim_start_matches('\u{feff}').trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

/// 録音の本文から要約する入口（ファイルに保存する）
pub fn summarize_recording(g: &mut Gen, dir: &Path, rep: &mut Reporter) -> Result<String> {
    let meta = library::load_meta(dir)?;
    let lines = prompts::prompt_lines(&meta);
    if lines.is_empty() {
        anyhow::bail!("文字起こしがありません");
    }
    let refs = refs_for_ai(g.chat.n_ctx(), dir);
    let text = run_summary_with_refs(g, &lines, meta.duration_ms, &refs, rep)?;
    if text.trim().is_empty() {
        anyhow::bail!("要約が空でした。もう一度お試しください");
    }
    write_summary(dir, &text)?;
    // 題名がまだ無ければ、要約から AI に付けさせる。失敗しても要約はできているので、題名は付けずに終える
    if meta.title.trim().is_empty() {
        (rep.status)("題名を考えています…");
        if let Ok(title) = make_title(g, &text) {
            if !title.is_empty() {
                // 要約のあいだに本文が直されているかもしれないので、読み直してから題名だけ変える
                let mut now = library::load_meta(dir)?;
                if now.title.trim().is_empty() {
                    now.title = title;
                    library::save_meta(dir, &now)?;
                }
            }
        }
    }
    Ok(text)
}

/// 題名の上限（文字）
pub const TITLE_MAX_CHARS: usize = 30;

/// 要約から題名を 1 つ作る（整えたもの。作れなければ空）
pub fn make_title(g: &mut Gen, summary: &str) -> Result<String> {
    let raw = g.run(&prompts::title_messages(summary), 60, 0.3, &mut |_| {})?;
    Ok(clean_title(&raw))
}

/// モデルの出力から題名だけを取り出す: 最初の空でない行、「題名:」やかぎかっこ・記号・末尾の句点を除き、長すぎれば切る
pub fn clean_title(raw: &str) -> String {
    let line = raw.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    let mut s = line.trim_start_matches(|c: char| c == '#' || c == '-' || c == '*' || c.is_whitespace()).to_string();
    for p in ["題名：", "題名:", "タイトル：", "タイトル:"] {
        if let Some(rest) = s.strip_prefix(p) {
            s = rest.to_string();
        }
    }
    let s = s.replace("**", "");
    let s = s
        .trim()
        .trim_matches(|c: char| "「」『』\"'“”‘’【】`".contains(c) || c.is_whitespace())
        .trim_end_matches(|c: char| c == '。' || c == '.')
        .trim();
    let s: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    s.chars().take(TITLE_MAX_CHARS).collect()
}

/// 一覧に出す要約の冒頭。「## 概要」の本文（無ければ見出し以外の最初の行から）を、
/// 根拠の時刻 `[mm:ss]`・出典・Markdown の記号を除いて 1 行につなぎ、`max_chars` 文字までにする。
pub fn summary_excerpt(text: &str, max_chars: usize) -> String {
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let body: Vec<&str> = match lines.iter().position(|l| l.starts_with('#') && l.contains("概要")) {
        Some(i) => lines[i + 1..].iter().take_while(|l| !l.starts_with('#')).copied().collect(),
        None => lines.iter().filter(|l| !l.starts_with('#')).copied().collect(),
    };
    let mut out = String::new();
    for l in body {
        let l = l.trim_start_matches(|c: char| c == '-' || c == '*' || c == '・' || c.is_whitespace());
        let l = strip_refs(&l.replace("**", ""));
        let l = l.trim();
        if l.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(l);
        if out.chars().count() >= max_chars {
            break;
        }
    }
    let mut s: String = out.chars().take(max_chars).collect();
    if out.chars().count() > max_chars {
        s.push('…');
    }
    s
}

/// `[00:10]`・`[#2 01:23]`・`[出典: 資料.pdf]` のような根拠の印を除く（ほかの角かっこは残す）
fn strip_refs(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(open) = rest.find('[') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        match after.find(']') {
            Some(close) => {
                let inner = &after[..close];
                let is_ref = inner.starts_with("出典")
                    || (!inner.is_empty() && inner.contains(':') && inner.chars().all(|c| c.is_ascii_digit() || ":#〜~-–, 、".contains(c)));
                if !is_ref {
                    out.push('[');
                    out.push_str(inner);
                    out.push(']');
                } else {
                    // 印の前の空白を残さない
                    let t = out.trim_end().len();
                    out.truncate(t);
                }
                rest = &after[close + 1..];
            }
            None => {
                out.push_str(&rest[open..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::fake::FakeChat;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    fn pl(ms: u64, text: &str) -> PromptLine {
        PromptLine { start_ms: ms, who: "自分".into(), text: text.into() }
    }

    #[test]
    fn 区切りは行の途中で切らず_時刻は先頭行と次の部分の開始() {
        // 1 行は "[00:00] 自分: " + 本文 で 12 文字 + 本文
        let lines: Vec<_> = (0..6).map(|i| pl(i * 10_000, "あいうえお")).collect();
        let each = lines[0].render().chars().count(); // 17
        let chunks = chunk_lines(&lines, each * 2 + 1, 100_000);
        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks[0].start_ms, 0);
        assert_eq!(chunks[0].end_ms, 20_000);
        assert_eq!(chunks[1].start_ms, 20_000);
        assert_eq!(chunks[2].end_ms, 100_000);
        assert_eq!(chunks[0].text.lines().count(), 2);
        // 全部つなげると元の本文に戻る
        let all: Vec<_> = chunks.iter().flat_map(|c| c.text.lines().map(|s| s.to_string())).collect();
        assert_eq!(all, lines.iter().map(|l| l.render()).collect::<Vec<_>>());
    }

    #[test]
    fn 長すぎる1行は文字数で切る() {
        let lines = vec![pl(0, &"あ".repeat(100))];
        let chunks = chunk_lines(&lines, 40, 5_000);
        assert!(chunks.len() >= 3);
        assert!(chunks.iter().all(|c| c.text.chars().count() <= 40));
        assert_eq!(chunks.iter().map(|c| c.text.clone()).collect::<String>(), lines[0].render());
    }

    #[test]
    fn 空の本文は区切りなし() {
        assert!(chunk_lines(&[], 100, 0).is_empty());
    }

    #[test]
    fn 文字数の見積もり() {
        // 1 トークン 2 文字、予算 1000 トークン → 0.85 倍で 1700 文字
        assert_eq!(chars_for_budget(1000, 500, 1000), 1700);
        // 本文が極端に短い・見積もれない
        assert_eq!(chars_for_budget(100, 0, 0), 500);
        assert_eq!(chars_for_budget(1000, 10, 10), 850);
    }

    fn run(chat: &mut FakeChat, lines: &[PromptLine], dur: u64) -> (String, Vec<String>) {
        let mut statuses: Vec<String> = Vec::new();
        let mut streams: Vec<String> = Vec::new();
        let mut g = Gen { chat, abort: Arc::new(AtomicBool::new(false)) };
        let out = {
            let mut rep = Reporter { status: &mut |s| statuses.push(s.to_string()), stream: &mut |s| streams.push(s.to_string()) };
            run_summary(&mut g, lines, dur, &mut rep).unwrap()
        };
        (out, statuses)
    }

    #[test]
    fn 短い本文は1回で要約する() {
        let mut chat = FakeChat::new(100_000, |_| "## 概要\n要点 [00:10]".to_string());
        let lines: Vec<_> = (0..5).map(|i| pl(i * 10_000, "あいうえお")).collect();
        let (out, _) = run(&mut chat, &lines, 60_000);
        assert!(out.contains("[00:10]"));
        assert_eq!(chat.calls.len(), 1);
        assert!(chat.calls[0][1].content.contains("[00:20] 自分: あいうえお"));
    }

    #[test]
    fn 添付資料は最終の要約にだけ入る() {
        let refs = "■ 出典: レジュメ.pdf
配布資料";
        let run_with = |chat: &mut FakeChat, lines: &[PromptLine], dur: u64| {
            let mut g = Gen { chat, abort: Arc::new(AtomicBool::new(false)) };
            let mut rep = Reporter { status: &mut |_| {}, stream: &mut |_| {} };
            run_summary_with_refs(&mut g, lines, dur, refs, &mut rep).unwrap()
        };
        // 短い本文: 1 回の要約の system に資料が入る
        let mut chat = FakeChat::new(100_000, |_| "## 概要
ok".to_string());
        let lines: Vec<_> = (0..5).map(|i| pl(i * 10_000, "あいうえお")).collect();
        run_with(&mut chat, &lines, 60_000);
        assert_eq!(chat.calls.len(), 1);
        assert!(chat.calls[0][0].content.contains("■ 出典: レジュメ.pdf"));
        // 長い本文: 部分のメモには入らず、最終の要約にだけ入る
        let mut chat = FakeChat::new(3400, |m| if m[0].content.contains("要点メモを作る") { "- メモ [00:00]".to_string() } else { "## 概要
最終".to_string() });
        let lines: Vec<_> = (0..200).map(|i| pl(i * 10_000, "あいうえおかきくけこ")).collect();
        run_with(&mut chat, &lines, 2_000_000);
        let (notes, finals): (Vec<_>, Vec<_>) = chat.calls.iter().partition(|c| c[0].content.contains("要点メモを作る"));
        assert!(notes.len() >= 3 && notes.iter().all(|c| !c[0].content.contains("レジュメ.pdf")));
        assert_eq!(finals.len(), 1);
        assert!(finals[0][0].content.contains("レジュメ.pdf"));
    }

    #[test]
    fn 長い本文は部分ごとのメモを経て最終の要約になる() {
        // 文脈 3400 トークン: 出力の余裕 2200 を引くと入力は約 1200 文字
        let mut chat = FakeChat::new(3400, |m| {
            if m[0].content.contains("要点メモを作る") {
                "- 部分のメモ [00:00]".to_string()
            } else if m[1].content.contains("要点メモです") {
                "## 概要\n最終".to_string()
            } else {
                "不明".to_string()
            }
        });
        let lines: Vec<_> = (0..200).map(|i| pl(i * 10_000, "あいうえおかきくけこ")).collect();
        let (out, statuses) = run(&mut chat, &lines, 2_000_000);
        assert_eq!(out, "## 概要\n最終");
        let notes = chat.calls.iter().filter(|c| c[0].content.contains("要点メモを作る")).count();
        assert!(notes >= 3, "部分は複数: {notes}");
        assert!(statuses.iter().any(|s| s.contains("部分 1 /")));
        assert!(statuses.last().unwrap().contains("最終の要約"));
        // どの呼び出しも文脈に収まっている
        for c in &chat.calls {
            let toks: usize = c.iter().map(|x| x.content.chars().count() + 4).sum::<usize>() + 8;
            assert!(toks <= 3400 - 2000, "入力 {toks} が大きすぎる");
        }
        // 最後の呼び出しは、メモをつないだもの
        let last = chat.calls.last().unwrap();
        assert!(last[1].content.contains("### 00:00〜"));
    }

    #[test]
    fn 要約は録音フォルダに保存して読める() {
        let dir = std::env::temp_dir().join(format!("notate-sum-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(read_summary(&dir).is_none());
        write_summary(&dir, "## 概要\nテスト [00:05]\n\n").unwrap();
        assert_eq!(read_summary(&dir).unwrap(), "## 概要\nテスト [00:05]");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn 題名の出力を整える() {
        assert_eq!(clean_title("「需要と供給の基礎」"), "需要と供給の基礎");
        assert_eq!(clean_title("\n題名: **線形代数 第3回**。\n説明: …"), "線形代数 第3回");
        assert_eq!(clean_title("# タイトル：  ゼミの  進め方 "), "ゼミの 進め方");
        assert_eq!(clean_title(""), "");
        assert_eq!(clean_title(&"あ".repeat(50)).chars().count(), TITLE_MAX_CHARS);
    }

    #[test]
    fn 要約の冒頭は概要から根拠の印を除いて取る() {
        let md = "## 概要\n- 需要曲線の傾きを説明した [00:10]。\n- 次回は小テスト [#2 05:00][出典: 資料.pdf]\n\n## 要点\n- ほか [01:00]";
        assert_eq!(summary_excerpt(md, 100), "需要曲線の傾きを説明した。 次回は小テスト");
        assert_eq!(summary_excerpt(md, 5), "需要曲線の…");
        // 「概要」が無ければ見出し以外から
        assert_eq!(summary_excerpt("## まとめ\n内容 [x] です", 100), "内容 [x] です");
    }

    fn rec_dir(name: &str, title: &str) -> std::path::PathBuf {
        use crate::transcript::{Line, RecordingMeta, Speaker};
        let dir = std::env::temp_dir().join(format!("notate-sumtitle-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let m = RecordingMeta {
            version: 1,
            title: title.into(),
            id: name.into(),
            started_at: "2026-12-10 10:00:00".into(),
            duration_ms: 60_000,
            model: "2b".into(),
            refine: "done".into(),
            stars_ms: vec![],
            other_names: vec![],
            lines: vec![Line { start_ms: 0, end_ms: 3000, speaker: Speaker::Other, text: "需要と供給の話".into(), star: false, edited: false, other_no: None }],
        };
        library::save_meta(&dir, &m).unwrap();
        dir
    }

    fn summarize(dir: &Path) -> usize {
        let mut chat = FakeChat::new(100_000, |m| if m[0].content.contains("題名を付ける") { "「需要と供給」".to_string() } else { "## 概要\n需要の話 [00:00]".to_string() });
        let mut g = Gen { chat: &mut chat, abort: Arc::new(AtomicBool::new(false)) };
        let mut rep = Reporter { status: &mut |_| {}, stream: &mut |_| {} };
        summarize_recording(&mut g, dir, &mut rep).unwrap();
        chat.calls.len()
    }

    #[test]
    fn 題名が無ければ要約のあとに題名を付ける() {
        let dir = rec_dir("auto", "");
        assert_eq!(summarize(&dir), 2);
        assert_eq!(library::load_meta(&dir).unwrap().title, "需要と供給");
        assert!(read_summary(&dir).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn 付けた題名は変えない() {
        let dir = rec_dir("keep", "第1回 経済学");
        assert_eq!(summarize(&dir), 1);
        assert_eq!(library::load_meta(&dir).unwrap().title, "第1回 経済学");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
