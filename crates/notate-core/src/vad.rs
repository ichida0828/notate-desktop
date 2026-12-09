//! 自前のエネルギー型 VAD（無音で区切る処理）。
//!
//! 30ms ごとの RMS が閾値を超えたら「声あり」。声のあと 0.6 秒以上の無音で 1 区間を閉じる。
//! 1 区間は最長 25 秒で、超えそうなときは直近でいちばん静かな所で切る。

use crate::wav::SAMPLE_RATE;

#[derive(Debug, Clone)]
pub struct VadConfig {
    /// 1 枠の長さ（ミリ秒）
    pub frame_ms: u32,
    /// この長さ以上の無音で区間を閉じる（ミリ秒）
    pub silence_ms: u32,
    /// 1 区間の最長（ミリ秒）
    pub max_ms: u32,
    /// 声のある枠がこれより短い区間は捨てる（咳・クリック音など）（ミリ秒）
    pub min_voiced_ms: u32,
    /// 区間の前後に足す余白（ミリ秒）
    pub pad_ms: u32,
    /// 声あり判定の RMS の下限（満点を 1 として）
    pub min_rms: f32,
    /// 暗騒音の何倍を超えたら声とするか
    pub noise_ratio: f32,
}

impl Default for VadConfig {
    fn default() -> Self {
        VadConfig {
            frame_ms: 30,
            silence_ms: 600,
            max_ms: 25_000,
            min_voiced_ms: 240,
            pad_ms: 200,
            min_rms: 0.008,
            noise_ratio: 3.0,
        }
    }
}

/// 確定した 1 区間。`start`・`end` は録音の先頭からの標本位置。
#[derive(Debug, Clone)]
pub struct Segment {
    pub start: u64,
    pub end: u64,
    pub samples: Vec<f32>,
}

impl Segment {
    pub fn start_ms(&self) -> u64 {
        self.start * 1000 / SAMPLE_RATE as u64
    }
    pub fn end_ms(&self) -> u64 {
        self.end * 1000 / SAMPLE_RATE as u64
    }
}

struct Frame {
    samples: Vec<f32>,
    rms: f32,
    voiced: bool,
}

pub struct Vad {
    cfg: VadConfig,
    frame_len: usize,
    pending: Vec<f32>,
    /// 次に作る枠の先頭の標本位置
    pos: u64,
    noise: f32,
    /// 声が始まる前の余白用
    preroll: std::collections::VecDeque<Frame>,
    preroll_start: u64,
    /// 区間の途中なら、ここまでの枠（先頭の余白を含む）
    cur: Option<Vec<Frame>>,
    cur_start: u64,
    silence_run: u32,
    /// `finish` で渡された、枠に満たない最後の標本数
    final_partial: Option<usize>,
}

impl Vad {
    pub fn new(cfg: VadConfig) -> Self {
        let frame_len = (SAMPLE_RATE as usize * cfg.frame_ms as usize) / 1000;
        Vad {
            cfg,
            frame_len,
            pending: Vec::new(),
            pos: 0,
            noise: 0.0,
            preroll: Default::default(),
            preroll_start: 0,
            cur: None,
            cur_start: 0,
            silence_run: 0,
            final_partial: None,
        }
    }

    fn pad_frames(&self) -> usize {
        (self.cfg.pad_ms / self.cfg.frame_ms) as usize
    }

    fn max_frames(&self) -> usize {
        (self.cfg.max_ms / self.cfg.frame_ms) as usize
    }

    fn silence_frames(&self) -> u32 {
        (self.cfg.silence_ms + self.cfg.frame_ms - 1) / self.cfg.frame_ms
    }

    /// 音を渡す。区間が確定したら返す。
    pub fn push(&mut self, samples: &[f32]) -> Vec<Segment> {
        let mut out = Vec::new();
        self.pending.extend_from_slice(samples);
        while self.pending.len() >= self.frame_len {
            let rest = self.pending.split_off(self.frame_len);
            let frame = std::mem::replace(&mut self.pending, rest);
            self.on_frame(frame, &mut out);
        }
        out
    }

    /// 録音の終わり。途中の区間を閉じて返す。
    pub fn finish(&mut self) -> Vec<Segment> {
        let mut out = Vec::new();
        if !self.pending.is_empty() {
            let mut frame = std::mem::take(&mut self.pending);
            self.final_partial = Some(frame.len());
            frame.resize(self.frame_len, 0.0);
            self.on_frame(frame, &mut out);
        }
        if self.cur.is_some() {
            self.close_current(&mut out);
        }
        out
    }

