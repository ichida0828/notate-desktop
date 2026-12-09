//! CrispASR（C の文字起こしライブラリ）を `Transcriber` として使えるようにする。
//! 実行には crispasr.dll などが要る（ビルド時に出力フォルダへコピーする）。
pub mod chat;
pub mod diar;

use notate_core::asr::{ModelLoader, Transcriber, MIN_SAMPLES};
use anyhow::Result;
use anyhow::{anyhow, bail};
use crispasr_sys as sys;
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_int};

/// CrispASR のセッション（モデルを読み込んだ状態）
pub struct CrispSession {
    ptr: *mut sys::CrispasrSession,
}

// セッションは作ったスレッドとは別のスレッドから使ってよい（同時には使わない）。
unsafe impl Send for CrispSession {}

impl Drop for CrispSession {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe { sys::crispasr_session_close(self.ptr) };
        }
    }
}

fn cstr_to_string(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
}

impl Transcriber for CrispSession {
    fn transcribe(&mut self, pcm: &[f32]) -> Result<String> {
        if pcm.len() < MIN_SAMPLES {
            return Ok(String::new());
        }
        let lang = CString::new("ja").unwrap();
        let r = unsafe {
            sys::crispasr_session_transcribe_lang(self.ptr, pcm.as_ptr(), pcm.len() as c_int, lang.as_ptr())
        };
        if r.is_null() {
            bail!("文字起こしに失敗しました（結果が NULL）");
        }
        let n = unsafe { sys::crispasr_session_result_n_segments(r) };
        let mut text = String::new();
        for i in 0..n {
            let t = cstr_to_string(unsafe { sys::crispasr_session_result_segment_text(r, i) });
            text.push_str(t.trim());
        }
        unsafe { sys::crispasr_session_result_free(r) };
        Ok(text.trim().to_string())
    }
}

pub struct CrispLoader;

impl ModelLoader for CrispLoader {
    fn load(&self, model_path: &str, threads: u32) -> Result<Box<dyn Transcriber>> {
        if !std::path::Path::new(model_path).is_file() {
            return Err(anyhow!("モデルが見つかりません: {model_path}"));
        }
        let c = CString::new(model_path)?;
        let ptr = unsafe { sys::crispasr_session_open(c.as_ptr(), threads.max(1) as c_int) };
        if ptr.is_null() {
            bail!("モデルを開けませんでした（対応していない形式か、メモリ不足）: {model_path}");
        }
        Ok(Box::new(CrispSession { ptr }))
    }
}
