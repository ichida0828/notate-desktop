//! 用語集。AI が本文から専門用語と短い説明を抜き出し、録音フォルダの `glossary.md` に保存する。
//! スマホ版の `Glossary.kt` は人が付ける「正しい表記と誤認識」の一覧で、これは別物（本文から AI が作る説明つきの一覧）。

use super::prompts::{self, PromptLine};
use super::summary::{chars_for_budget, chunk_lines, Reporter, MAX_OUTPUT_TOKENS, SAFETY_TOKENS};
use super::Gen;
use crate::library;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

pub const FILE: &str = "glossary.md";
/// 1 回の抜き出しで頼む個数
const PER_PART: usize = 15;
/// 最終的に残す個数
pub const MAX_TERMS: usize = 40;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Term {
    pub term: String,
    pub desc: String,
}

/// モデルの出力（1 行 1 項目）から用語を取り出す。箇条書きの記号・番号・強調の `**` は除く。
/// 区切りは最初の「:」「：」「｜」「|」。説明の無い行は捨てる。
pub fn parse_terms(text: &str) -> Vec<Term> {
    let mut out = Vec::new();
    for raw in text.lines() {
        let mut l = raw.trim();
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        // 箇条書き・番号
        l = l.trim_start_matches(|c: char| matches!(c, '-' | '*' | '・' | '•' | '●' | '○' | ' '));
        let digits = l.chars().take_while(|c| c.is_ascii_digit()).count();
        if digits > 0 {
            let rest = &l[digits..];
            if let Some(r) = rest.strip_prefix('.').or_else(|| rest.strip_prefix('．')).or_else(|| rest.strip_prefix(')')).or_else(|| rest.strip_prefix('）')) {
                l = r.trim_start();
            }
        }
        let cleaned = l.replace("**", "");
        let Some(i) = cleaned.find(|c: char| matches!(c, ':' | '：' | '｜' | '|')) else { continue };
        let term = cleaned[..i].trim().trim_matches(|c: char| matches!(c, '「' | '」' | '『' | '』' | '`')).trim();
        let desc = cleaned[i..].trim_start_matches(|c: char| matches!(c, ':' | '：' | '｜' | '|')).trim();
        if term.is_empty() || desc.is_empty() || term.chars().count() > 40 {
            continue;
        }
        out.push(Term { term: term.to_string(), desc: desc.to_string() });
    }
    out
}