    fn rms(frame: &[f32]) -> f32 {
        let s: f32 = frame.iter().map(|x| x * x).sum();
        (s / frame.len().max(1) as f32).sqrt()
    }

    fn on_frame(&mut self, samples: Vec<f32>, out: &mut Vec<Segment>) {
        let rms = Self::rms(&samples);
        let thr = self.cfg.min_rms.max(self.noise * self.cfg.noise_ratio);
        let voiced = rms > thr;
        // 暗騒音は声でない枠からゆっくり追う
        if !voiced {
            self.noise = if self.noise == 0.0 { rms } else { self.noise * 0.95 + rms * 0.05 };
        }
        let frame_start = self.pos;
        self.pos += self.frame_len as u64;
        let frame = Frame { samples, rms, voiced };

        if let Some(cur) = self.cur.as_mut() {
            if voiced {
                self.silence_run = 0;
            } else {
                self.silence_run += 1;
            }
            cur.push(frame);
            if self.silence_run >= self.silence_frames() {
                self.close_current(out);
            } else if self.cur.as_ref().map_or(0, |c| c.len()) >= self.max_frames() {
                self.force_cut(out);
            }
        } else if voiced {
            // 区間の開始。直前の余白を頭に付ける
            let mut frames: Vec<Frame> = self.preroll.drain(..).collect();
            let start = if frames.is_empty() { frame_start } else { self.preroll_start };
            frames.push(frame);
            self.cur = Some(frames);
            self.cur_start = start;
            self.silence_run = 0;
        } else {
            if self.preroll.is_empty() {
                self.preroll_start = frame_start;
            }
            self.preroll.push_back(frame);
            let keep = self.pad_frames();
            while self.preroll.len() > keep {
                self.preroll.pop_front();
                self.preroll_start += self.frame_len as u64;
            }
        }
    }

    /// 末尾の無音をどこまで残すか決めて区間を作る
    fn close_current(&mut self, out: &mut Vec<Segment>) {
        let Some(mut frames) = self.cur.take() else { return };
        let start = self.cur_start;
        self.silence_run = 0;
        // 最後の声のある枠までと、余白ぶんだけ残す
        let last_voiced = frames.iter().rposition(|f| f.voiced);
        let Some(last_voiced) = last_voiced else { return };
        let keep = (last_voiced + 1 + self.pad_frames()).min(frames.len());
        frames.truncate(keep);
        self.emit(frames, start, out);
        self.preroll.clear();
    }

    /// 最長を超えたとき。直近の静かな所で切り、残りを次の区間の頭にする。
    fn force_cut(&mut self, out: &mut Vec<Segment>) {
        let Some(mut frames) = self.cur.take() else { return };
        let start = self.cur_start;
        // 直近 3 秒のうちいちばん静かな枠の後ろで切る
        let window = (3000 / self.cfg.frame_ms) as usize;
        let from = frames.len().saturating_sub(window).max(1);
        let mut cut = frames.len();
        let mut best = f32::MAX;
        for i in from..frames.len() {
            if frames[i].rms < best {
                best = frames[i].rms;
                cut = i + 1;
            }
        }
        let tail = frames.split_off(cut);
        self.emit(frames, start, out);
        // 残りは続きの区間（声のある枠が無ければ捨てる）
        let tail_start = start + (cut as u64) * self.frame_len as u64;
        if tail.iter().any(|f| f.voiced) {
            self.cur = Some(tail);
            self.cur_start = tail_start;
            self.silence_run = self
                .cur
                .as_ref()
                .unwrap()
                .iter()
                .rev()
                .take_while(|f| !f.voiced)
                .count() as u32;
        }
    }

    fn emit(&mut self, frames: Vec<Frame>, start: u64, out: &mut Vec<Segment>) {
        let voiced = frames.iter().filter(|f| f.voiced).count() as u32 * self.cfg.frame_ms;
        if voiced < self.cfg.min_voiced_ms {
            return;
        }
        let mut samples: Vec<f32> = frames.into_iter().flat_map(|f| f.samples).collect();
        let mut end = start + samples.len() as u64;
        // 最後の枠は 0 埋めしてあるので、実際の長さを超えた分は除く
        if let Some(real) = self.final_partial {
            let real_end = self.pos - (self.frame_len - real) as u64;
            if real_end < end {
                samples.truncate(real_end.saturating_sub(start) as usize);
                end = real_end;
            }
        }
        out.push(Segment { start, end, samples });
    }
}

