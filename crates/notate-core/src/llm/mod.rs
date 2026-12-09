//! 言語モデル（要約・質問・用語集）。モデルの実体（CrispASR の chat API）は notate-asr にあり、
//! ここは `Chat` / `ChatLoader` を通して使うので、モデルが無くてもテストできる。
//!
//! 構成: 部品の形と思考の除去（このファイル）、指示文（`prompts`）、長い本文の区切りと要約（`summary`）、
//! 質問と会話の保存（`ask`）、用語集（`glossary`）、根拠の時刻の解析（`refs`）。

pub mod ask;
pub mod folder;
pub mod glossary;
pub mod prompts;
pub mod refs;
pub mod summary;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// 会話の 1 メッセージ。role は system / user / assistant。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

impl ChatMessage {
    pub fn system(s: impl Into<String>) -> Self {
        ChatMessage { role: "system".into(), content: s.into() }
    }
    pub fn user(s: impl Into<String>) -> Self {
        ChatMessage { role: "user".into(), content: s.into() }
    }
    pub fn assistant(s: impl Into<String>) -> Self {
        ChatMessage { role: "assistant".into(), content: s.into() }
    }
}

/// 開いた言語モデル 1 つ。同時に使うのは 1 つの呼び出しだけ。
pub trait Chat: Send {
    /// 文脈の長さ（トークン）
    fn n_ctx(&self) -> usize;
    /// チャットテンプレートを当てたあとのトークン数
    fn count_tokens(&mut self, messages: &[ChatMessage]) -> Result<usize>;
    /// 生成する。生成された断片を `on_token` に渡す。最後まで終えたら true、中止されたら false（途中までは渡し済み）。
    fn generate(&mut self, messages: &[ChatMessage], max_tokens: u32, temperature: f32, on_token: &mut dyn FnMut(&str)) -> Result<bool>;
}

/// モデルのファイルから `Chat` を作る。`abort` が true になると、生成が途中で止まる。
pub trait ChatLoader: Send + Sync {
    fn load(&self, model_path: &str, threads: u32, n_ctx: u32, abort: Arc<AtomicBool>) -> Result<Box<dyn Chat>>;
}

/// ユーザーが中止した（エラーとして運ばれ、`is_cancelled` で見分ける）
#[derive(Debug)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("中止しました")
    }
}

impl std::error::Error for Cancelled {}

pub fn is_cancelled(e: &anyhow::Error) -> bool {
    e.downcast_ref::<Cancelled>().is_some()
}

/// 1 回の生成の入れ物。中止の旗と、途中経過を渡す先を持つ。
pub struct Gen<'a> {
    pub chat: &'a mut dyn Chat,
    pub abort: Arc<AtomicBool>,
}

impl<'a> Gen<'a> {
    pub fn cancelled(&self) -> bool {
        self.abort.load(Ordering::Relaxed)
    }

    pub fn check(&self) -> Result<()> {
        if self.cancelled() {
            Err(Cancelled.into())
        } else {
            Ok(())
        }
    }

    pub fn count(&mut self, m: &[ChatMessage]) -> Result<usize> {
        self.chat.count_tokens(m)
    }

    /// 生成して、思考部分を除いた全文を返す。`on_text` には「ここまでの全文」（思考を除いたもの）を渡す。
    /// 中止されていたら `Cancelled`。
    pub fn run(&mut self, messages: &[ChatMessage], max_tokens: u32, temperature: f32, on_text: &mut dyn FnMut(&str)) -> Result<String> {
        self.check()?;
        let mut raw = String::new();
        let mut last = String::new();
        let done = self.chat.generate(messages, max_tokens, temperature, &mut |chunk| {
            raw.push_str(chunk);
            let shown = strip_think(&raw, true);
            if shown != last {
                last = shown;
                on_text(&last);
            }
        })?;
        if !done || self.cancelled() {
            return Err(Cancelled.into());
        }
        Ok(strip_think(&raw, false).trim().to_string())
    }
}

const OPEN: &str = "<think>";
const CLOSE: &str = "</think>";

/// Qwen3.5 などの思考ブロック（`<think>`…`</think>`）を出力から取り除く。
/// 主な対策は CrispASR 側（チャットテンプレートに enable_thinking の分岐があれば、冒頭に空の思考ブロックを
/// 最初から入れて思考を切る）。これはその保険で、モデルが思考を出しても、結果にも流れる表示にも出さない。
/// `streaming` が true のときは、閉じていない思考と、タグの書きかけ（`<thi` など）も隠す。
pub fn strip_think(raw: &str, streaming: bool) -> String {
    let mut s = String::with_capacity(raw.len());
    let mut rest = raw;
    // 閉じた `<think>…</think>` を除く
    while let Some(a) = rest.find(OPEN) {
        match rest[a..].find(CLOSE) {
            Some(b) => {
                s.push_str(&rest[..a]);
                rest = &rest[a + b + CLOSE.len()..];
            }
            None => break,
        }
    }
    s.push_str(rest);
    // テンプレートが `<think>\n` まで入れていると、出力には閉じタグだけが現れる。閉じタグまでを捨てる
    if let Some(i) = s.find(CLOSE) {
        s = s[i + CLOSE.len()..].to_string();
    }
    // 閉じていない思考は、そこから先をすべて隠す
    if let Some(i) = s.find(OPEN) {
        s.truncate(i);
    }
    if streaming {
        s = drop_partial_tag(s);
    }
    s.trim_start().to_string()
}

