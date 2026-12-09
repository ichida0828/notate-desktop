//! 質問。本文（長いときは質問に関係しそうな部分）を文脈に渡して答える。会話は録音フォルダの `ask.json` に残す。

use super::prompts::{self, PromptLine};
use super::{ChatMessage, Gen};
use crate::search::normalize_to_string;
use anyhow::{bail, Context, Result};
use std::path::Path;

pub const FILE: &str = "ask.json";
/// 答え 1 回の出力の上限（トークン）
pub const ASK_MAX_TOKENS: u32 = 1000;
const SAFETY_TOKENS: usize = 200;

// ---------------------------------------------------------------- 会話の保存

pub fn history_to_json(messages: &[ChatMessage]) -> String {
    serde_json::to_string_pretty(messages).unwrap_or_else(|_| "[]".into())
}

/// 本人の質問と答えだけを読む。壊れていたら空。
pub fn history_from_json(text: &str) -> Vec<ChatMessage> {
    serde_json::from_str::<Vec<ChatMessage>>(text.trim_start_matches('\u{feff}'))
        .map(|v| v.into_iter().filter(|m| m.role == "user" || m.role == "assistant").collect())
        .unwrap_or_default()
}

pub fn read_history(dir: &Path) -> Vec<ChatMessage> {
    std::fs::read_to_string(dir.join(FILE)).map(|s| history_from_json(&s)).unwrap_or_default()
}

/// 別名に書いてから置き換える（書きかけで落ちても前の会話が壊れない）。空なら消す。
pub fn write_history(dir: &Path, messages: &[ChatMessage]) -> Result<()> {
    if messages.is_empty() {
        return clear_history(dir);
    }
    let tmp = dir.join("ask.json.tmp");
    std::fs::write(&tmp, history_to_json(messages)).with_context(|| format!("{} に書けません", tmp.display()))?;
    std::fs::rename(&tmp, dir.join(FILE)).context("会話を保存できませんでした")?;
    Ok(())
}

pub fn clear_history(dir: &Path) -> Result<()> {
    match std::fs::remove_file(dir.join(FILE)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => bail!("会話を消せませんでした: {e}"),
    }
}

// ---------------------------------------------------------------- 関係しそうな部分の選び方

/// 文字の 2 つ組（正規化したあと。空白は除く）。短い語は 1 文字のまま
fn bigrams(s: &str) -> Vec<String> {
    let cs: Vec<char> = normalize_to_string(s).chars().filter(|c| !c.is_whitespace() && !c.is_ascii_punctuation()).collect();
    if cs.len() < 2 {
        return cs.iter().map(|c| c.to_string()).collect();
    }
    cs.windows(2).map(|w| w.iter().collect()).collect()
}

/// 助詞などで全部ひらがなの 2 つ組は、どの文にも出るので得点に数えない
fn informative(b: &str) -> bool {
    b.chars().any(|c| !('\u{3041}'..='\u{309f}').contains(&c) && c != 'ー')
}

