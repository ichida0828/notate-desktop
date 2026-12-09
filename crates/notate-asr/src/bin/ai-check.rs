//! 実際の言語モデル・話者の区別モデルで、要約・質問・用語集・話者の区別を 1 回ずつ走らせる確認用ツール。
//! 録音フォルダや入力ファイルは読むだけで、何も書き換えない（結果は標準出力と `--out` のファイルにだけ出す）。
//!
//! 使い方:
//!   ai-check llm --text <本文.txt> --duration <秒> --model <gguf> [--threads 6] [--ctx 16384] [--ask 質問] [--glossary] [--out 出力.md]
//!     本文.txt は句点で区切り、文字数に比例した時刻（[mm:ss]）を付けて行にする（時刻は目安で、実際の発話時刻ではない）。
//!   ai-check llm --rec <録音フォルダ> --model <gguf> ...   （meta.json の行をそのまま使う）
//!   ai-check diarize --rec <録音フォルダ> [--speakers N] [--threads 6]

use notate_asr::chat::CrispChatLoader;
use notate_asr::diar::CrispDiarizer;
use notate_core::diarize::{self, DiarProgress};
use notate_core::download;
use notate_core::library;
use notate_core::llm::ask::run_ask;
use notate_core::llm::glossary::run_glossary;
use notate_core::llm::prompts::{prompt_lines, PromptLine};
use notate_core::llm::refs::split_pieces;
use notate_core::llm::summary::{run_summary, Reporter};
use notate_core::llm::{ChatLoader, ChatMessage, Gen};
use notate_core::transcript::format_timestamp;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Instant;

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1).cloned())
}

fn head(s: &str, n: usize) -> String {
    let t: String = s.chars().take(n).collect();
    if s.chars().count() > n {
        format!("{t}…")
    } else {
        t
    }
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(|s| s.as_str()) {
        Some("llm") => llm(&args),
        Some("diarize") => diar(&args),
        _ => {
            eprintln!("使い方: ai-check llm|diarize ... （ファイル先頭の説明を参照）");
            std::process::exit(2);
        }
    }
}

fn lines_from_text(path: &str, duration_s: f64) -> anyhow::Result<Vec<PromptLine>> {
    let raw = std::fs::read_to_string(path)?;
    let raw = raw.trim_start_matches('\u{feff}');
    let mut sentences: Vec<String> = Vec::new();
    let mut cur = String::new();
    for c in raw.chars().filter(|c| *c != '\n' && *c != '\r') {
        cur.push(c);
        if c == '。' && cur.chars().count() >= 20 {
            sentences.push(std::mem::take(&mut cur));
        }
    }
    if !cur.trim().is_empty() {
        sentences.push(cur);
    }
    let total: usize = sentences.iter().map(|s| s.chars().count()).sum();
    let mut acc = 0usize;
    Ok(sentences
        .into_iter()
        .map(|s| {
            let ms = (acc as f64 / total as f64 * duration_s * 1000.0) as u64;
            acc += s.chars().count();
            PromptLine { start_ms: ms, who: "自分".into(), text: s }
        })
        .collect())
}

fn llm(args: &[String]) -> anyhow::Result<()> {
    let model = arg(args, "--model").ok_or_else(|| anyhow::anyhow!("--model が要ります"))?;
    let threads: u32 = arg(args, "--threads").and_then(|s| s.parse().ok()).unwrap_or(6);
    let ctx: u32 = arg(args, "--ctx").and_then(|s| s.parse().ok()).unwrap_or(16384);
    let (lines, duration_ms, meta) = if let Some(rec) = arg(args, "--rec") {
        let meta = library::load_meta(std::path::Path::new(&rec))?;
        (prompt_lines(&meta), meta.duration_ms, Some(meta))
    } else {
        let text = arg(args, "--text").ok_or_else(|| anyhow::anyhow!("--text か --rec が要ります"))?;
        let dur: f64 = arg(args, "--duration").and_then(|s| s.parse().ok()).unwrap_or(1800.0);
        (lines_from_text(&text, dur)?, (dur * 1000.0) as u64, None)
    };
    let chars: usize = lines.iter().map(|l| l.text.chars().count()).sum();
    println!("本文: {} 行・{} 文字、録音の長さ {}", lines.len(), chars, format_timestamp(duration_ms));
    println!("モデル: {model}（スレッド {threads}、文脈 {ctx}）");

    let abort = Arc::new(AtomicBool::new(false));
    let t0 = Instant::now();
    let mut chat = CrispChatLoader.load(&model, threads, ctx, abort.clone())?;
    println!("読み込み: {:.1} 秒、n_ctx={}", t0.elapsed().as_secs_f64(), chat.n_ctx());
    let mut g = Gen { chat: &mut *chat, abort };
    let mut report = String::new();

    // 要約
    let t = Instant::now();
    let mut statuses = Vec::new();
    let summary = {
        let (mut st, mut sm) = (|s: &str| statuses.push(s.to_string()), |_: &str| {});
        let mut rep = Reporter { status: &mut st, stream: &mut sm };
        run_summary(&mut g, &lines, duration_ms, &mut rep)?
    };
    let secs = t.elapsed().as_secs_f64();
    println!("\n== 要約（{secs:.1} 秒、{} 文字、状況の更新 {} 回）==\n{}", summary.chars().count(), statuses.len(), head(&summary, 1800));
    report.push_str(&format!("# 要約（{secs:.1} 秒）\n\n{summary}\n\n"));
    // 根拠の時刻の検証
    let fake_meta;
    let m = match &meta {
        Some(m) => m,
        None => {
            fake_meta = fake_meta_from(&lines, duration_ms);
            &fake_meta
        }
    };
    let pieces = split_pieces(&summary, m);
    let refs: Vec<_> = pieces.iter().filter(|p| p.ms.is_some()).collect();
    let ok = refs.iter().filter(|p| p.line.is_some()).count();
    println!("根拠の時刻: {} 個のうち本文の行に対応 {} 個、対応なし {} 個", refs.len(), ok, refs.len() - ok);
    // 思考が混ざっていないか
    println!("思考タグの混入: {}", if summary.contains("<think") || summary.contains("</think") { "あり" } else { "なし" });

    // 質問
    let q = arg(args, "--ask").unwrap_or_else(|| "この録音では誰が何を話していましたか。主な話題を 3 つ挙げてください。".into());
    let t = Instant::now();
    let mut first_token: Option<f64> = None;
    let mut streamed = 0usize;
    let hist = vec![ChatMessage::user(q.clone())];
    let ans = run_ask(&mut g, &lines, Some(&summary), &hist, &mut |s| {
        if first_token.is_none() {
            first_token = Some(t.elapsed().as_secs_f64());
        }
        streamed += 1;
        let _ = s;
    })?;
    let secs = t.elapsed().as_secs_f64();
    println!(
        "\n== 質問「{q}」（{secs:.1} 秒、最初の文字まで {:.1} 秒、流れた更新 {streamed} 回）==\n{}",
        first_token.unwrap_or(0.0),
        head(&ans, 1200)
    );
    let aref: Vec<_> = split_pieces(&ans, m).into_iter().filter(|p| p.ms.is_some()).collect();
    println!("答えの根拠の時刻: {} 個のうち対応 {} 個", aref.len(), aref.iter().filter(|p| p.line.is_some()).count());
    report.push_str(&format!("# 質問: {q}（{secs:.1} 秒）\n\n{ans}\n\n"));

    if args.iter().any(|a| a == "--glossary") {
        let t = Instant::now();
        let terms = {
            let (mut st, mut sm) = (|_: &str| {}, |_: &str| {});
            let mut rep = Reporter { status: &mut st, stream: &mut sm };
            run_glossary(&mut g, &lines, duration_ms, &mut rep)?
        };
        let secs = t.elapsed().as_secs_f64();
        let md = notate_core::llm::glossary::format_md(&terms);
        println!("\n== 用語集（{secs:.1} 秒、{} 語）==\n{}", terms.len(), head(&md, 800));
        report.push_str(&format!("# 用語集（{secs:.1} 秒）\n\n{md}\n"));
    }
    if let Some(out) = arg(args, "--out") {
        std::fs::write(&out, report)?;
        println!("\n全文: {out}");
    }
    Ok(())
}

