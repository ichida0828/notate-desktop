//! エコー除去の差し込み口。
//!
//! 段階 1 では何もしない。あとで sonora（WebRTC AEC3 の Rust 移植）などを入れるときは、
//! `EchoCanceller` を実装して `TrackProcessor` に渡す。参照は PC の音（相手側）、対象はマイク。
//! 呼び出し側は 2 本の時刻を揃えたあとの 16kHz 標本を同じ長さで渡す想定。

pub trait EchoCanceller: Send {
    /// `mic` から、`reference`（PC の音）の回り込みを取り除く。同じ長さの標本列。
    fn process(&mut self, mic: &mut [f32], reference: &[f32]);
}

/// 何もしない
pub struct NoEcho;

impl EchoCanceller for NoEcho {
    fn process(&mut self, _mic: &mut [f32], _reference: &[f32]) {}
}
