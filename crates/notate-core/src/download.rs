//! モデルのダウンロード（話者の区別のモデル）。本人がボタンを押したときだけ使う。
//! 通信は Windows に入っている `curl.exe` に任せ（途中からの再開つき）、サイズと SHA-256 が合ったときだけ確定する。

use anyhow::{bail, Context, Result};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// 話者の区別に使うモデル 1 つ
#[derive(Debug, Clone, Copy)]
pub struct DiarModel {
    pub file_name: &'static str,
    pub url: &'static str,
    pub size_bytes: u64,
    pub sha256: &'static str,
    pub label: &'static str,
}

/// 話者の区切り（pyannote segmentation 3.0。MIT）
pub const SEGMENTATION: DiarModel = DiarModel {
    file_name: "pyannote-seg-3.0.gguf",
    url: "https://huggingface.co/cstr/pyannote-v3-segmentation-GGUF/resolve/main/pyannote-seg-3.0.gguf",
    size_bytes: 5_976_512,
    sha256: "1242d50f6642ae86faae72535a8804279c22e7dc410d412b575c893a49bd77f2",
    label: "話者の区切り",
};

/// 声の特徴（NVIDIA TitaNet-Large。CC-BY-4.0）
pub const EMBEDDER: DiarModel = DiarModel {
    file_name: "titanet-large.gguf",
    url: "https://huggingface.co/cstr/titanet-large-GGUF/resolve/main/titanet-large.gguf",
    size_bytes: 44_612_960,
    sha256: "ad1a24f074a1a2cbc7492f7a131043713467fb31abd606cff2804bb649c53ada",
    label: "声の特徴",
};

pub const DIAR_MODELS: [DiarModel; 2] = [SEGMENTATION, EMBEDDER];

pub fn diar_total_bytes() -> u64 {
    DIAR_MODELS.iter().map(|m| m.size_bytes).sum()
}

/// 「約 50.6 MB」のような大きさの表示（MB は 1,000,000 バイト）
pub fn size_text(bytes: u64) -> String {
    format!("約 {:.1} MB", bytes as f64 / 1_000_000.0)
}

pub fn model_path(dir: &Path, m: &DiarModel) -> PathBuf {
    dir.join(m.file_name)
}

/// 2 つとも揃っているか（大きさも合っているか）
pub fn diar_models_ready(dir: &Path) -> bool {
    DIAR_MODELS.iter().all(|m| std::fs::metadata(model_path(dir, m)).map_or(false, |x| x.len() == m.size_bytes))
}

// ---------------------------------------------------------------- SHA-256

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
    0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
    0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
    0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// SHA-256（外部の部品を増やさないための自前の実装。テストで公開のテストベクトルと照合）
pub struct Sha256 {
    h: [u32; 8],
    buf: Vec<u8>,
    len: u64,
}

impl Default for Sha256 {
    fn default() -> Self {
        Sha256 { h: [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19], buf: Vec::with_capacity(64), len: 0 }
    }
}

impl Sha256 {
    pub fn new() -> Self {
        Self::default()
    }

