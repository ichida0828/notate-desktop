//! マイクの確認用: 入力デバイスの一覧を出し、マイクを 4 秒拾って、届いた量と音の大きさを表示する。
//!
//! 使い方:
//!   cargo run -p notate-core --example mic_check                 設定（settings.json）のマイクで拾う
//!   cargo run -p notate-core --example mic_check -- --default    Windows の既定のマイクで拾う
//!   cargo run -p notate-core --example mic_check -- <デバイスID>  指定の ID のマイクで拾う
use notate_core::capture::{list_input_devices, run_capture_with, CaptureOptions};
use notate_core::settings::Settings;
use notate_core::track::TrackMsg;
use notate_core::transcript::Speaker;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

fn main() {
    println!("入力デバイス:");
    match list_input_devices() {
        Ok(list) => {
            for d in &list {
                println!("  {}{}  id={}", d.name, if d.is_default { "（既定）" } else { "" }, d.id);
            }
        }
        Err(e) => println!("  一覧を取れません: {e:#}"),
    }

    let mut opts = CaptureOptions::default_mic();
    match std::env::args().nth(1).as_deref() {
        Some("--default") => println!("使うマイク: Windows の既定"),
        Some(id) => {
            opts.mic_device_id = id.to_string();
            println!("使うマイク: 指定の ID {id}");
        }
        None => {
            // 設定と同じ場所の settings.json（%APPDATA%\app.notate.desktop）を読む
            let path = std::env::var("APPDATA")
                .map(|a| std::path::PathBuf::from(a).join("app.notate.desktop").join("settings.json"))
                .unwrap_or_default();
            let s = Settings::load(&path);
            opts.mic_device_id = s.mic_device_id.clone();
            opts.mic_device_name = s.mic_device_name.clone();
            if s.mic_device_id.is_empty() {
                println!("使うマイク: Windows の既定（設定は未選択）");
            } else {
                println!("使うマイク: 設定の「{}」", s.mic_device_name);
            }
        }
    }

    let stop = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::channel();
    let s2 = stop.clone();
    let h = std::thread::spawn(move || run_capture_with(Speaker::Me, Instant::now(), s2, tx, &opts));
    std::thread::sleep(Duration::from_secs(4));
    stop.store(true, Ordering::Relaxed);
    println!("capture result: {:?}", h.join().unwrap().err().map(|e| e.to_string()));
    let (mut n, mut peak, mut idle) = (0usize, 0f32, 0usize);
    for m in rx.try_iter() {
        match m {
            TrackMsg::Data { samples, .. } => {
                n += samples.len();
                for s in samples {
                    peak = peak.max(s.abs());
                }
            }
            _ => idle += 1,
        }
    }
    println!("samples={n} ({:.1}s) peak={peak:.4} idle_msgs={idle}", n as f64 / 16000.0);
}
