//! CrispASR の話者の区別（pyannote の区切り・TitaNet の声の特徴・クラスタリング）を `Diarizer` として使う。
//! 声の特徴とクラスタリングの関数は crispasr-sys に無いので、ここで宣言する（crispasr.dll が書き出している）。

use anyhow::{anyhow, bail, Result};
use crispasr_sys as sys;
use notate_core::diarize::Diarizer;
use std::ffi::{c_void, CString};
use std::os::raw::{c_char, c_float, c_int};

extern "C" {
    fn crispasr_speaker_embedder_make_abi(model_spec: *const c_char, n_threads: i32, cache_dir: *const c_char) -> *mut c_void;
    fn crispasr_speaker_embedder_free_abi(e: *mut c_void);
    fn crispasr_speaker_embedder_dim_abi(e: *const c_void) -> i32;
    fn crispasr_speaker_embedder_embed_abi(e: *mut c_void, pcm: *const c_float, n: i32, out: *mut c_float) -> i32;
    fn crispasr_speaker_cluster_abi(emb: *const c_float, n: i32, dim: i32, thr: c_float, max_speakers: i32, labels: *mut i32) -> i32;
}

pub struct CrispDiarizer {
    seg_model: CString,
    embedder: *mut c_void,
    dim: usize,
    threads: i32,
}

// 作ったスレッドとは別のスレッドから使ってよい（同時には使わない）
unsafe impl Send for CrispDiarizer {}

impl Drop for CrispDiarizer {
    fn drop(&mut self) {
        if !self.embedder.is_null() {
            unsafe { crispasr_speaker_embedder_free_abi(self.embedder) };
            self.embedder = std::ptr::null_mut();
        }
    }
}

impl CrispDiarizer {
    /// `seg_path` は pyannote-seg-3.0.gguf、`emb_path` は titanet-large.gguf
    pub fn open(seg_path: &str, emb_path: &str, threads: u32) -> Result<Self> {
        for p in [seg_path, emb_path] {
            if !std::path::Path::new(p).is_file() {
                bail!("話者の区別のモデルが見つかりません: {p}");
            }
        }
        let threads = threads.max(1) as i32;
        let e = CString::new(emb_path)?;
        let embedder = unsafe { crispasr_speaker_embedder_make_abi(e.as_ptr(), threads, std::ptr::null()) };
        if embedder.is_null() {
            bail!("声の特徴モデルを開けませんでした");
        }
        let dim = unsafe { crispasr_speaker_embedder_dim_abi(embedder) }.max(0) as usize;
        if dim == 0 {
            unsafe { crispasr_speaker_embedder_free_abi(embedder) };
            bail!("声の特徴モデルの次元を取れませんでした");
        }
        Ok(CrispDiarizer { seg_model: CString::new(seg_path)?, embedder, dim, threads })
    }
}

impl Diarizer for CrispDiarizer {
    fn embedding_dim(&self) -> usize {
        self.dim
    }

    fn grid(&mut self, pcm: &[f32], slice_t0_cs: i64, grid_cs: i32) -> Result<Vec<i32>> {
        if pcm.is_empty() || grid_cs <= 0 {
            bail!("話者の区切りに渡す音がありません");
        }
        let total_cs = (pcm.len() as i64 * 100 + 15_999) / 16_000;
        let cells = ((total_cs + grid_cs as i64 - 1) / grid_cs as i64) as usize;
        let mut segs: Vec<sys::CrispasrDiarizeSegAbi> = (0..cells as i64)
            .map(|i| sys::CrispasrDiarizeSegAbi { t0_cs: slice_t0_cs + i * grid_cs as i64, t1_cs: slice_t0_cs + (i + 1) * grid_cs as i64, speaker: -1, _pad: 0 })
            .collect();
        let opts = sys::CrispasrDiarizeOptsAbi {
            method: 3, // pyannote
            n_threads: self.threads,
            slice_t0_cs,
            pyannote_model_path: self.seg_model.as_ptr(),
            foxnose_embedder_path: std::ptr::null(),
            min_speakers: 0,
            max_speakers: 0,
            num_speakers: 0,
            _pad2: 0,
        };
        let mut n_turns: c_int = 0;
        // pyannote は区切り（turn）を返さないので、マスごとの話者番号から区切りを作る
        let rc = unsafe {
            sys::crispasr_diarize_segments_turns_abi(
                pcm.as_ptr(),
                std::ptr::null(),
                pcm.len() as c_int,
                0,
                segs.as_mut_ptr(),
                cells as c_int,
                &opts,
                std::ptr::null_mut(),
                0,
                &mut n_turns,
            )
        };
        if rc != 0 {
            bail!(if rc == 1 { "話者の区切りモデルを開けませんでした" } else { "話者の区切りに失敗しました" });
        }
        Ok(segs.iter().map(|s| s.speaker).collect())
    }

    fn embed(&mut self, pcm: &[f32]) -> Option<Vec<f32>> {
        if pcm.is_empty() {
            return None;
        }
        let mut out = vec![0f32; self.dim];
        let ok = unsafe { crispasr_speaker_embedder_embed_abi(self.embedder, pcm.as_ptr(), pcm.len() as c_int, out.as_mut_ptr()) };
        if ok == 1 {
            Some(out)
        } else {
            None
        }
    }

    fn cluster(&mut self, flat: &[f32], n: usize, dim: usize, threshold: f32, max_speakers: i32) -> Result<Vec<i32>> {
        if n == 0 || dim == 0 || flat.len() < n * dim {
            bail!("グループ分けに渡す特徴が足りません");
        }
        let mut labels = vec![0i32; n];
        let k = unsafe { crispasr_speaker_cluster_abi(flat.as_ptr(), n as i32, dim as i32, threshold, max_speakers, labels.as_mut_ptr()) };
        if k < 0 {
            return Err(anyhow!("グループ分けに失敗しました"));
        }
        Ok(labels)
    }
}
