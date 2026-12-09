//! 相手側（PC の音）の話者の区別。pyannote で発話の区切りを作り、発話ごとに TitaNet で声の特徴を取り、
//! 録音全体の特徴をまとめて一度にグループ分けして、「相手」の行を「相手1」「相手2」…に分ける。
//! スマホ版 Notate の `Speakers.kt`・`DiarizeJobs.kt` の考え方を移したもの。
//! モデルの実体（CrispASR）は notate-asr にあり、ここは `Diarizer` を通して使うのでモデルが無くてもテストできる。

use crate::transcript::{RecordingMeta, Speaker};
use crate::wav::{self, SAMPLE_RATE};
use anyhow::{anyhow, bail, Result};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

/// 区切りの細かさ（センチ秒）。0.25 秒
pub const GRID_CS: i32 = 25;
/// 1 回に読む音声の長さ（6 分。float で約 23MB）
pub const SLICE_SECONDS: u64 = 6 * 60;
pub const MAX_SPEAKERS: i32 = 8;
pub const AUTO_THRESHOLD: f32 = 0.5;
/// 人数を指定するときは、しきい値を 1 より大きくして、指定の人数になるまで必ず統合させる
pub const FORCE_THRESHOLD: f32 = 1.1;
/// クラスタリングは個数の 3 乗に近い時間がかかるので、これを超えるときは等間隔に選んだ分だけをまとめる
pub const MAX_FOR_CLUSTER: usize = 600;

/// モデルを使う部分。同時に使うのは 1 つだけ。
pub trait Diarizer {
    /// 声の特徴の次元
    fn embedding_dim(&self) -> usize;
    /// 16kHz モノラルの 1 区間を `grid_cs` センチ秒のマスに区切り、pyannote が付けた話者番号
    /// （その区間の中だけで通じる。無音・判定なしは -1）をマスごとに返す。
    fn grid(&mut self, pcm: &[f32], slice_t0_cs: i64, grid_cs: i32) -> Result<Vec<i32>>;
    /// 1 発話の声の特徴。短すぎるなどで取れなければ None
    fn embed(&mut self, pcm: &[f32]) -> Option<Vec<f32>>;
    /// n×dim の行列をグループ分けして、番号（0 始まり）を返す
    fn cluster(&mut self, flat: &[f32], n: usize, dim: usize, threshold: f32, max_speakers: i32) -> Result<Vec<i32>>;
}

/// 発話の区切り。`local` はその区間の中だけで通じる pyannote の番号
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpeechTurn {
    pub start_ms: u64,
    pub end_ms: u64,
    pub local: i32,
}

/// 声の特徴からグループ分けした発話。`speaker` は録音全体で通じる 0 始まりの番号
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LabeledTurn {
    pub start_ms: u64,
    pub end_ms: u64,
    pub speaker: u32,
}

