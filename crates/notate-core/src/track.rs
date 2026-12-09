//! 1 本の音（マイクか PC の音）の処理: 時刻合わせ → WAV 書き出し → 区切り（VAD）→ 文字起こしへ渡す。
//! デバイスに依存しないので、合成した音でテストできる。

use crate::timeline::TrackClock;
use crate::transcript::Speaker;
use crate::vad::{Segment, Vad, VadConfig};
use crate::wav::WavWriter;
use anyhow::Result;
use std::path::Path;
use std::sync::mpsc::{Receiver, Sender};

/// 録音スレッドから届く知らせ。`elapsed` は録音開始からの秒。
pub enum TrackMsg {
    /// 16kHz モノラルの音が届いた
    Data { elapsed: f64, samples: Vec<f32> },
    /// 音が来なかった（時刻合わせのためだけの知らせ）
    Idle { elapsed: f64 },
    /// 録音の終わり（総経過時間）
    Finish { elapsed: f64 },
}

/// 文字起こしに回す 1 区間
pub struct AsrJob {
    pub speaker: Speaker,
    pub start: u64,
    pub end: u64,
    pub samples: Vec<f32>,
}

/// 区間の位置だけ（作り直しで WAV から読み直すため）
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SegRange {
    pub speaker: Speaker,
    pub start: u64,
    pub end: u64,
}

pub struct TrackProcessor {
    speaker: Speaker,
    clock: TrackClock,
    writer: WavWriter,
    vad: Vad,
    ranges: Vec<SegRange>,
    asr_tx: Option<Sender<AsrJob>>,
    last_checkpoint: u64,
}

impl TrackProcessor {
    pub fn new(speaker: Speaker, wav_path: &Path, vad_cfg: VadConfig, asr_tx: Option<Sender<AsrJob>>) -> Result<Self> {
        Ok(TrackProcessor {
            speaker,
            clock: TrackClock::new(),
            writer: WavWriter::create(wav_path)?,
            vad: Vad::new(vad_cfg),
            ranges: Vec::new(),
            asr_tx,
            last_checkpoint: 0,
        })
    }

    fn write_silence(&mut self, n: usize) -> Result<()> {
        if n == 0 {
            return Ok(());
        }
        self.writer.write_silence(n)?;
        let zeros = vec![0.0f32; 16_000];
        let mut left = n;
        while left > 0 {
            let k = left.min(zeros.len());
            let segs = self.vad.push(&zeros[..k]);
            self.dispatch(segs);
            left -= k;
        }
        Ok(())
    }

    fn dispatch(&mut self, segs: Vec<Segment>) {
        for s in segs {
            self.ranges.push(SegRange { speaker: self.speaker, start: s.start, end: s.end });
            if let Some(tx) = &self.asr_tx {
                // 受け手が居なくなっていても録音は続ける
                let _ = tx.send(AsrJob { speaker: self.speaker, start: s.start, end: s.end, samples: s.samples });
            }
        }
    }

    pub fn handle(&mut self, msg: TrackMsg) -> Result<()> {
        match msg {
            TrackMsg::Data { elapsed, samples } => {
                let pad = self.clock.before_data(elapsed, samples.len());
                self.write_silence(pad)?;
                self.writer.write_f32(&samples)?;
                let segs = self.vad.push(&samples);
                self.dispatch(segs);
            }
            TrackMsg::Idle { elapsed } => {
                let pad = self.clock.idle(elapsed);
                self.write_silence(pad)?;
            }
            TrackMsg::Finish { elapsed } => {
                let pad = self.clock.finish(elapsed);
                self.write_silence(pad)?;
            }
        }
        // 5 秒ぶん増えるごとにヘッダーの長さを更新（落ちても再生できるように）
        if self.writer.samples() - self.last_checkpoint >= 16_000 * 5 {
            self.writer.checkpoint()?;
            self.last_checkpoint = self.writer.samples();
        }
        Ok(())
    }

    /// 区切りを閉じ、WAV を確定する。区間の一覧と書いた標本数を返す。
    pub fn finalize(mut self) -> Result<(Vec<SegRange>, u64)> {
        let segs = self.vad.finish();
        self.dispatch(segs);
        let n = self.writer.finalize()?;
        Ok((self.ranges, n))
    }
}

/// `Finish` が来る（または送り手が全部いなくなる）まで処理を続ける
pub fn run_track(rx: Receiver<TrackMsg>, mut proc: TrackProcessor) -> Result<(Vec<SegRange>, u64)> {
    while let Ok(msg) = rx.recv() {
        let fin = matches!(msg, TrackMsg::Finish { .. });
        proc.handle(msg)?;
        if fin {
            break;
        }
    }
    proc.finalize()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wav;
    use std::sync::mpsc::channel;

    fn tone(sec: f32) -> Vec<f32> {
        (0..(sec * 16_000.0) as usize)
            .map(|i| 0.2 * (2.0 * std::f32::consts::PI * 220.0 * i as f32 / 16_000.0).sin())
            .collect()
    }

    fn tmp(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("notate-track-{}-{}", std::process::id(), name))
    }

    #[test]
    fn 音の無い間は無音が詰まり_終了時に総時間と同じ長さになる() {
        let p = tmp("sys.wav");
        let (tx, rx) = channel();
        let proc = TrackProcessor::new(Speaker::Other, &p, VadConfig::default(), Some(tx)).unwrap();
        let (mtx, mrx) = channel();
        // 0〜2 秒は音（20ms ごと）、2〜8 秒は音なし、8〜9 秒に音、10 秒で終了
        for i in 1..=100 {
            mtx.send(TrackMsg::Data { elapsed: i as f64 * 0.02, samples: tone(0.02) }).unwrap();
        }
        for i in 1..=120 {
            mtx.send(TrackMsg::Idle { elapsed: 2.0 + i as f64 * 0.05 }).unwrap();
        }
        mtx.send(TrackMsg::Data { elapsed: 9.0, samples: tone(1.0) }).unwrap();
        mtx.send(TrackMsg::Finish { elapsed: 10.0 }).unwrap();
        let (ranges, n) = run_track(mrx, proc).unwrap();
        assert_eq!(n, 160_000);
        assert_eq!(wav::sample_count(&p).unwrap(), 160_000);
        assert_eq!(ranges.len(), 2, "{ranges:?}");
        // 2 つ目の区間は 8 秒付近から
        assert!(ranges[1].start >= 7 * 16_000 && ranges[1].start <= 8 * 16_000 + 4_000, "{:?}", ranges[1]);
        // 文字起こしに回った数と一致し、音が入っている
        let jobs: Vec<_> = rx.try_iter().collect();
        assert_eq!(jobs.len(), 2);
        assert!(jobs[0].samples.iter().any(|x| x.abs() > 0.1));
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn マイクのように途切れない音は長さが録音時間とほぼ同じ() {
        let p = tmp("mic.wav");
        let proc = TrackProcessor::new(Speaker::Me, &p, VadConfig::default(), None).unwrap();
        let (mtx, mrx) = channel();
        for i in 1..=250 {
            mtx.send(TrackMsg::Data { elapsed: i as f64 * 0.02, samples: vec![0.0; 320] }).unwrap();
        }
        mtx.send(TrackMsg::Finish { elapsed: 5.0 }).unwrap();
        let (ranges, n) = run_track(mrx, proc).unwrap();
        assert!(ranges.is_empty());
        assert_eq!(n, 80_000);
        let _ = std::fs::remove_file(&p);
    }
}
