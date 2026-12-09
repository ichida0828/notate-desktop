//! 動画・音声の取り込み（変換 → 区間の検出 → 2B で文字起こし）を、アプリ本体を通さずに 1 回走らせる確認用ツール。
//! 結果は `--out` の録音フォルダ（無ければ作る。すでに中身があれば止める）に、アプリの取り込みと同じ形で保存する。
//!
//! 使い方:
//!   import-check <動画・音声ファイル> --out <録音フォルダ> [--seconds 300] [--model <gguf>] [--threads 6]
//!     --seconds: 先頭のこの秒数ぶんだけ文字起こしする（変換は全部する）。無ければ全部。

use notate_asr::CrispLoader;
use notate_core::import::{run_import, title_from_path, ImportRequest, Stage};
use notate_core::settings::Settings;
use notate_core::transcript::format_timestamp;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1).cloned())
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let src = args.first().filter(|a| !a.starts_with("--")).ok_or_else(|| anyhow::anyhow!("動画・音声ファイルを指定してください"))?;
    let out = arg(&args, "--out").ok_or_else(|| anyhow::anyhow!("--out <録音フォルダ> を指定してください"))?;
    let seconds: Option<f64> = arg(&args, "--seconds").and_then(|s| s.parse().ok());
    let model = arg(&args, "--model").unwrap_or_else(|| Settings::default().big_model);
    let threads: u32 = arg(&args, "--threads").and_then(|s| s.parse().ok()).unwrap_or(6);

    let dir = Path::new(&out);
    if dir.exists() && std::fs::read_dir(dir)?.next().is_some() {
        anyhow::bail!("{out} はすでに中身があります。空のフォルダか、無いパスを指定してください");
    }
    std::fs::create_dir_all(dir)?;
    let cancel = AtomicBool::new(false);
    let req = ImportRequest {
        dir,
        id: "import-check",
        started_at: chrono_now(),
        title: title_from_path(Path::new(src)),
        model_path: &model,
        threads,
        max_seconds: seconds,
        cancel: &cancel,
    };
    let t0 = Instant::now();
    let mut last_pct = -1.0f64;
    let mut convert = |dst: &Path, progress: &mut dyn FnMut(f64)| notate_core::winmedia::transcode_to_wav(Path::new(src), dst, &cancel, progress);
    let meta = run_import(&req, &CrispLoader, &mut convert, &mut |s| match s {
        Stage::Converting(p) => {
            if p - last_pct >= 0.1 || p >= 1.0 {
                last_pct = p;
                println!("[{:6.1}s] 変換 {:.0}%", t0.elapsed().as_secs_f64(), p * 100.0);
            }
        }
        Stage::Preparing => println!("[{:6.1}s] 無音の mic.wav・mix.wav を作って、声のある区間を探します", t0.elapsed().as_secs_f64()),
        Stage::LoadingModel => println!("[{:6.1}s] 2B を読み込みます（{model}）", t0.elapsed().as_secs_f64()),
        Stage::Transcribing { done, total } => {
            if done == 0 || done == total || done % 10 == 0 {
                println!("[{:6.1}s] 文字起こし {done}/{total}", t0.elapsed().as_secs_f64());
            }
        }
    })?;
    println!("完了（{:.1} 秒）。音声 {} 秒、行 {} 本。保存先: {out}", t0.elapsed().as_secs_f64(), meta.duration_ms / 1000, meta.lines.len());
    for l in meta.lines.iter().take(12) {
        println!("[{}] {}", format_timestamp(l.start_ms), l.text);
    }
    Ok(())
}

fn chrono_now() -> String {
    // chrono は notate-asr の依存に無いので、時刻は固定の見出し用の文字にする（確認用なので正確でなくてよい）
    "2026-01-01 00:00:00".to_string()
}