/// 本文を約 `window_chars` 文字ずつの窓に分け、質問との 2 つ組の一致が多い窓を `budget_chars` 文字ぶん選んで時刻順に並べる。
/// 選ばれなかった部分の位置には「…」の行を置く。どれも一致しなければ、先頭から順に選ぶ。
pub fn select_relevant(lines: &[PromptLine], query: &str, budget_chars: usize, window_chars: usize) -> String {
    let rendered: Vec<String> = lines.iter().map(|l| l.render()).collect();
    // 窓に分ける
    let mut windows: Vec<(usize, usize)> = Vec::new(); // [開始行, 終了行)
    let (mut a, mut n) = (0usize, 0usize);
    for (i, r) in rendered.iter().enumerate() {
        let c = r.chars().count() + 1;
        if n > 0 && n + c > window_chars {
            windows.push((a, i));
            a = i;
            n = 0;
        }
        n += c;
    }
    if a < rendered.len() {
        windows.push((a, rendered.len()));
    }
    let q: std::collections::HashSet<String> = bigrams(query).into_iter().filter(|b| informative(b)).collect();
    let scores: Vec<usize> = windows
        .iter()
        .map(|&(s, e)| {
            let text = normalize_to_string(&rendered[s..e].iter().map(|r| r.splitn(2, "] ").nth(1).unwrap_or(r).to_string()).collect::<Vec<_>>().join(" "));
            let present: std::collections::HashSet<String> = {
                let cs: Vec<char> = text.chars().filter(|c| !c.is_whitespace() && !c.is_ascii_punctuation()).collect();
                cs.windows(2).map(|w| w.iter().collect()).collect()
            };
            q.iter().filter(|b| present.contains(*b)).count()
        })
        .collect();
    let mut order: Vec<usize> = (0..windows.len()).collect();
    order.sort_by(|&x, &y| scores[y].cmp(&scores[x]).then(x.cmp(&y)));
    let mut chosen = vec![false; windows.len()];
    let mut used = 0usize;
    for w in order {
        let (s, e) = windows[w];
        let len: usize = rendered[s..e].iter().map(|r| r.chars().count() + 1).sum();
        if used + len > budget_chars && used > 0 {
            continue;
        }
        if used + len > budget_chars {
            break;
        }
        chosen[w] = true;
        used += len;
    }
    let mut out = String::new();
    let mut prev_chosen = true;
    for (w, &(s, e)) in windows.iter().enumerate() {
        if chosen[w] {
            if !prev_chosen {
                out.push_str("…\n");
            }
            out.push_str(&rendered[s..e].join("\n"));
            out.push('\n');
        }
        prev_chosen = chosen[w];
    }
    if !prev_chosen {
        out.push_str("…\n");
    }
    out.trim_end().to_string()
}

// ---------------------------------------------------------------- 質問を実行する

fn build(body: &str, partial: bool, refs: &str, history: &[ChatMessage]) -> Vec<ChatMessage> {
    let mut v = vec![ChatMessage::system(prompts::ask_system_with_refs(body, partial, refs))];
    v.extend(history.iter().cloned());
    v
}

/// 質問に答える。`history` は今までの会話すべて（最後が今回のユーザーの質問）。
/// 本文が文脈に入りきらないときは、関係しそうな部分（と、あれば要約）を渡す。
/// 会話が長くなって入りきらないときは、古いやり取りから落とす（最後の質問は残す）。
pub fn run_ask(g: &mut Gen, lines: &[PromptLine], summary: Option<&str>, history: &[ChatMessage], on_text: &mut dyn FnMut(&str)) -> Result<String> {
    run_ask_with_refs(g, lines, summary, "", history, on_text)
}

