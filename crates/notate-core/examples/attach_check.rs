//! 段階 3 の Windows 部品を 1 つずつ手元で確かめる道具。
//!
//! 使い方（引数は 1 つ目が動作）:
//!   cargo run -p notate-core --example attach_check -- ocr <画像>             画像の文字を読む（生の文字と、空白を取り除いた文字）
//!   cargo run -p notate-core --example attach_check -- extract <ファイル>     PDF・docx・pptx・テキスト・画像から文字を抜き出す
//!   cargo run -p notate-core --example attach_check -- capture <出力.png>     主モニター全体を撮って PNG に保存し、中央の一部を切り出して文字を読む
//!   cargo run -p notate-core --example attach_check -- transcode <動画・音声> <出力.wav> [最初の何秒だけ]   16kHz モノラルの WAV にする（進み具合つき）

#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    use notate_core::{extract, imaging, winmedia};
    use std::path::Path;
    use std::sync::atomic::AtomicBool;
    use std::time::Instant;

    winmedia::set_dpi_aware();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |i: usize| args.get(i).map(|s| s.as_str()).ok_or_else(|| anyhow::anyhow!("引数が足りません（先頭のコメントの使い方を見てください）"));
    match arg(0)? {
        "ocr" => {
            let t = Instant::now();
            let raw = winmedia::ocr_image_raw(Path::new(arg(1)?))?;
            println!("--- 生の文字（{:.2} 秒）---\n{raw}\n--- 空白を取り除いた文字 ---\n{}", t.elapsed().as_secs_f64(), extract::clean_ocr_text(&raw));
        }
        "extract" => {
            let t = Instant::now();
            let p = Path::new(arg(1)?);
            match extract::extract_file(p, &winmedia::ocr_image) {
                Ok(text) => {
                    let n = text.chars().count();
                    println!("{} として {n} 文字を抜き出しました（{:.2} 秒）。先頭 400 文字:\n{}", extract::FileKind::from_path(p).label(), t.elapsed().as_secs_f64(), text.chars().take(400).collect::<String>());
                }
                Err(e) => println!("失敗: {e}"),
            }
        }
        "capture" => {
            let out = Path::new(arg(1)?);
            let t = Instant::now();
            let shot = winmedia::capture_primary_screen()?;
            println!("撮影: {} x {} 画素（{:.2} 秒）", shot.width, shot.height, t.elapsed().as_secs_f64());
            let nonblack = shot.data.chunks_exact(4).filter(|p| p[0] != 0 || p[1] != 0 || p[2] != 0).count();
            println!("真っ黒でない画素: {:.1}%", nonblack as f64 * 100.0 / (shot.width as f64 * shot.height as f64));
            let t = Instant::now();
            std::fs::write(out, imaging::encode_png(&shot, true)?)?;
            println!("全画面 PNG を {} に保存（{:.2} 秒、{} バイト）", out.display(), t.elapsed().as_secs_f64(), std::fs::metadata(out)?.len());
            let (w, h) = (shot.width as i64, shot.height as i64);
            let crop = imaging::crop(&shot, w / 6, h / 6, w * 2 / 3, h * 2 / 3)?;
            let crop_path = out.with_file_name(format!("{}-crop.png", out.file_stem().unwrap().to_string_lossy()));
            std::fs::write(&crop_path, imaging::encode_png(&crop, false)?)?;
            println!("切り出し {} x {} を {} に保存", crop.width, crop.height, crop_path.display());
            let t = Instant::now();
            let text = winmedia::ocr_image(&crop_path)?;
            println!("切り出しの OCR（{:.2} 秒）{} 文字。先頭 300 文字:\n{}", t.elapsed().as_secs_f64(), text.chars().count(), text.chars().take(300).collect::<String>());
        }
        "transcode" => {
            let (src, dst) = (Path::new(arg(1)?), Path::new(arg(2)?));
            let stop_after: Option<f64> = args.get(3).and_then(|s| s.parse().ok());
            let cancel = AtomicBool::new(false);
            let t = Instant::now();
            let mut last = -1.0;
            let r = winmedia::transcode_to_wav(src, dst, &cancel, &mut |p| {
                if p - last >= 0.05 || p >= 1.0 {
                    last = p;
                    println!("  変換 {:.0}%（{:.1} 秒）", p * 100.0, t.elapsed().as_secs_f64());
                }
                if let Some(s) = stop_after {
                    if t.elapsed().as_secs_f64() >= s {
                        cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                }
            });
            match r {
                Ok(()) => {
                    let n = notate_core::wav::sample_count(dst)?;
                    println!("変換できました: {} 秒分（{:.1} 秒かかった）", n / 16_000, t.elapsed().as_secs_f64());
                }
                Err(e) if notate_core::llm::is_cancelled(&e) => println!("中止しました（{:.1} 秒で止めた）", t.elapsed().as_secs_f64()),
                Err(e) => println!("失敗: {e:#}"),
            }
        }
        other => anyhow::bail!("知らない動作: {other}"),
    }
    Ok(())
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Windows だけで動きます");
}
