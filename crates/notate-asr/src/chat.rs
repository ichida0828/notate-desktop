//! CrispASR の会話 API（crispasr_chat.h、中身は llama.cpp）を `Chat` として使う。
//! crispasr-sys には無いので、必要な関数と構造体をここで宣言する（crispasr.dll が書き出している。
//! 並びは crispasr_chat.h と同じ。既定値は `_default` 関数で埋めてから必要な項目だけ変える）。

use anyhow::{anyhow, bail, Result};
use notate_core::llm::{Chat, ChatLoader, ChatMessage};
use std::ffi::{c_void, CStr, CString};
use std::os::raw::{c_char, c_int};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

#[repr(C)]
struct ChatError {
    code: i32,
    message: [c_char; 256],
}

impl ChatError {
    fn new() -> Self {
        ChatError { code: 0, message: [0; 256] }
    }
    fn text(&self) -> String {
        unsafe { CStr::from_ptr(self.message.as_ptr()) }.to_string_lossy().into_owned()
    }
}

#[repr(C)]
struct ChatMessageC {
    role: *const c_char,
    content: *const c_char,
}

#[repr(C)]
struct OpenParams {
    n_threads: i32,
    n_threads_batch: i32,
    n_ctx: i32,
    n_batch: i32,
    n_ubatch: i32,
    n_gpu_layers: i32,
    use_mmap: bool,
    use_mlock: bool,
    embeddings: bool,
    chat_template: *const c_char,
}

#[repr(C)]
struct GenerateParams {
    max_tokens: i32,
    temperature: f32,
    top_k: i32,
    top_p: f32,
    min_p: f32,
    repeat_penalty: f32,
    repeat_last_n: i32,
    seed: u32,
    stop: *const *const c_char,
    n_stop: usize,
    prefill_only: bool,
}

const ERR_ABORTED: i32 = 40;

type OnToken = unsafe extern "C" fn(*const c_char, *mut c_void);
type AbortCb = unsafe extern "C" fn(*mut c_void) -> bool;

extern "C" {
    fn crispasr_chat_open_params_default(out: *mut OpenParams);
    fn crispasr_chat_generate_params_default(out: *mut GenerateParams);
    fn crispasr_chat_open(model_path: *const c_char, params: *const OpenParams, err: *mut ChatError) -> *mut c_void;
    fn crispasr_chat_close(s: *mut c_void);
    fn crispasr_chat_n_ctx(s: *mut c_void) -> i32;
    fn crispasr_chat_count_tokens(s: *mut c_void, m: *const ChatMessageC, n: usize, err: *mut ChatError) -> i32;
    fn crispasr_chat_generate_stream(
        s: *mut c_void,
        m: *const ChatMessageC,
        n: usize,
        p: *const GenerateParams,
        on_token: OnToken,
        user: *mut c_void,
        err: *mut ChatError,
    ) -> i32;
    fn crispasr_chat_set_abort_callback(s: *mut c_void, cb: Option<AbortCb>, user: *mut c_void);
}

/// 開いた言語モデル。`abort` が true になると生成が途中で止まる。
pub struct CrispChat {
    ptr: *mut c_void,
    n_ctx: usize,
    /// 中止の旗。C 側にこのアドレスを渡してあるので、`ptr` より後に落とす
    _abort: Arc<AtomicBool>,
}

// セッションは作ったスレッドとは別のスレッドから使ってよい（同時には使わない）。
unsafe impl Send for CrispChat {}

impl Drop for CrispChat {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe {
                crispasr_chat_set_abort_callback(self.ptr, None, std::ptr::null_mut());
                crispasr_chat_close(self.ptr);
            }
            self.ptr = std::ptr::null_mut();
        }
    }
}

unsafe extern "C" fn abort_cb(user: *mut c_void) -> bool {
    // true なら続行、false なら中止
    !(*(user as *const AtomicBool)).load(Ordering::Relaxed)
}

/// トークンの断片を受け取る入れ物。UTF-8 が途中で切れていたら、次の断片が来るまで持ち越す。
struct TokenCtx<'a> {
    cb: &'a mut dyn FnMut(&str),
    pending: Vec<u8>,
    panicked: bool,
}

/// 末尾の「途中で切れた UTF-8」を除いた、送ってよい長さ
fn complete_utf8_prefix(b: &[u8]) -> usize {
    let n = b.len();
    for back in 1..=3.min(n) {
        let c = b[n - back];
        if c & 0xC0 == 0x80 {
            continue; // 継続バイト
        }
        let need = if c < 0x80 { 1 } else if c >> 5 == 0b110 { 2 } else if c >> 4 == 0b1110 { 3 } else if c >> 3 == 0b11110 { 4 } else { 1 };
        return if back >= need { n } else { n - back };
    }
    n
}