fn fake_meta_from(lines: &[PromptLine], duration_ms: u64) -> notate_core::transcript::RecordingMeta {
    use notate_core::transcript::{Line, RecordingMeta, Speaker};
    RecordingMeta {
        version: 1,
        title: String::new(),
        id: "check".into(),
        started_at: "2026-12-09 00:00:00".into(),
        duration_ms,
        model: "2b".into(),
        refine: "done".into(),
        stars_ms: vec![],
        other_names: vec![],
        lines: lines
            .iter()
            .map(|l| Line { start_ms: l.start_ms, end_ms: l.start_ms + 5000, speaker: Speaker::Me, text: l.text.clone(), star: false, edited: false, other_no: None })
            .collect(),
    }
}

fn diar(args: &[String]) -> anyhow::Result<()> {
    let rec = arg(args, "--rec").ok_or_else(|| anyhow::anyhow!("--rec が要ります"))?;
    let threads: u32 = arg(args, "--threads").and_then(|s| s.parse().ok()).unwrap_or(6);
    let speakers: u32 = arg(args, "--speakers").and_then(|s| s.parse().ok()).unwrap_or(0);
    let dir = std::path::Path::new(&rec);
    let mut meta = library::load_meta(dir)?;
    let models = std::path::PathBuf::from(arg(args, "--models").unwrap_or_else(|| format!("{}\\app.notate.desktop\\diar", std::env::var("APPDATA").unwrap_or_default())));
    println!("モデルの置き場所: {}（揃っている: {}）", models.display(), download::diar_models_ready(&models));
    let idx = diarize::other_line_indices(&meta);
    let spans = diarize::spans_of(&meta, &idx);
    println!("相手の行: {} 行、録音 {}", idx.len(), format_timestamp(meta.duration_ms));
    let t0 = Instant::now();
    let mut d = CrispDiarizer::open(
        &download::model_path(&models, &download::SEGMENTATION).display().to_string(),
        &download::model_path(&models, &download::EMBEDDER).display().to_string(),
        threads,
    )?;
    println!("モデル読み込み: {:.1} 秒（声の特徴 {} 次元）", t0.elapsed().as_secs_f64(), notate_core::diarize::Diarizer::embedding_dim(&d));
    let cancel = AtomicBool::new(false);
    let t = Instant::now();
    let out = {
        let mut prog = DiarProgress { status: &mut |s| println!("  {s}"), percent: &mut |_| {} };
        diarize::run_diarize(&mut d, &dir.join("system.wav"), &spans, speakers, &cancel, &mut prog)?
    };
    println!(
        "結果: 相手 {} 人、発話 {} 件のうち {} 件で声を比較、{:.1} 秒（区切り {:.1} 秒・声の特徴 {:.1} 秒）",
        out.count, out.turns, out.embedded, t.elapsed().as_secs_f64(), out.seg_secs, out.emb_secs
    );
    diarize::apply_outcome(&mut meta, &out.labels)?;
    for l in meta.lines.iter().filter(|l| !l.text.trim().is_empty()) {
        println!("[{}] {}: {}", format_timestamp(l.start_ms), meta.line_label(l), head(l.text.trim(), 40));
    }
    Ok(())
}