/// pyannote が各マス（`grid_ms` ミリ秒ずつ）に付けた話者番号（無音・判定なしは負）から、発話の区切りを作る。
/// 同じ番号が続く所を 1 つにまとめ、同じ番号どうしの間の短い無音（`bridge_gap_ms` 以下）は埋める。
pub fn turns_from_grid(labels: &[i32], grid_ms: u64, slice_start_ms: u64, slice_end_ms: u64, bridge_gap_ms: u64) -> Vec<SpeechTurn> {
    let mut runs: Vec<SpeechTurn> = Vec::new();
    let mut i = 0;
    while i < labels.len() {
        let l = labels[i];
        if l < 0 {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < labels.len() && labels[j] == l {
            j += 1;
        }
        let s = slice_start_ms + i as u64 * grid_ms;
        let e = (slice_start_ms + j as u64 * grid_ms).min(slice_end_ms);
        if e > s {
            runs.push(SpeechTurn { start_ms: s, end_ms: e, local: l });
        }
        i = j;
    }
    let mut merged: Vec<SpeechTurn> = Vec::new();
    for r in runs {
        match merged.last_mut() {
            Some(last) if last.local == r.local && r.start_ms.saturating_sub(last.end_ms) <= bridge_gap_ms => last.end_ms = r.end_ms,
            _ => merged.push(r),
        }
    }
    merged
}

/// 声の特徴を取る範囲（開始, 終了のミリ秒）。`min_ms` 未満の発話は捨て（None）、長い発話は先頭から最大 `max_ms`。
pub fn embed_range(t: &SpeechTurn, min_ms: u64, max_ms: u64) -> Option<(u64, u64)> {
    let d = t.end_ms - t.start_ms;
    if d < min_ms {
        None
    } else {
        Some((t.start_ms, t.start_ms + d.min(max_ms)))
    }
}

/// ベクトルの長さを 1 にそろえる（コサイン類似度が内積になる）。長さ 0 はそのまま。
pub fn l2_normalize(v: &[f32]) -> Vec<f32> {
    let n = v.iter().map(|x| (*x as f64) * (*x as f64)).sum::<f64>().sqrt();
    if n < 1e-12 {
        return v.to_vec();
    }
    v.iter().map(|x| (*x as f64 / n) as f32).collect()
}

/// ラベルを、先に出てきた順の番号（0, 1, 2 …）に付け直す。負（未割り当て）はそのまま。
pub fn renumber_by_appearance(labels: &[i32]) -> Vec<i32> {
    let mut map = std::collections::HashMap::new();
    labels
        .iter()
        .map(|&l| {
            if l < 0 {
                l
            } else {
                let n = map.len() as i32;
                *map.entry(l).or_insert(n)
            }
        })
        .collect()
}

/// 等間隔に最大 `max` 個の添字を選ぶ（n ≤ max なら全部）
pub fn subsample_indices(n: usize, max: usize) -> Vec<usize> {
    if n <= max {
        return (0..n).collect();
    }
    (0..max).map(|i| i * n / max).collect()
}

/// 特徴（長さ 1 にそろえたもの）をグループ分けする。戻り値は録音全体で通じる番号（先に出てきた順）。
/// `requested` が 2 以上ならその人数にそろえる（個数が足りなければ減る）。
pub fn cluster_all(d: &mut dyn Diarizer, embeddings: &[Vec<f32>], requested: u32) -> Result<Vec<i32>> {
    let n = embeddings.len();
    if n == 0 {
        return Ok(Vec::new());
    }
    let dim = embeddings[0].len();
    let limit = if requested >= 2 { (requested as i32).min(MAX_SPEAKERS) } else { MAX_SPEAKERS };
    let thr = if requested >= 2 { FORCE_THRESHOLD } else { AUTO_THRESHOLD };
    let picked = subsample_indices(n, MAX_FOR_CLUSTER);
    let mut flat = Vec::with_capacity(picked.len() * dim);
    for &i in &picked {
        flat.extend_from_slice(&embeddings[i]);
    }
    let sub = d.cluster(&flat, picked.len(), dim, thr, limit)?;
    if sub.len() != picked.len() {
        bail!("グループ分けの結果の数が合いません");
    }
    let mut labels = vec![-1i32; n];
    for (row, &i) in picked.iter().enumerate() {
        labels[i] = sub[row];
    }
    if picked.len() < n {
        // 選ばなかった分は、一番近いグループの中心に入れる
        let k = (sub.iter().copied().max().unwrap_or(-1) + 1).max(0) as usize;
        let mut cent = vec![vec![0f32; dim]; k];
        for (row, &i) in picked.iter().enumerate() {
            if sub[row] >= 0 {
                for (c, e) in cent[sub[row] as usize].iter_mut().zip(&embeddings[i]) {
                    *c += *e;
                }
            }
        }
        let cent: Vec<Vec<f32>> = cent.iter().map(|c| l2_normalize(c)).collect();
        for i in 0..n {
            if labels[i] >= 0 {
                continue;
            }
            let mut best = 0usize;
            let mut best_sim = f32::NEG_INFINITY;
            for (c, cv) in cent.iter().enumerate() {
                let dot: f32 = cv.iter().zip(&embeddings[i]).map(|(a, b)| a * b).sum();
                if dot > best_sim {
                    best_sim = dot;
                    best = c;
                }
            }
            labels[i] = best as i32;
        }
    }
    Ok(renumber_by_appearance(&labels))
}

/// 本文の各行（`spans` = 開始・終了のミリ秒）に、時間の重なりが最も大きい話者を割り当てる。
/// 重なりが無い行は直前の行の話者（先頭の行は、最初に見つかった話者。話者がまったく無ければ 0）。
pub fn assign_lines(spans: &[(u64, u64)], turns: &[LabeledTurn]) -> Vec<u32> {
    let mut sorted: Vec<LabeledTurn> = turns.iter().copied().filter(|t| t.end_ms > t.start_ms).collect();
    sorted.sort_by_key(|t| t.start_ms);
    let max_dur = sorted.iter().map(|t| t.end_ms - t.start_ms).max().unwrap_or(0);
    let mut out: Vec<Option<u32>> = vec![None; spans.len()];
    for (i, &(a, b)) in spans.iter().enumerate() {
        let b = if b > a { b } else { a + 500 };
        let from = a.saturating_sub(max_dur);
        let lo = sorted.partition_point(|t| t.start_ms < from);
        let mut overlap: std::collections::BTreeMap<u32, u64> = std::collections::BTreeMap::new();
        for t in sorted[lo..].iter().take_while(|t| t.start_ms < b) {
            let ov = b.min(t.end_ms).saturating_sub(a.max(t.start_ms));
            if ov > 0 {
                *overlap.entry(t.speaker).or_insert(0) += ov;
            }
        }
        // 重なりが同じ長さなら、小さい番号を採る（結果を毎回同じにするため。BTreeMap は番号順）
        let mut best: Option<(u32, u64)> = None;
        for (&sp, &ov) in &overlap {
            if best.map_or(true, |(_, bo)| ov > bo) {
                best = Some((sp, ov));
            }
        }
        out[i] = best.map(|x| x.0);
    }
    let first = out.iter().flatten().next().copied().unwrap_or(0);
    let mut prev = first;
    out.into_iter()
        .map(|o| match o {
            Some(v) => {
                prev = v;
                v
            }
            None => prev,
        })
        .collect()
}

/// 話者の区別の結果
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    /// `Speaker::Other` の行ごとの番号（0 始まり。meta.lines のうち Other の行を順に並べたもの）
    pub labels: Vec<u32>,
    pub count: u32,
    /// 声を比べた発話の数・見つけた発話の数
    pub embedded: usize,
    pub turns: usize,
    pub seg_secs: f64,
    pub emb_secs: f64,
}

