//! WAV（16kHz）の先頭を VAD で区切り、モデルで文字にして時刻つきで表示する確認用ツール。
//!
//! 使い方:
//!   cargo run -p notate-asr --bin transcribe-file -- <wav> [--seconds 150] [--big] [--model <gguf>] [--threads 6]
//!
//! 既定は設定ファイルと同じ Nano。`--big` で 2B。

use notate_asr::CrispLoader;
use notate_core::asr::ModelLoader;
use notate_core::settings::Settings;
use notate_core::transcript::format_timestamp;
use notate_core::vad::{segment_all, VadConfig};
use notate_core::wav::{self, SAMPLE_RATE};
use std::time::Instant;

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut wav_path = None;
    let (mut seconds, mut big, mut model, mut threads) = (150.0f64, false, None, 6u32);
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--seconds" => {
                i += 1;
                seconds = args[i].parse()?;
            }
            "--big" => big = true,
            "--model" => {
                i += 1;
                model = Some(args[i].clone());
            }
            "--threads" => {
                i += 1;
                threads = args[i].parse()?;
            }
            other if !other.starts_with("--") => wav_path = Some(other.to_string()),
            other => anyhow::bail!("知らない引数: {other}"),
        }
        i += 1;
    }
    let wav_path = wav_path.ok_or_else(|| anyhow::anyhow!("WAV のパスを指定してください"))?;
    let settings = Settings::default();
    let model = model.unwrap_or(if big { settings.big_model } else { settings.nano_model });

    let pcm = wav::read_all_mono16k(std::path::Path::new(&wav_path), Some(seconds))?;
    println!("音声: {:.1} 秒（{}）", pcm.len() as f64 / SAMPLE_RATE as f64, wav_path);
    let segs = segment_all(&pcm, VadConfig::default());
    let speech: f64 = segs.iter().map(|s| (s.end - s.start) as f64 / SAMPLE_RATE as f64).sum();
    println!("区間: {} 個（合計 {:.1} 秒）", segs.len(), speech);

    let t0 = Instant::now();
    let mut asr = CrispLoader.load(&model, threads)?;
    println!("モデル: {model}（読み込み {:.1} 秒）", t0.elapsed().as_secs_f64());

    let t1 = Instant::now();
    for s in &segs {
        let text = asr.transcribe(&s.samples)?;
        println!("[{}] {}", format_timestamp(s.start_ms()), text);
    }
    let took = t1.elapsed().as_secs_f64();
    println!("文字起こし {:.1} 秒（音声 {:.1} 秒 → {:.1} 倍速）", took, speech, speech / took.max(0.001));
    Ok(())
}
