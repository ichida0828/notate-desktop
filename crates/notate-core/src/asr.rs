//! 文字起こしの部品の形。実体（CrispASR）は notate-asr クレートにある。
//! 録音まわりの処理は `Transcriber` / `ModelLoader` を通して使うので、モデルや DLL が無くてもテストできる。

use anyhow::Result;

/// 16kHz モノラルの音を日本語の文字にする
pub trait Transcriber: Send {
    fn transcribe(&mut self, pcm: &[f32]) -> Result<String>;
}

/// モデルのファイルから `Transcriber` を作る
pub trait ModelLoader: Send + Sync {
    fn load(&self, model_path: &str, threads: u32) -> Result<Box<dyn Transcriber>>;
}

/// これより短い音は文字にしない（モデルが不安定になるため）
pub const MIN_SAMPLES: usize = 16_000 / 5;
