//! 音声デバイスの確認用: 入力・出力デバイスの一覧を出し、マイクと「PC の音（出力のループバック）」を
//! それぞれ 4 秒拾って、届いた量と音の大きさを表示する。PC から音が鳴っていなければ出力側は無音（idle）でよい。
//!
//! 使い方:
//!   cargo run -p notate-core --example mic_check                 設定（settings.json）のマイクと出力で拾う
//!   cargo run -p notate-core --example mic_check -- --default    マイクは Windows の既定
//!   cargo run -p notate-core --example mic_check -- <デバイスID>  マイクは指定の ID
//!   ... -- --out-default                                         出力は Windows の既定
//!   ... -- --out <デバイスID>                                     出力は指定の ID（一覧の id）
use notate_core::capture::{list_input_devices, list_output_devices, run_capture_with, CaptureOptions, InputDevice};
use notate_core::settings::Settings;
use notate_core::track::TrackMsg;
use notate_core::transcript::Speaker;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

fn print_list(title: &str, list: anyhow::Result<Vec<InputDevice>>) {
    println!("{title}:");
    match list {
        Ok(list) => {
            for d in &list {
                println!("  {}{}  id={}", d.name, if d.is_default { "（既定）" } else { "" }, d.id);
            }
        }
        Err(e) => println!("  一覧を取れません: {e:#}"),
    }
}

fn run(label: &str, speaker: Speaker, opts: CaptureOptions) {
    let stop = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::channel();
    let s2 = stop.clone();
    let h = std::thread::spawn(move || run_capture_with(speaker, Instant::now(), s2, tx, &opts));
    std::thread::sleep(Duration::from_secs(4));
    stop.store(true, Ordering::Relaxed);
    println!("[{label}] capture result: {:?}", h.join().unwrap().err().map(|e| e.to_string()));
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
    println!("[{label}] samples={n} ({:.1}s) peak={peak:.4} idle_msgs={idle}", n as f64 / 16000.0);
}

fn main() {
    print_list("入力デバイス", list_input_devices());
    print_list("出力デバイス", list_output_devices());

    // 設定と同じ場所の settings.json（%APPDATA%\app.notate.desktop）
    let path = std::env::var("APPDATA")
        .map(|a| std::path::PathBuf::from(a).join("app.notate.desktop").join("settings.json"))
        .unwrap_or_default();
    let s = Settings::load(&path);
    let mut opts = CaptureOptions::default_mic();
    opts.mic_device_id = s.mic_device_id.clone();
    opts.mic_device_name = s.mic_device_name.clone();
    opts.out_device_id = s.out_device_id.clone();
    opts.out_device_name = s.out_device_name.clone();

    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--default" => {
                opts.mic_device_id.clear();
                opts.mic_device_name.clear();
            }
            "--out-default" => {
                opts.out_device_id.clear();
                opts.out_device_name.clear();
            }
            "--out" => {
                i += 1;
                opts.out_device_id = args.get(i).cloned().unwrap_or_default();
                opts.out_device_name.clear();
            }
            id => {
                opts.mic_device_id = id.to_string();
                opts.mic_device_name.clear();
            }
        }
        i += 1;
    }
    let show = |id: &str, name: &str| {
        if id.is_empty() { "Windows の既定".to_string() } else if name.is_empty() { format!("指定の ID {id}") } else { format!("「{name}」") }
    };
    println!("使うマイク: {}", show(&opts.mic_device_id, &opts.mic_device_name));
    println!("使う出力（ループバック）: {}", show(&opts.out_device_id, &opts.out_device_name));

    run("マイク", Speaker::Me, opts.clone());
    run("出力のループバック", Speaker::Other, opts);
}