/// 添付資料（`refs`、出典名つき）も根拠に使わせる版。資料は呼ぶ側が文脈の約 4 分の 1 までに切り詰めて渡す
/// （`summary::refs_for_ai`）。本文を選ぶときの予算（`room`）にも資料の分が入る。
pub fn run_ask_with_refs(g: &mut Gen, lines: &[PromptLine], summary: Option<&str>, refs: &str, history: &[ChatMessage], on_text: &mut dyn FnMut(&str)) -> Result<String> {
    if history.last().map_or(true, |m| m.role != "user") {
        bail!("質問がありません");
    }
    let n_ctx = g.chat.n_ctx();
    let room = n_ctx.saturating_sub(ASK_MAX_TOKENS as usize + SAFETY_TOKENS);
    let mut hist: Vec<ChatMessage> = history.to_vec();
    let body = prompts::render_lines(lines);

    let messages = loop {
        // まず本文を全部渡してみる
        let full = build(&body, false, refs, &hist);
        if g.count(&full)? <= room {
            break full;
        }
        // 入らなければ、質問（と、その前の質問）に関係しそうな部分を、入る分だけ選ぶ
        let query: String = hist.iter().rev().filter(|m| m.role == "user").take(2).map(|m| m.content.as_str()).collect::<Vec<_>>().join(" ");
        let mut budget = room;
        let mut found = None;
        for _ in 0..10 {
            let mut b = select_relevant(lines, &query, budget, 600);
            if let Some(s) = summary {
                b = format!("【要約】
{}

【本文の一部】
{}", s.trim(), b);
            }
            let m = build(&b, true, refs, &hist);
            if g.count(&m)? <= room {
                found = Some(m);
                break;
            }
            budget = (budget as f64 * 0.7) as usize;
            if budget < 200 {
                break;
            }
        }
        if let Some(m) = found {
            break m;
        }
        // それでも入らないのは会話が長いから。古いやり取りから落とす（最後の質問は残す）
        if hist.len() <= 1 {
            bail!("質問が長すぎて入りきりません");
        }
        let drop = if hist[0].role == "user" && hist[1].role == "assistant" { 2 } else { 1 };
        hist.drain(..drop.min(hist.len() - 1));
    };
    g.run(&messages, ASK_MAX_TOKENS, 0.3, on_text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::fake::FakeChat;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    fn pl(ms: u64, text: &str) -> PromptLine {
        PromptLine { start_ms: ms, who: "相手".into(), text: text.into() }
    }

    #[test]
    fn 会話は往復できて_壊れていれば空() {
        let h = vec![ChatMessage::user("誰が話した？"), ChatMessage::assistant("山田さんです [01:05]")];
        assert_eq!(history_from_json(&history_to_json(&h)), h);
        assert!(history_from_json("{壊れ").is_empty());
        assert!(history_from_json("").is_empty());
        // system など想定外の役割は読まない
        let j = r#"[{"role":"system","content":"x"},{"role":"user","content":"q"}]"#;
        assert_eq!(history_from_json(j), vec![ChatMessage::user("q")]);
        // BOM 付きも読める
        assert_eq!(history_from_json(&format!("\u{feff}{}", history_to_json(&h))).len(), 2);
    }

    #[test]
    fn ask_json_はフォルダに保存して消せる() {
        let dir = std::env::temp_dir().join(format!("notate-ask-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(read_history(&dir).is_empty());
        let h = vec![ChatMessage::user("q"), ChatMessage::assistant("a")];
        write_history(&dir, &h).unwrap();
        assert_eq!(read_history(&dir), h);
        assert!(std::fs::read_to_string(dir.join(FILE)).unwrap().contains("\"role\""));
        assert!(!dir.join("ask.json.tmp").exists());
        // 空を書くと消える
        write_history(&dir, &[]).unwrap();
        assert!(!dir.join(FILE).exists());
        clear_history(&dir).unwrap(); // 無くてもエラーにしない
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn long_lines() -> Vec<PromptLine> {
        let mut v: Vec<PromptLine> = (0..300).map(|i| pl(i * 10_000, "今日はいい天気ですねという雑談をしています。")).collect();
        v[150] = pl(1_500_000, "ブータンの首都ティンプーでは地方の言語を調査しました。");
        v
    }

    #[test]
    fn 関係しそうな部分は質問の語を含む窓を選ぶ() {
        let lines = long_lines();
        let s = select_relevant(&lines, "ティンプーでは何を調査した？", 1500, 600);
        assert!(s.contains("[25:00] 相手: ブータンの首都ティンプー"), "{s}");
        assert!(s.contains('…'));
        assert!(s.chars().count() <= 1500 + 600);
        // 時刻順
        let times: Vec<&str> = s.lines().filter(|l| l.starts_with('[')).collect();
        let mut sorted = times.clone();
        sorted.sort();
        assert_eq!(times, sorted);
    }

    #[test]
    fn 一致が無ければ先頭から選ぶ() {
        let lines = long_lines();
        let s = select_relevant(&lines, "zzzz", 800, 600);
        assert!(s.starts_with("[00:00]"));
    }

    #[test]
    fn 短い本文はそのまま渡して答える() {
        let lines: Vec<_> = (0..5).map(|i| pl(i * 1000, "あ")).collect();
        let mut chat = FakeChat::new(50_000, |_| "答え [00:02]".to_string());
        let mut g = Gen { chat: &mut chat, abort: Arc::new(AtomicBool::new(false)) };
        let mut streamed = String::new();
        let out = run_ask(&mut g, &lines, None, &[ChatMessage::user("何？")], &mut |t| streamed = t.to_string()).unwrap();
        assert_eq!(out, "答え [00:02]");
        assert_eq!(streamed, "答え [00:02]");
        let c = &chat.calls[0];
        assert_eq!(c.len(), 2);
        assert!(c[0].content.contains("[00:04] 相手: あ"));
        assert!(!c[0].content.contains("一部だけを渡します"));
    }

    #[test]
    fn 添付資料は質問の指示に入る_長い本文でも残る() {
        let refs = "■ 出典: レジュメ.pdf
配布資料の文章";
        let lines: Vec<_> = (0..5).map(|i| pl(i * 1000, "あ")).collect();
        let mut chat = FakeChat::new(50_000, |_| "ok".to_string());
        let mut g = Gen { chat: &mut chat, abort: Arc::new(AtomicBool::new(false)) };
        run_ask_with_refs(&mut g, &lines, None, refs, &[ChatMessage::user("何？")], &mut |_| {}).unwrap();
        let sys = &chat.calls[0][0].content;
        assert!(sys.contains("■ 出典: レジュメ.pdf
配布資料の文章"));
        assert!(sys.ends_with("[00:04] 相手: あ"));
        // 長い本文（一部だけ渡す）でも資料は残り、全体は文脈に収まる
        let lines = long_lines();
        let mut chat = FakeChat::new(4000, |_| "ok".to_string());
        let mut g = Gen { chat: &mut chat, abort: Arc::new(AtomicBool::new(false)) };
        run_ask_with_refs(&mut g, &lines, Some("要約です"), refs, &[ChatMessage::user("ティンプーでは何を調査した？")], &mut |_| {}).unwrap();
        let sys = &chat.calls[0][0].content;
        assert!(sys.contains("一部だけを渡します") && sys.contains("レジュメ.pdf"));
        let toks: usize = chat.calls[0].iter().map(|x| x.content.chars().count() + 4).sum::<usize>() + 8;
        assert!(toks <= 4000 - 1200, "{toks}");
    }

    #[test]
    fn 長い本文は関係する部分と要約だけを渡す() {
        let lines = long_lines();
        let mut chat = FakeChat::new(4000, |_| "ok".to_string());
        let mut g = Gen { chat: &mut chat, abort: Arc::new(AtomicBool::new(false)) };
        run_ask(&mut g, &lines, Some("要約です"), &[ChatMessage::user("ティンプーでは何を調査した？")], &mut |_| {}).unwrap();
        let sys = &chat.calls[0][0].content;
        assert!(sys.contains("一部だけを渡します"));
        assert!(sys.contains("要約です"));
        assert!(sys.contains("ティンプー"));
        let toks: usize = chat.calls[0].iter().map(|x| x.content.chars().count() + 4).sum::<usize>() + 8;
        assert!(toks <= 4000 - 1200, "{toks}");
    }

    #[test]
    fn 会話が長いときは古いやり取りから落とし_最後の質問は残す() {
        let lines: Vec<_> = (0..3).map(|i| pl(i * 1000, "あ")).collect();
        let mut chat = FakeChat::new(2000, |_| "ok".to_string());
        let mut g = Gen { chat: &mut chat, abort: Arc::new(AtomicBool::new(false)) };
        let big = "い".repeat(500);
        let hist = vec![
            ChatMessage::user(big.clone()),
            ChatMessage::assistant(big.clone()),
            ChatMessage::user(big.clone()),
            ChatMessage::assistant(big),
            ChatMessage::user("最後の質問"),
        ];
        run_ask(&mut g, &lines, None, &hist, &mut |_| {}).unwrap();
        let c = &chat.calls[0];
        assert!(c.len() < 6);
        assert_eq!(c.last().unwrap().content, "最後の質問");
        assert_eq!(c[1].role, "user"); // 落とすのは質問と答えの組
    }

    #[test]
    fn 質問が無ければエラー() {
        let mut chat = FakeChat::new(2000, |_| "ok".to_string());
        let mut g = Gen { chat: &mut chat, abort: Arc::new(AtomicBool::new(false)) };
        assert!(run_ask(&mut g, &[], None, &[], &mut |_| {}).is_err());
        assert!(run_ask(&mut g, &[], None, &[ChatMessage::assistant("x")], &mut |_| {}).is_err());
    }
}