/// 音声全体を一度に区切る（ファイルの確認用）
pub fn segment_all(samples: &[f32], cfg: VadConfig) -> Vec<Segment> {
    let mut v = Vad::new(cfg);
    let mut out = v.push(samples);
    out.extend(v.finish());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const R: usize = SAMPLE_RATE as usize;

    /// 声の代わりの 220Hz の正弦波（振幅 0.2、RMS 約 0.14）
    fn tone(sec: f32) -> Vec<f32> {
        (0..(sec * R as f32) as usize)
            .map(|i| 0.2 * (2.0 * std::f32::consts::PI * 220.0 * i as f32 / R as f32).sin())
            .collect()
    }

    fn quiet(sec: f32) -> Vec<f32> {
        // ごく小さい雑音
        (0..(sec * R as f32) as usize).map(|i| if i % 2 == 0 { 0.0005 } else { -0.0005 }).collect()
    }

    fn cat(parts: &[Vec<f32>]) -> Vec<f32> {
        parts.iter().flatten().copied().collect()
    }

    #[test]
    fn 無音だけなら区間は出ない() {
        let segs = segment_all(&quiet(5.0), VadConfig::default());
        assert!(segs.is_empty());
    }

    #[test]
    fn 無音で区切って二つの区間になる() {
        let audio = cat(&[quiet(1.0), tone(2.0), quiet(1.0), tone(1.5), quiet(1.0)]);
        let segs = segment_all(&audio, VadConfig::default());
        assert_eq!(segs.len(), 2, "{:?}", segs.iter().map(|s| (s.start_ms(), s.end_ms())).collect::<Vec<_>>());
        // 1 つ目は 1.0〜3.0 秒の音を余白（0.2 秒）つきで含む
        assert!(segs[0].start_ms() <= 1000 && segs[0].start_ms() >= 700, "{}", segs[0].start_ms());
        assert!(segs[0].end_ms() >= 3000 && segs[0].end_ms() <= 3400, "{}", segs[0].end_ms());
        assert!(segs[1].start_ms() >= 3700 && segs[1].start_ms() <= 4000, "{}", segs[1].start_ms());
        // サンプル数と位置が整合している
        for s in &segs {
            assert_eq!(s.samples.len() as u64, s.end - s.start);
        }
    }

    #[test]
    fn 短い無音ではつながったまま() {
        // 0.4 秒の無音は 0.6 秒に満たないので 1 区間
        let audio = cat(&[tone(1.0), quiet(0.4), tone(1.0), quiet(1.0)]);
        let segs = segment_all(&audio, VadConfig::default());
        assert_eq!(segs.len(), 1);
        assert!(segs[0].end_ms() - segs[0].start_ms() >= 2300);
    }

    #[test]
    fn 長く続く声は二十五秒以内に切れる() {
        let audio = cat(&[quiet(0.5), tone(60.0), quiet(1.0)]);
        let segs = segment_all(&audio, VadConfig::default());
        assert!(segs.len() >= 3, "{}", segs.len());
        for s in &segs {
            assert!(s.end_ms() - s.start_ms() <= 25_100, "{}", s.end_ms() - s.start_ms());
        }
        // 切れ目で音が欠けない（隣の区間が接している）
        for w in segs.windows(2) {
            assert!(w[1].start <= w[0].end + 1, "{} {}", w[0].end, w[1].start);
        }
    }

    #[test]
    fn 咳のような短い音は捨てる() {
        let audio = cat(&[quiet(1.0), tone(0.09), quiet(2.0)]);
        assert!(segment_all(&audio, VadConfig::default()).is_empty());
    }

    #[test]
    fn 途中で終わった録音も最後に閉じる() {
        let audio = cat(&[quiet(1.0), tone(1.0)]);
        let segs = segment_all(&audio, VadConfig::default());
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].end as usize, audio.len());
    }

    #[test]
    fn 細切れに渡しても一括と同じ結果() {
        let audio = cat(&[quiet(1.0), tone(2.0), quiet(1.0), tone(1.5), quiet(1.0)]);
        let all = segment_all(&audio, VadConfig::default());
        let mut v = Vad::new(VadConfig::default());
        let mut parts = Vec::new();
        for c in audio.chunks(1234) {
            parts.extend(v.push(c));
        }
        parts.extend(v.finish());
        assert_eq!(all.len(), parts.len());
        for (a, b) in all.iter().zip(parts.iter()) {
            assert_eq!((a.start, a.end), (b.start, b.end));
        }
    }
}