/// 進み具合の知らせ先
pub struct DiarProgress<'a> {
    pub status: &'a mut dyn FnMut(&str),
    /// 0〜99
    pub percent: &'a mut dyn FnMut(u32),
}

/// 相手の音声ファイルに話者の区別をかける。`spans` は区別したい行（相手の行）の開始・終了。
/// 行が 1 つも無い区間（約 6 分ごと）は、モデルにかけずに飛ばす。
pub fn run_diarize(
    d: &mut dyn Diarizer,
    wav_path: &Path,
    spans: &[(u64, u64)],
    requested: u32,
    cancel: &AtomicBool,
    prog: &mut DiarProgress,
) -> Result<Outcome> {
    if spans.is_empty() {
        bail!("相手の行がありません");
    }
    let total = wav::sample_count(wav_path)?;
    if total == 0 {
        bail!("相手の音声が空です");
    }
    let rate = SAMPLE_RATE as u64;
    let slice = SLICE_SECONDS * rate;
    let slice_count = ((total + slice - 1) / slice) as usize;
    let mut embs: Vec<Vec<f32>> = Vec::new();
    let mut labeled_src: Vec<SpeechTurn> = Vec::new();
    let mut all_turns = 0usize;
    let (mut seg_secs, mut emb_secs) = (0f64, 0f64);
    let check = || if cancel.load(Ordering::Relaxed) { Err(anyhow::Error::new(super::llm::Cancelled)) } else { Ok(()) };

    let mut start = 0u64;
    let mut idx = 0usize;
    while start < total {
        check()?;
        let count = slice.min(total - start);
        idx += 1;
        let (s_ms, e_ms) = (start * 1000 / rate, (start + count) * 1000 / rate);
        (prog.percent)((start * 100 / total).min(99) as u32);
        // この区間に相手の行が無ければ飛ばす
        if !spans.iter().any(|&(a, b)| a < e_ms && b.max(a + 1) > s_ms) {
            start += count;
            continue;
        }
        (prog.status)(&format!("話者を区別しています（{idx} / {slice_count}）…"));
        let pcm = wav::read_range(wav_path, start, start + count)?;
        let t0 = std::time::Instant::now();
        let labels = d.grid(&pcm, (s_ms / 10) as i64, GRID_CS)?;
        seg_secs += t0.elapsed().as_secs_f64();
        let slice_turns = turns_from_grid(&labels, GRID_CS as u64 * 10, s_ms, e_ms, 600);
        all_turns += slice_turns.len();
        let t1 = std::time::Instant::now();
        let n_turns = slice_turns.len().max(1);
        for (ti, turn) in slice_turns.iter().enumerate() {
            check()?;
            let Some((a, b)) = embed_range(turn, 500, 10_000) else { continue };
            let from = ((a * rate / 1000).saturating_sub(start)).min(count) as usize;
            let to = ((b * rate / 1000).saturating_sub(start)).clamp(from as u64, count) as usize;
            if (to - from) < (rate / 2) as usize {
                continue;
            }
            let Some(e) = d.embed(&pcm[from..to]) else { continue };
            labeled_src.push(*turn);
            embs.push(l2_normalize(&e));
            if ti % 8 == 0 {
                let frac = (start + count * (ti as u64 + 1) / n_turns as u64) * 100 / total;
                (prog.percent)(frac.min(99) as u32);
            }
        }
        emb_secs += t1.elapsed().as_secs_f64();
        start += count;
    }
    if embs.is_empty() {
        bail!("話している区間を見つけられませんでした");
    }
    check()?;
    (prog.status)(&format!("話者をまとめています（{} 件の発話）…", embs.len()));
    (prog.percent)(99);
    let labels = cluster_all(d, &embs, requested)?;
    let labeled: Vec<LabeledTurn> = labeled_src
        .iter()
        .zip(&labels)
        .filter(|(_, &l)| l >= 0)
        .map(|(t, &l)| LabeledTurn { start_ms: t.start_ms, end_ms: t.end_ms, speaker: l as u32 })
        .collect();
    let assigned = assign_lines(spans, &labeled);
    // 実際に使われた番号を、先に出てきた順の 0 始まりに詰める
    let compact = renumber_by_appearance(&assigned.iter().map(|&x| x as i32).collect::<Vec<_>>());
    let labels: Vec<u32> = compact.into_iter().map(|x| x as u32).collect();
    let count = labels.iter().copied().max().map_or(0, |m| m + 1);
    Ok(Outcome { labels, count, embedded: embs.len(), turns: all_turns, seg_secs, emb_secs })
}

