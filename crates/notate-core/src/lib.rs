//! Notate デスクトップ版の中核。画面（Tauri）には依存しない。

pub mod aec;
pub mod attach;
pub mod asr;
#[cfg(windows)]
pub mod capture;
pub mod diarize;
pub mod download;
pub mod export;
pub mod extract;
pub mod imaging;
pub mod import;
pub mod folders;
pub mod index;
pub mod library;
pub mod llm;
pub mod notes;
pub mod resample;
pub mod search;
pub mod session;
pub mod settings;
pub mod silence;
pub mod timeline;
pub mod track;
pub mod transcript;
pub mod vad;
pub mod wav;
#[cfg(windows)]
pub mod winmedia;

/// 実際のマイク・ループバックを使う録音関数（Windows のみ）。マイクの選び方は `opts`。
#[cfg(windows)]
pub fn device_capture(opts: capture::CaptureOptions) -> session::CaptureFn {
    std::sync::Arc::new(move |speaker, start, stop, tx| capture::run_capture_with(speaker, start, stop, tx, &opts))
}

/// Windows 以外では録音できない
#[cfg(not(windows))]
pub fn device_capture() -> session::CaptureFn {
    std::sync::Arc::new(|_, _, _, _| Err(anyhow::anyhow!("録音は Windows だけで使えます")))
}
