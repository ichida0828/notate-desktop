//! 実際の言語モデル・話者の区別モデルで、要約・質問・用語集・話者の区別を 1 回ずつ走らせる確認用ツール。
//! 録音フォルダや入力ファイルは読むだけで、何も書き換えない（結果は標準出力と `--out` のファイルにだけ出す）。
//!
//! 使い方:
//!   ai-check llm --text <本文.txt> --duration <秒> --model <gguf> [--threads 6] [--ctx 16384] [--ask 質問] [--glossary] [--out 出力.md]
//!     本文.txt は句点で区切り、文字数に比例した時刻（[mm:ss]）を付けて行にする（時刻は目安で、実際の発話時刻ではない）。
//!   ai-check llm --rec <録音フォルダ> --model <gguf> ...   （meta.json の行をそのまま使う）
//!   ai-check diarize --rec <録音フォルダ> [--speakers N] [--threads 6]
//!   ai-check folder --text <本文.txt> [--duration 秒] [--rec <録音フォルダ>]... --model <gguf> [--ask 質問] [--out 出力.md]
//!     一時フォルダに「授業/」（本文.txt を前半・後半の 2 録音に分けたもの）と、--rec の録音の meta.json の写しを置き、
//!     そのフォルダに質問とまとめを 1 回ずつ走らせる（元のファイルは読むだけ）。

use notate_asr::chat::CrispChatLoader;
use notate_asr::diar::CrispDiarizer;
use notate_core::diarize::{self, DiarProgress};
use notate_core::download;
use notate_core::library;
use notate_core::llm::ask::run_ask;
use notate_core::llm::folder as fllm;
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
        Some("folder") => folder(&args),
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

/// 元の録音から複数の `--rec` を集める
fn args_all(args: &[String], name: &str) -> Vec<String> {
    args.iter().enumerate().filter(|(_, a)| *a == name).filter_map(|(i, _)| args.get(i + 1).cloned()).collect()
}