unsafe extern "C" fn on_token(chunk: *const c_char, user: *mut c_void) {
    if chunk.is_null() {
        return;
    }
    let ctx = &mut *(user as *mut TokenCtx);
    if ctx.panicked {
        return;
    }
    ctx.pending.extend_from_slice(CStr::from_ptr(chunk).to_bytes());
    let k = complete_utf8_prefix(&ctx.pending);
    if k == 0 {
        return;
    }
    let out: Vec<u8> = ctx.pending.drain(..k).collect();
    let s = String::from_utf8_lossy(&out);
    // 呼び出し側の panic が C の中を通り抜けないようにする
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (ctx.cb)(&s))).is_err() {
        ctx.panicked = true;
    }
}

struct Msgs {
    _store: Vec<CString>,
    v: Vec<ChatMessageC>,
}

fn to_c(messages: &[ChatMessage]) -> Result<Msgs> {
    let mut store = Vec::with_capacity(messages.len() * 2);
    for m in messages {
        store.push(CString::new(m.role.replace('\0', ""))?);
        store.push(CString::new(m.content.replace('\0', ""))?);
    }
    let v = (0..messages.len()).map(|i| ChatMessageC { role: store[2 * i].as_ptr(), content: store[2 * i + 1].as_ptr() }).collect();
    Ok(Msgs { _store: store, v })
}

impl Chat for CrispChat {
    fn n_ctx(&self) -> usize {
        self.n_ctx
    }

    fn count_tokens(&mut self, messages: &[ChatMessage]) -> Result<usize> {
        let m = to_c(messages)?;
        let mut err = ChatError::new();
        let n = unsafe { crispasr_chat_count_tokens(self.ptr, m.v.as_ptr(), m.v.len(), &mut err) };
        if n < 0 {
            bail!("トークン数を数えられませんでした: {}", err.text());
        }
        Ok(n as usize)
    }

    fn generate(&mut self, messages: &[ChatMessage], max_tokens: u32, temperature: f32, on_tok: &mut dyn FnMut(&str)) -> Result<bool> {
        let m = to_c(messages)?;
        let mut gp = std::mem::MaybeUninit::<GenerateParams>::uninit();
        unsafe { crispasr_chat_generate_params_default(gp.as_mut_ptr()) };
        let mut gp = unsafe { gp.assume_init() };
        gp.max_tokens = max_tokens.max(1) as i32;
        gp.temperature = temperature;
        gp.repeat_penalty = 1.05;
        let mut ctx = TokenCtx { cb: on_tok, pending: Vec::new(), panicked: false };
        let mut err = ChatError::new();
        let rc = unsafe {
            crispasr_chat_generate_stream(self.ptr, m.v.as_ptr(), m.v.len(), &gp, on_token, &mut ctx as *mut TokenCtx as *mut c_void, &mut err)
        };
        // 残りのバイトを送る（不正な列は置き換わる）
        if !ctx.pending.is_empty() && !ctx.panicked {
            let s = String::from_utf8_lossy(&ctx.pending).into_owned();
            (ctx.cb)(&s);
        }
        if ctx.panicked {
            bail!("生成した文字を受け取る処理でエラーが起きました");
        }
        if rc == 0 {
            return Ok(true);
        }
        if rc == ERR_ABORTED || err.code == ERR_ABORTED {
            return Ok(false);
        }
        bail!("生成に失敗しました: {}", err.text())
    }
}

pub struct CrispChatLoader;

impl ChatLoader for CrispChatLoader {
    fn load(&self, model_path: &str, threads: u32, n_ctx: u32, abort: Arc<AtomicBool>) -> Result<Box<dyn Chat>> {
        if !std::path::Path::new(model_path).is_file() {
            return Err(anyhow!("言語モデルが見つかりません: {model_path}"));
        }
        let c = CString::new(model_path)?;
        let mut p = std::mem::MaybeUninit::<OpenParams>::uninit();
        unsafe { crispasr_chat_open_params_default(p.as_mut_ptr()) };
        let mut p = unsafe { p.assume_init() };
        p.n_threads = threads.max(1) as c_int;
        p.n_threads_batch = p.n_threads;
        p.n_ctx = n_ctx as c_int;
        p.n_gpu_layers = 0; // CPU 版のビルドを使う
        let mut err = ChatError::new();
        let ptr = unsafe { crispasr_chat_open(c.as_ptr(), &p, &mut err) };
        if ptr.is_null() {
            bail!("言語モデルを開けませんでした（対応していない形式か、メモリ不足）: {}", err.text());
        }
        let n = unsafe { crispasr_chat_n_ctx(ptr) }.max(0) as usize;
        unsafe { crispasr_chat_set_abort_callback(ptr, Some(abort_cb), Arc::as_ptr(&abort) as *mut c_void) };
        Ok(Box::new(CrispChat { ptr, n_ctx: n, _abort: abort }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 切れた_utf8_は持ち越す() {
        let s = "あ".as_bytes(); // 3 バイト
        assert_eq!(complete_utf8_prefix(s), 3);
        assert_eq!(complete_utf8_prefix(&s[..2]), 0);
        assert_eq!(complete_utf8_prefix(&s[..1]), 0);
        let mut b = "aあ".as_bytes().to_vec();
        b.pop();
        assert_eq!(complete_utf8_prefix(&b), 1);
        assert_eq!(complete_utf8_prefix(b"abc"), 3);
        assert_eq!(complete_utf8_prefix(b""), 0);
    }
}