    fn block(h: &mut [u32; 8], b: &[u8]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([b[4 * i], b[4 * i + 1], b[4 * i + 2], b[4 * i + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b_, mut c, mut d, mut e, mut f, mut g, mut hh] = *h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b_) ^ (a & c) ^ (b_ & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b_;
            b_ = a;
            a = t1.wrapping_add(t2);
        }
        for (x, y) in h.iter_mut().zip([a, b_, c, d, e, f, g, hh]) {
            *x = x.wrapping_add(y);
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.len += data.len() as u64;
        if !self.buf.is_empty() {
            let need = 64 - self.buf.len();
            let take = need.min(data.len());
            self.buf.extend_from_slice(&data[..take]);
            data = &data[take..];
            if self.buf.len() == 64 {
                let b = std::mem::take(&mut self.buf);
                Self::block(&mut self.h, &b);
            }
        }
        while data.len() >= 64 {
            Self::block(&mut self.h, &data[..64]);
            data = &data[64..];
        }
        self.buf.extend_from_slice(data);
    }

    pub fn finish_hex(mut self) -> String {
        let bits = self.len * 8;
        let mut pad = vec![0x80u8];
        while (self.buf.len() + pad.len()) % 64 != 56 {
            pad.push(0);
        }
        pad.extend_from_slice(&bits.to_be_bytes());
        let len = self.len;
        self.update(&pad);
        self.len = len;
        self.h.iter().map(|x| format!("{x:08x}")).collect()
    }
}

pub fn sha256_hex_bytes(data: &[u8]) -> String {
    let mut s = Sha256::new();
    s.update(data);
    s.finish_hex()
}

pub fn sha256_hex_file(path: &Path) -> Result<String> {
    let mut f = std::fs::File::open(path).with_context(|| format!("{} を開けません", path.display()))?;
    let mut s = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        s.update(&buf[..n]);
    }
    Ok(s.finish_hex())
}

/// 大きさとハッシュが合えば Ok、違えば理由
pub fn verify(path: &Path, size: u64, sha256: &str) -> Result<()> {
    let len = std::fs::metadata(path).with_context(|| format!("{} を読めません", path.display()))?.len();
    if len != size {
        bail!("サイズが一致しません（期待 {size} バイト、実際 {len} バイト）");
    }
    let actual = sha256_hex_file(path)?;
    if !actual.eq_ignore_ascii_case(sha256) {
        bail!("SHA-256 が一致しません（ファイルが壊れています）");
    }
    Ok(())
}

// ---------------------------------------------------------------- ダウンロード

fn curl_exe() -> PathBuf {
    let sys = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
    let p = PathBuf::from(sys).join("System32").join("curl.exe");
    if p.is_file() {
        p
    } else {
        PathBuf::from("curl.exe")
    }
}

/// 1 つのモデルを `dir` に落とす。すでに合っていれば何もしない。
/// 途中のデータは `<名前>.part` に置いて続きから再開し、検証に通ったときだけ本来の名前にする。
/// `on_progress` は (このモデルの取得済みバイト)。取り消しは `cancel`。
pub fn download_model(dir: &Path, m: &DiarModel, cancel: &AtomicBool, on_progress: &mut dyn FnMut(u64), on_verifying: &mut dyn FnMut()) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    let dest = model_path(dir, m);
    if dest.is_file() && verify(&dest, m.size_bytes, m.sha256).is_ok() {
        on_progress(m.size_bytes);
        return Ok(());
    }
    let part = dir.join(format!("{}.part", m.file_name));
    if part.metadata().map_or(false, |x| x.len() > m.size_bytes) {
        let _ = std::fs::remove_file(&part);
    }
    if part.metadata().map_or(0, |x| x.len()) != m.size_bytes {
        let mut cmd = std::process::Command::new(curl_exe());
        cmd.args(["-L", "--fail", "-sS", "--retry", "3", "-C", "-", "-o"]).arg(&part).arg(m.url);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        cmd.stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped());
        let mut child = cmd.spawn().context("curl.exe を起動できません（Windows 10 以降に入っているはずです）")?;
        loop {
            if cancel.load(Ordering::Relaxed) {
                let _ = child.kill();
                let _ = child.wait();
                bail!("中止しました");
            }
            match child.try_wait()? {
                Some(st) => {
                    if !st.success() {
                        let mut err = String::new();
                        if let Some(mut e) = child.stderr.take() {
                            let _ = e.read_to_string(&mut err);
                        }
                        // 続きの指定が不正（416）のときは、途中のデータを捨てて最初からやり直してもらう
                        if err.contains("416") || err.contains("range") {
                            let _ = std::fs::remove_file(&part);
                        }
                        bail!("ダウンロードに失敗しました（{}）: {}", st.code().map_or("不明".to_string(), |c| c.to_string()), err.trim());
                    }
                    break;
                }
                None => {
                    on_progress(part.metadata().map_or(0, |x| x.len()).min(m.size_bytes));
                    std::thread::sleep(std::time::Duration::from_millis(300));
                }
            }
        }
        on_progress(m.size_bytes);
    }
    on_verifying();
    if let Err(e) = verify(&part, m.size_bytes, m.sha256) {
        let _ = std::fs::remove_file(&part);
        bail!("{e}。ダウンロードをやり直してください");
    }
    if dest.exists() {
        std::fs::remove_file(&dest)?;
    }
    std::fs::rename(&part, &dest).context("モデルファイルを確定できませんでした")?;
    Ok(())
}

/// 足りない話者の区別モデルを全部落とす。`on_progress` は (全体の取得済み, 全体)。
pub fn download_diar_models(dir: &Path, cancel: &AtomicBool, on_progress: &mut dyn FnMut(u64, u64), on_verifying: &mut dyn FnMut()) -> Result<()> {
    let total = diar_total_bytes();
    let mut base = 0u64;
    for m in DIAR_MODELS.iter() {
        let b = base;
        download_model(dir, m, cancel, &mut |done| on_progress(b + done, total), on_verifying)?;
        base += m.size_bytes;
    }
    on_progress(total, total);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_は公開のテストベクトルと一致する() {
        assert_eq!(sha256_hex_bytes(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(sha256_hex_bytes(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(
            sha256_hex_bytes(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        // 100 万個の "a"（ブロックをまたぐ分割でも同じ）
        let mut s = Sha256::new();
        for _ in 0..1000 {
            s.update(&[b'a'; 1000]);
        }
        assert_eq!(s.finish_hex(), "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0");
        let mut s = Sha256::new();
        s.update(b"a");
        s.update(&[b'b'; 70]);
        s.update(&[b'c'; 5]);
        let mut all = vec![b'a'];
        all.extend([b'b'; 70]);
        all.extend([b'c'; 5]);
        assert_eq!(s.finish_hex(), sha256_hex_bytes(&all));
    }

    #[test]
    fn 検証は大きさとハッシュの両方を見る() {
        let dir = std::env::temp_dir().join(format!("notate-dl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.bin");
        std::fs::write(&p, b"abc").unwrap();
        let good = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert!(verify(&p, 3, good).is_ok());
        assert!(verify(&p, 3, &good.to_uppercase()).is_ok());
        assert!(verify(&p, 4, good).unwrap_err().to_string().contains("サイズ"));
        assert!(verify(&p, 3, &"0".repeat(64)).unwrap_err().to_string().contains("SHA-256"));
        assert_eq!(sha256_hex_file(&p).unwrap(), good);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn 既に揃っていれば通信せずに終わる_揃い具合は大きさで見る() {
        let dir = std::env::temp_dir().join(format!("notate-dl2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!diar_models_ready(&dir));
        // 大きさだけ合うダミーは「揃っている」とは見なさない検証（ハッシュ）に落ちる
        let m = DiarModel { file_name: "t.gguf", url: "http://127.0.0.1:9/none", size_bytes: 3, sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad", label: "t" };
        std::fs::write(dir.join("t.gguf"), b"abc").unwrap();
        let cancel = AtomicBool::new(false);
        let mut got = 0;
        download_model(&dir, &m, &cancel, &mut |d| got = d, &mut || {}).unwrap();
        assert_eq!(got, 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn 大きさの表示と合計() {
        assert_eq!(diar_total_bytes(), 5_976_512 + 44_612_960);
        assert_eq!(size_text(diar_total_bytes()), "約 50.6 MB");
        assert!(DIAR_MODELS.iter().all(|m| m.sha256.len() == 64));
    }
}