/// 話者の区別の結果を meta に入れる。相手の行（`Speaker::Other`）に `other_no`（1 始まり）を付け、名前は初期化する。
pub fn apply_outcome(meta: &mut RecordingMeta, labels: &[u32]) -> Result<()> {
    let idx = other_line_indices(meta);
    if idx.len() != labels.len() {
        return Err(anyhow!("相手の行の数が変わっています（本文を直した可能性があります）。もう一度お試しください"));
    }
    meta.other_names.clear();
    for (&i, &l) in idx.iter().zip(labels) {
        meta.lines[i].other_no = Some(l + 1);
    }
    Ok(())
}

/// 話者の区別の対象になる行（相手の行で、文字のあるもの）の添字
pub fn other_line_indices(meta: &RecordingMeta) -> Vec<usize> {
    meta.lines.iter().enumerate().filter(|(_, l)| l.speaker == Speaker::Other && !l.text.trim().is_empty()).map(|(i, _)| i).collect()
}

/// その行の（開始, 終了）
pub fn spans_of(meta: &RecordingMeta, idx: &[usize]) -> Vec<(u64, u64)> {
    idx.iter().map(|&i| (meta.lines[i].start_ms, meta.lines[i].end_ms)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::Line;

    #[test]
    fn 区切りは同じ番号の続きを1つにして_短い無音を埋める() {
        // 0.25 秒のマス: 話者0が 3 マス、無音 1 マス、話者0が 2 マス、話者1 が 2 マス、無音、話者0 が 1 マス
        let labels = [0, 0, 0, -1, 0, 0, 1, 1, -1, 0];
        let t = turns_from_grid(&labels, 250, 10_000, 100_000, 600);
        assert_eq!(
            t,
            vec![
                SpeechTurn { start_ms: 10_000, end_ms: 11_500, local: 0 }, // 無音 250ms は埋める
                SpeechTurn { start_ms: 11_500, end_ms: 12_000, local: 1 },
                SpeechTurn { start_ms: 12_250, end_ms: 12_500, local: 0 },
            ]
        );
        // 区間の終わりを超えない
        let t = turns_from_grid(&[0, 0], 250, 0, 300, 600);
        assert_eq!(t, vec![SpeechTurn { start_ms: 0, end_ms: 300, local: 0 }]);
        // 無音が長ければ埋めない
        let t = turns_from_grid(&[0, -1, -1, -1, 0], 250, 0, 10_000, 600);
        assert_eq!(t.len(), 2);
        assert!(turns_from_grid(&[-1, -1], 250, 0, 1000, 600).is_empty());
    }

    #[test]
    fn 声を取る範囲は短い発話を捨て_長い発話は先頭から() {
        let t = |a, b| SpeechTurn { start_ms: a, end_ms: b, local: 0 };
        assert_eq!(embed_range(&t(0, 400), 500, 10_000), None);
        assert_eq!(embed_range(&t(1000, 3000), 500, 10_000), Some((1000, 3000)));
        assert_eq!(embed_range(&t(1000, 31_000), 500, 10_000), Some((1000, 11_000)));
    }

    #[test]
    fn 長さをそろえる_先に出た順の番号_等間隔の選択() {
        let v = l2_normalize(&[3.0, 4.0]);
        assert!((v[0] - 0.6).abs() < 1e-6 && (v[1] - 0.8).abs() < 1e-6);
        assert_eq!(l2_normalize(&[0.0, 0.0]), vec![0.0, 0.0]);
        assert_eq!(renumber_by_appearance(&[5, 5, 2, -1, 5, 9, 2]), vec![0, 0, 1, -1, 0, 2, 1]);
        assert_eq!(subsample_indices(3, 10), vec![0, 1, 2]);
        assert_eq!(subsample_indices(10, 4), vec![0, 2, 5, 7]);
    }

    #[test]
    fn 行への割り当ては重なりが最大の話者_重なりが無い行は直前の話者() {
        let turns = vec![
            LabeledTurn { start_ms: 0, end_ms: 5_000, speaker: 0 },
            LabeledTurn { start_ms: 5_000, end_ms: 12_000, speaker: 1 },
            LabeledTurn { start_ms: 30_000, end_ms: 40_000, speaker: 0 },
        ];
        let spans = [(1_000, 4_000), (4_000, 9_000), (20_000, 22_000), (31_000, 35_000), (50_000, 51_000)];
        // 2 行目は 話者0 が 1 秒・話者1 が 4 秒 → 1。3 行目は重なりなしで直前（1）。
        assert_eq!(assign_lines(&spans, &turns), vec![0, 1, 1, 0, 0]);
        // 先頭の行が重ならないときは最初に見つかった話者
        assert_eq!(assign_lines(&[(100_000, 101_000), (1_000, 2_000)], &turns), vec![0, 0]);
        // 話者がまったく無ければ 0
        assert_eq!(assign_lines(&[(0, 1000)], &[]), vec![0]);
        // 同じ重なりなら小さい番号
        let tie = vec![LabeledTurn { start_ms: 0, end_ms: 1000, speaker: 3 }, LabeledTurn { start_ms: 1000, end_ms: 2000, speaker: 1 }];
        assert_eq!(assign_lines(&[(0, 2000)], &tie), vec![1]);
    }

    /// 前半は声 A、後半は声 B と判定する偽のモデル。pcm の値の符号で声を区別する。
    struct FakeDiar {
        grid_calls: usize,
    }
    impl Diarizer for FakeDiar {
        fn embedding_dim(&self) -> usize {
            2
        }
        fn grid(&mut self, pcm: &[f32], _t0: i64, grid_cs: i32) -> Result<Vec<i32>> {
            self.grid_calls += 1;
            let cell = (grid_cs as usize) * 160;
            Ok(pcm.chunks(cell).map(|c| { let m = c.iter().sum::<f32>() / c.len() as f32; if m > 0.01 { 0 } else if m < -0.01 { 1 } else { -1 } }).collect())
        }
        fn embed(&mut self, pcm: &[f32]) -> Option<Vec<f32>> {
            Some(if pcm[0] > 0.0 { vec![1.0, 0.1] } else { vec![0.1, 1.0] })
        }
        fn cluster(&mut self, flat: &[f32], n: usize, dim: usize, _thr: f32, _max: i32) -> Result<Vec<i32>> {
            Ok((0..n).map(|i| if flat[i * dim] > flat[i * dim + 1] { 0 } else { 1 }).collect())
        }
    }

    fn write_wav(path: &Path, parts: &[(f32, usize)]) {
        let mut w = wav::WavWriter::create(path).unwrap();
        for &(amp, secs) in parts {
            let v = vec![amp; secs * 16_000];
            w.write_f32(&v).unwrap();
        }
        w.finalize().unwrap();
    }

    #[test]
    fn 偽のモデルで通しの区別ができ_声の違う行が別の相手になる() {
        let dir = std::env::temp_dir().join(format!("notate-diar-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("system.wav");
        // 0〜4 秒: 声 A（正）、4〜6 秒: 無音、6〜10 秒: 声 B（負）、10〜12 秒: 声 A
        write_wav(&p, &[(0.3, 4), (0.0, 2), (-0.3, 4), (0.3, 2)]);
        let spans = [(500, 3_500), (6_500, 9_500), (10_200, 11_800)];
        let mut d = FakeDiar { grid_calls: 0 };
        let cancel = AtomicBool::new(false);
        let mut st = Vec::new();
        let mut pc = Vec::new();
        let out = {
            let mut prog = DiarProgress { status: &mut |s| st.push(s.to_string()), percent: &mut |p| pc.push(p) };
            run_diarize(&mut d, &p, &spans, 0, &cancel, &mut prog).unwrap()
        };
        assert_eq!(out.labels, vec![0, 1, 0]);
        assert_eq!(out.count, 2);
        assert_eq!(d.grid_calls, 1);
        assert!(pc.iter().all(|&x| x <= 99));
        // 取り消し
        let cancel = AtomicBool::new(true);
        let mut prog = DiarProgress { status: &mut |_| {}, percent: &mut |_| {} };
        let e = run_diarize(&mut FakeDiar { grid_calls: 0 }, &p, &spans, 0, &cancel, &mut prog).unwrap_err();
        assert!(crate::llm::is_cancelled(&e));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn meta_with_lines() -> RecordingMeta {
        let l = |s: u64, sp: Speaker, t: &str| Line { start_ms: s, end_ms: s + 1000, speaker: sp, text: t.into(), star: false, edited: false, other_no: None };
        RecordingMeta {
            version: 1,
            title: String::new(),
            id: "x".into(),
            started_at: "2026-12-09 10:00:00".into(),
            duration_ms: 10_000,
            model: "2b".into(),
            refine: "done".into(),
            stars_ms: vec![],
            other_names: vec!["古い名前".into()],
            lines: vec![l(0, Speaker::Other, "a"), l(2000, Speaker::Me, "b"), l(4000, Speaker::Other, "c"), l(6000, Speaker::Other, " "), l(8000, Speaker::Other, "d")],
        }
    }

    #[test]
    fn 結果は相手の行にだけ番号として入り_名前は初期化され_名前を付け替えられる() {
        let mut m = meta_with_lines();
        let idx = other_line_indices(&m);
        assert_eq!(idx, vec![0, 2, 4]);
        assert_eq!(spans_of(&m, &idx), vec![(0, 1000), (4000, 5000), (8000, 9000)]);
        apply_outcome(&mut m, &[0, 1, 0]).unwrap();
        assert_eq!(m.lines.iter().map(|l| l.other_no).collect::<Vec<_>>(), vec![Some(1), None, Some(2), None, Some(1)]);
        assert!(m.other_names.is_empty());
        assert_eq!(m.line_label(&m.lines[0]), "相手1");
        assert_eq!(m.line_label(&m.lines[1]), "自分");
        assert_eq!(m.other_count(), 2);
        // 付け替え
        assert!(m.rename_other(1, "山田さん"));
        assert_eq!(m.line_label(&m.lines[0]), "山田さん");
        assert_eq!(m.line_label(&m.lines[4]), "山田さん");
        assert_eq!(m.line_label(&m.lines[2]), "相手2");
        assert!(m.rename_other(2, "佐藤さん"));
        assert_eq!(m.other_names, vec!["山田さん", "佐藤さん"]);
        // 既定名に戻す・範囲外
        assert!(m.rename_other(1, "相手1"));
        assert_eq!(m.other_names, vec!["", "佐藤さん"]);
        assert!(!m.rename_other(3, "x"));
        assert!(!m.rename_other(0, "x"));
        // 行の数が変わっていたら拒む
        assert!(apply_outcome(&mut m, &[0, 1]).is_err());
        // 区別を消す
        m.clear_other_split();
        assert_eq!(m.line_label(&m.lines[0]), "相手");
        assert!(m.other_names.is_empty());
    }

    #[test]
    fn 区別の結果は_meta_json_に残り_古い_meta_json_も読める() {
        let mut m = meta_with_lines();
        m.other_names.clear();
        apply_outcome(&mut m, &[0, 1, 0]).unwrap();
        m.rename_other(2, "佐藤さん");
        let s = serde_json::to_string(&m).unwrap();
        assert!(s.contains("\"other_no\":2") && s.contains("佐藤さん"));
        let back: RecordingMeta = serde_json::from_str(&s).unwrap();
        assert_eq!(back.line_label(&back.lines[2]), "佐藤さん");
        // 区別していない録音の meta.json には項目が出ない
        m.clear_other_split();
        let s = serde_json::to_string(&m).unwrap();
        assert!(!s.contains("other_no") && !s.contains("other_names"));
    }
}