/// 部分ごとの結果をまとめる。同じ用語（大文字小文字・空白を無視）は最初の説明を採り、
/// 本文での出現回数が多い順（同数なら先に出た順）に `max` 個まで残す。
pub fn merge_terms(parts: Vec<Vec<Term>>, body: &str, max: usize) -> Vec<Term> {
    let norm = |s: &str| s.split_whitespace().collect::<String>().to_lowercase();
    let mut seen = std::collections::HashSet::new();
    let mut all: Vec<Term> = Vec::new();
    for t in parts.into_iter().flatten() {
        if seen.insert(norm(&t.term)) {
            all.push(t);
        }
    }
    let hay = body.to_lowercase();
    let mut scored: Vec<(usize, usize, Term)> = all
        .into_iter()
        .enumerate()
        .map(|(i, t)| {
            let needle = t.term.to_lowercase();
            let n = if needle.is_empty() { 0 } else { hay.matches(&needle).count() };
            (n, i, t)
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    scored.truncate(max);
    scored.into_iter().map(|x| x.2).collect()
}

pub fn format_md(terms: &[Term]) -> String {
    let mut s = String::from("# 用語集\n\n");
    for t in terms {
        s.push_str(&format!("- **{}**: {}\n", t.term, t.desc.replace('\n', " ")));
    }
    s
}

pub fn read_glossary(dir: &Path) -> Option<Vec<Term>> {
    let s = std::fs::read_to_string(dir.join(FILE)).ok()?;
    let v = parse_terms(s.trim_start_matches('\u{feff}'));
    if v.is_empty() {
        None
    } else {
        Some(v)
    }
}

pub fn write_glossary(dir: &Path, terms: &[Term]) -> Result<()> {
    let tmp = dir.join("glossary.md.tmp");
    std::fs::write(&tmp, format_md(terms)).with_context(|| format!("{} に書けません", tmp.display()))?;
    std::fs::rename(&tmp, dir.join(FILE)).context("用語集を保存できませんでした")?;
    Ok(())
}

/// 本文から用語を抜き出す。長いときは区切って部分ごとに抜き出してからまとめる。
pub fn run_glossary(g: &mut Gen, lines: &[PromptLine], duration_ms: u64, rep: &mut Reporter) -> Result<Vec<Term>> {
    let n_ctx = g.chat.n_ctx();
    let lim = n_ctx.saturating_sub(MAX_OUTPUT_TOKENS as usize + SAFETY_TOKENS);
    let body = prompts::render_lines(lines);
    (rep.status)("用語を抜き出しています…");
    let full = g.count(&prompts::glossary_messages(&body, MAX_TERMS))?;
    let mut parts = Vec::new();
    if full <= lim {
        let out = g.run(&prompts::glossary_messages(&body, MAX_TERMS), MAX_OUTPUT_TOKENS, 0.3, &mut |t| (rep.stream)(t))?;
        parts.push(parse_terms(&out));
    } else {
        let empty = g.count(&prompts::glossary_messages("", PER_PART))?;
        let body_tokens = full.saturating_sub(empty).max(1);
        let mut chars = chars_for_budget(lim.saturating_sub(empty), body_tokens, body.chars().count());
        let mut chunks = chunk_lines(lines, chars, duration_ms);
        for _ in 0..4 {
            let mut too_big = false;
            for c in &chunks {
                if g.count(&prompts::glossary_messages(&c.text, PER_PART))? > lim {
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
        for (i, c) in chunks.iter().enumerate() {
            (rep.status)(&format!("部分 {} / {}（{}）から用語を抜き出しています…", i + 1, total, prompts::range_label(c.start_ms, c.end_ms)));
            let out = g.run(&prompts::glossary_messages(&c.text, PER_PART), MAX_OUTPUT_TOKENS, 0.3, &mut |t| (rep.stream)(t))?;
            parts.push(parse_terms(&out));
        }
    }
    let terms = merge_terms(parts, &body, MAX_TERMS);
    if terms.is_empty() {
        bail!("用語を抜き出せませんでした。もう一度お試しください");
    }
    Ok(terms)
}

pub fn glossarize_recording(g: &mut Gen, dir: &Path, rep: &mut Reporter) -> Result<Vec<Term>> {
    let meta = library::load_meta(dir)?;
    let lines = prompts::prompt_lines(&meta);
    if lines.is_empty() {
        bail!("文字起こしがありません");
    }
    let terms = run_glossary(g, &lines, meta.duration_ms, rep)?;
    write_glossary(dir, &terms)?;
    Ok(terms)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::fake::FakeChat;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    fn t(a: &str, b: &str) -> Term {
        Term { term: a.into(), desc: b.into() }
    }

    #[test]
    fn 出力から用語を取り出す() {
        let out = "了解しました。\n\
- **ギルギット**: パキスタン北部の地名。\n\
2. カラコルム：山脈の名前\n\
* 「フンザ」｜谷の名前\n\
説明のない行\n\
## 見出し\n\
・TCP: 通信の規約";
        let v = parse_terms(out);
        assert_eq!(
            v,
            vec![t("ギルギット", "パキスタン北部の地名。"), t("カラコルム", "山脈の名前"), t("フンザ", "谷の名前"), t("TCP", "通信の規約")]
        );
        // 「了解しました。」は区切りが無いので捨てる。説明に「:」が含まれても最初で切る
        assert_eq!(parse_terms("A: 比率 1:2 のこと"), vec![t("A", "比率 1:2 のこと")]);
    }

    #[test]
    fn まとめは重複を除き_出現が多い順() {
        let body = "ギルギット ギルギット ギルギット フンザ フンザ カラコルム";
        let parts = vec![vec![t("カラコルム", "山脈"), t("フンザ", "谷")], vec![t("ギルギット", "地名"), t("フンザ", "別の説明"), t("本文にない語", "x")]];
        let m = merge_terms(parts, body, 3);
        assert_eq!(m.iter().map(|x| x.term.as_str()).collect::<Vec<_>>(), ["ギルギット", "フンザ", "カラコルム"]);
        assert_eq!(m[1].desc, "谷"); // 最初の説明を採る
    }

    #[test]
    fn 保存した用語集は読み戻せる() {
        let terms = vec![t("A", "説明 A"), t("B", "説明 B")];
        assert_eq!(parse_terms(&format_md(&terms)), terms);
        let dir = std::env::temp_dir().join(format!("notate-gl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(read_glossary(&dir).is_none());
        write_glossary(&dir, &terms).unwrap();
        assert_eq!(read_glossary(&dir).unwrap(), terms);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn モデルの出力から用語集ができる() {
        let mut chat = FakeChat::new(100_000, |_| "ギルギット: 地名\nフンザ: 谷".to_string());
        let mut g = Gen { chat: &mut chat, abort: Arc::new(AtomicBool::new(false)) };
        let lines = vec![PromptLine { start_ms: 0, who: "自分".into(), text: "ギルギットとフンザ".into() }];
        let (mut a, mut b) = (|_: &str| {}, |_: &str| {});
        let mut rep = Reporter { status: &mut a, stream: &mut b };
        let v = run_glossary(&mut g, &lines, 1000, &mut rep).unwrap();
        assert_eq!(v.len(), 2);
        // 何も取れなければエラー
        let mut chat = FakeChat::new(100_000, |_| "取れません".to_string());
        let mut g = Gen { chat: &mut chat, abort: Arc::new(AtomicBool::new(false)) };
        let (mut a, mut b) = (|_: &str| {}, |_: &str| {});
        let mut rep = Reporter { status: &mut a, stream: &mut b };
        assert!(run_glossary(&mut g, &lines, 1000, &mut rep).is_err());
    }
}