/// 末尾が `<think>` / `</think>` の書きかけなら、その分を落とす
fn drop_partial_tag(mut s: String) -> String {
    let max = (CLOSE.len() - 1).min(s.len());
    for len in (1..=max).rev() {
        if !s.is_char_boundary(s.len() - len) {
            continue;
        }
        let tail = &s[s.len() - len..];
        if OPEN.starts_with(tail) || CLOSE.starts_with(tail) {
            s.truncate(s.len() - len);
            break;
        }
    }
    s
}

#[cfg(test)]
pub(crate) mod fake {
    use super::*;

    /// 渡されたメッセージから決まった文字列を作る偽のモデル。1 文字を 1 トークンと数える。
    pub struct FakeChat {
        pub n_ctx: usize,
        pub reply: Box<dyn FnMut(&[ChatMessage]) -> String + Send>,
        pub calls: Vec<Vec<ChatMessage>>,
        pub abort: Arc<AtomicBool>,
    }

    impl FakeChat {
        pub fn new(n_ctx: usize, reply: impl FnMut(&[ChatMessage]) -> String + Send + 'static) -> Self {
            FakeChat { n_ctx, reply: Box::new(reply), calls: Vec::new(), abort: Arc::new(AtomicBool::new(false)) }
        }
    }

    impl Chat for FakeChat {
        fn n_ctx(&self) -> usize {
            self.n_ctx
        }
        fn count_tokens(&mut self, m: &[ChatMessage]) -> Result<usize> {
            Ok(m.iter().map(|x| x.content.chars().count() + 4).sum::<usize>() + 8)
        }
        fn generate(&mut self, m: &[ChatMessage], _max: u32, _t: f32, on_token: &mut dyn FnMut(&str)) -> Result<bool> {
            self.calls.push(m.to_vec());
            let out = (self.reply)(m);
            for c in out.chars() {
                if self.abort.load(Ordering::Relaxed) {
                    return Ok(false);
                }
                on_token(&c.to_string());
            }
            Ok(true)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 思考の除去_閉じた思考() {
        assert_eq!(strip_think("<think>考え中\n</think>\n\n答えです", false), "答えです");
        assert_eq!(strip_think("前<think>a</think>中<think>b</think>後", false), "前中後");
    }

    #[test]
    fn 思考の除去_閉じタグだけが来る場合() {
        assert_eq!(strip_think("考えた結果\n</think>\n\n答え", false), "答え");
    }

    #[test]
    fn 思考の除去_閉じていない思考は以降すべて隠す() {
        assert_eq!(strip_think("答え<think>まだ考え中", false), "答え");
        assert_eq!(strip_think("<think>", true), "");
    }

    #[test]
    fn 思考の除去_書きかけのタグは流し表示で隠す() {
        assert_eq!(strip_think("答え<thi", true), "答え");
        assert_eq!(strip_think("答え</thin", true), "答え");
        assert_eq!(strip_think("答え<", true), "答え");
        // 流し表示でなければそのまま
        assert_eq!(strip_think("答え<thi", false), "答え<thi");
        // タグと関係のない末尾は落とさない
        assert_eq!(strip_think("a < b", true), "a < b");
        assert_eq!(strip_think("日本語です", true), "日本語です");
    }

    #[test]
    fn 生成は流れた全文を思考抜きで返す() {
        let mut chat = fake::FakeChat::new(1000, |_| "<think>x</think>こんにちは".to_string());
        let mut g = Gen { chat: &mut chat, abort: Arc::new(AtomicBool::new(false)) };
        let mut seen = Vec::new();
        let out = g.run(&[ChatMessage::user("hi")], 10, 0.3, &mut |t| seen.push(t.to_string())).unwrap();
        assert_eq!(out, "こんにちは");
        assert_eq!(seen.last().unwrap(), "こんにちは");
        assert!(!seen.iter().any(|s| s.contains("think") || s.contains("<")));
    }

    #[test]
    fn 中止は_cancelled_で見分けられる() {
        let mut chat = fake::FakeChat::new(1000, |_| "abc".to_string());
        let abort = Arc::new(AtomicBool::new(true));
        let mut g = Gen { chat: &mut chat, abort };
        let e = g.run(&[ChatMessage::user("hi")], 10, 0.3, &mut |_| {}).unwrap_err();
        assert!(is_cancelled(&e));
    }
}