fn folder(args: &[String]) -> anyhow::Result<()> {
    use notate_core::folders;
    use notate_core::index;
    use notate_core::llm::summary::summarize_recording;
    use notate_core::transcript::{Line, RecordingMeta, Speaker};

    let model = arg(args, "--model").ok_or_else(|| anyhow::anyhow!("--model が要ります"))?;
    let threads: u32 = arg(args, "--threads").and_then(|s| s.parse().ok()).unwrap_or(6);
    let ctx: u32 = arg(args, "--ctx").and_then(|s| s.parse().ok()).unwrap_or(16384);
    let text = arg(args, "--text").ok_or_else(|| anyhow::anyhow!("--text が要ります"))?;
    let dur: f64 = arg(args, "--duration").and_then(|s| s.parse().ok()).unwrap_or(1800.0);

    // 一時フォルダに、テスト用のフォルダを作る
    let root = std::env::temp_dir().join(format!("notate-folder-check-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root)?;
    folders::create_folder(&root, "", "授業")?;
    let lines = lines_from_text(&text, dur)?;
    let half = lines.len() / 2;
    let mk = |title: &str, started: &str, ls: &[PromptLine], base: u64, last: u64| RecordingMeta {
        version: 1,
        title: title.into(),
        id: String::new(),
        started_at: started.into(),
        duration_ms: last.saturating_sub(base),
        model: "2b".into(),
        refine: "done".into(),
        stars_ms: vec![],
        other_names: vec![],
        lines: ls
            .iter()
            .map(|l| Line { start_ms: l.start_ms - base, end_ms: l.start_ms - base + 5000, speaker: Speaker::Other, text: l.text.clone(), star: false, edited: false, other_no: None })
            .collect(),
    };
    let base2 = lines[half].start_ms;
    let end_ms = (dur * 1000.0) as u64;
    let parts = [
        ("2026-12-01_1000", mk("講義 前半", "2026-12-01 10:00:00", &lines[..half], 0, base2)),
        ("2026-12-08_1000", mk("講義 後半", "2026-12-08 10:00:00", &lines[half..], base2, end_ms)),
    ];
    for (leaf, mut m) in parts {
        let id = format!("授業/{leaf}");
        m.id = id.clone();
        let dir = folders::rel_dir(&root, &id)?;
        std::fs::create_dir_all(&dir)?;
        library::save_meta(&dir, &m)?;
    }
    for (i, rec) in args_all(args, "--rec").iter().enumerate() {
        let mut m = library::load_meta(std::path::Path::new(rec))?; // 読むだけ
        let leaf = format!("2026-12-1{}_0900", i + 5);
        m.id = leaf.clone();
        m.started_at = format!("2026-12-1{} 09:00:00", i + 5);
        let dir = root.join(&leaf);
        std::fs::create_dir_all(&dir)?;
        library::save_meta(&dir, &m)?;
    }
    println!("テスト用フォルダ: {}", root.display());
    let mut report = String::new();

    // 索引
    let t = Instant::now();
    let (idx, st) = index::update_index(&root, "")?;
    println!("索引（1 回目）: 録音 {}・段落 {}・{:.3} 秒（作り直し {}・使い回し {}）", idx.recs.len(), idx.para_count(), t.elapsed().as_secs_f64(), st.rebuilt, st.reused);
    let t = Instant::now();
    let (_, st2) = index::update_index(&root, "")?;
    println!("索引（2 回目・変更なし）: {:.3} 秒（作り直し {}・使い回し {}）", t.elapsed().as_secs_f64(), st2.rebuilt, st2.reused);
    for r in &idx.recs {
        println!("  {} 「{}」 段落 {}", r.id, r.title, r.paras.len());
    }

    let abort = Arc::new(AtomicBool::new(false));
    let t0 = Instant::now();
    let mut chat = CrispChatLoader.load(&model, threads, ctx, abort.clone())?;
    println!("モデル読み込み: {:.1} 秒、n_ctx={}", t0.elapsed().as_secs_f64(), chat.n_ctx());
    let mut g = Gen { chat: &mut *chat, abort };

    // 質問
    let q = arg(args, "--ask").unwrap_or_else(|| "この講義の前半と後半で、それぞれ何を話していましたか。".into());
    let t = Instant::now();
    let mut first: Option<f64> = None;
    let hist = vec![ChatMessage::user(q.clone())];
    let ans = fllm::run_folder_ask(&mut g, &idx, &hist, &mut |_| {
        if first.is_none() {
            first = Some(t.elapsed().as_secs_f64());
        }
    })?;
    let secs = t.elapsed().as_secs_f64();
    println!(
        "\n== フォルダへの質問「{q}」（{secs:.1} 秒、最初の文字まで {:.1} 秒、渡した段落 {}・{} 文字、録音 {} 件）==\n{}",
        first.unwrap_or(0.0),
        ans.paras,
        ans.context_chars,
        ans.sources.len(),
        head(&ans.text, 1500)
    );
    let mut load = |id: &str| library::recording_dir(&root, id).ok().and_then(|d| library::load_meta(&d).ok());
    let pieces: Vec<_> = fllm::resolve_pieces(&ans.text, &ans.sources, &idx, &mut load).into_iter().flatten().filter(|p| p.ms.is_some()).collect();
    println!("答えの根拠: {} 個のうち録音と行に対応 {} 個", pieces.len(), pieces.iter().filter(|p| p.line.is_some()).count());
    for p in &pieces {
        println!("  {} -> {:?} 行 {:?}", p.text, p.rec, p.line);
    }
    println!("思考タグの混入: {}", if ans.text.contains("<think") || ans.text.contains("</think") { "あり" } else { "なし" });
    report.push_str(&format!("# 質問: {q}（{secs:.1} 秒）\n\n{}\n\n", ans.text));

    // まとめ: 各録音の要約を先に作る（時間も測る）
    let mut blocks = Vec::new();
    let tsum = Instant::now();
    for r in &idx.recs {
        let dir = library::recording_dir(&root, &r.id)?;
        let t = Instant::now();
        let mut st = |_: &str| {};
        let mut sm = |_: &str| {};
        let mut rep = Reporter { status: &mut st, stream: &mut sm };
        let text = summarize_recording(&mut g, &dir, &mut rep)?;
        println!("録音の要約 {} 「{}」: {:.1} 秒、{} 文字", r.id, r.title, t.elapsed().as_secs_f64(), text.chars().count());
        let source = fllm::Source { n: blocks.len() + 1, key: r.key.clone(), title: r.title.clone() };
        blocks.push(fllm::SumBlock::new(source, &text));
    }
    println!("録音ごとの要約（合計）: {:.1} 秒", tsum.elapsed().as_secs_f64());
    let t = Instant::now();
    let mut statuses = Vec::new();
    let text = {
        let (mut st, mut sm) = (|s: &str| statuses.push(s.to_string()), |_: &str| {});
        let mut rep = Reporter { status: &mut st, stream: &mut sm };
        fllm::run_folder_summary(&mut g, &blocks, &mut rep)?
    };
    let secs = t.elapsed().as_secs_f64();
    println!("\n== フォルダのまとめ（{secs:.1} 秒、{} 文字、状況 {:?}）==\n{}", text.chars().count(), statuses, head(&text, 2000));
    let sources: Vec<_> = blocks.iter().map(|b| b.source.clone()).collect();
    let pieces: Vec<_> = fllm::resolve_pieces(&text, &sources, &idx, &mut load).into_iter().flatten().filter(|p| p.ms.is_some()).collect();
    println!("まとめの根拠: {} 個のうち録音と行に対応 {} 個、対応なし {} 個", pieces.len(), pieces.iter().filter(|p| p.line.is_some()).count(), pieces.iter().filter(|p| p.line.is_none()).count());
    println!("思考タグの混入: {}", if text.contains("<think") || text.contains("</think") { "あり" } else { "なし" });
    report.push_str(&format!("# フォルダのまとめ（{secs:.1} 秒）\n\n{}\n", fllm::compose_summary_file(&text, &sources)));
    if let Some(out) = arg(args, "--out") {
        std::fs::write(&out, report)?;
        println!("\n全文: {out}");
    }
    let _ = std::fs::remove_dir_all(&root);
    Ok(())
}
