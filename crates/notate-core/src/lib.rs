//! Notate デスクトップ版の中核。画面（Tauri）には依存しない。

pub mod aec;
pub mod asr;
#[cfg(windows)]
pub mod capture;
pub mod library;
pub mod resample;
pub mod session;
pub mod settings;
pub mod timeline;
pub mod track;
pub mod transcript;
pub mod vad;
pub mod wav;

/// 実際のマイク・ループバックを使う録音関数（Windows のみ）
#[cfg(windows)]
pub fn device_capture() -> session::CaptureFn {
    std::sync::Arc::new(capture::run_capture)
}

/// Windows 以外では録音できない
#[cfg(not(windows))]
pub fn device_capture() -> session::CaptureFn {
    std::sync::Arc::new(|_, _, _, _| Err(anyhow::anyhow!("録音は Windows だけで使えます")))
}
