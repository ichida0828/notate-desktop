//! 任意の標本化周波数・チャンネル数の音を、16kHz モノラルへ変える（ストリーム処理）。
//! 面積平均（箱型フィルター）なので、48kHz → 16kHz のような整数比では折り返しが少ない。

use crate::wav::SAMPLE_RATE;

pub struct ToMono16k {
    channels: usize,
    step: f64,
    filled: f64,
    acc: f64,
    frame: Vec<f32>,
}

impl ToMono16k {
    pub fn new(in_rate: u32, channels: u16) -> Self {
        ToMono16k {
            channels: channels.max(1) as usize,
            step: in_rate as f64 / SAMPLE_RATE as f64,
            filled: 0.0,
            acc: 0.0,
            frame: Vec::new(),
        }
    }

    /// インターリーブされた f32 を受け取り、変換できた 16kHz モノラルの標本を `out` に足す
    pub fn push(&mut self, interleaved: &[f32], out: &mut Vec<f32>) {
        for &x in interleaved {
            self.frame.push(x);
            if self.frame.len() == self.channels {
                let mono = self.frame.iter().sum::<f32>() / self.channels as f32;
                self.frame.clear();
                self.push_mono(mono, out);
            }
        }
    }

    fn push_mono(&mut self, x: f32, out: &mut Vec<f32>) {
        let mut remaining = 1.0f64;
        loop {
            let need = self.step - self.filled;
            if remaining + 1e-9 >= need {
                self.acc += x as f64 * need;
                out.push((self.acc / self.step) as f32);
                remaining -= need;
                self.filled = 0.0;
                self.acc = 0.0;
                if remaining <= 1e-9 {
                    break;
                }
            } else {
                self.acc += x as f64 * remaining;
                self.filled += remaining;
                break;
            }
        }
    }
}

/// 16bit 整数（インターリーブ）を f32 へ
pub fn i16_to_f32(src: &[i16]) -> Vec<f32> {
    src.iter().map(|&x| x as f32 / 32768.0).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 四万八千から一万六千は三分の一の長さで値が保たれる() {
        let mut r = ToMono16k::new(48_000, 1);
        let mut out = Vec::new();
        r.push(&vec![0.5; 4800], &mut out);
        assert_eq!(out.len(), 1600);
        assert!(out.iter().all(|&x| (x - 0.5).abs() < 1e-5));
    }

    #[test]
    fn ステレオは平均してモノラルになる() {
        let mut r = ToMono16k::new(16_000, 2);
        let mut out = Vec::new();
        let input: Vec<f32> = (0..100).flat_map(|_| [1.0f32, 0.0]).collect();
        r.push(&input, &mut out);
        assert_eq!(out.len(), 100);
        assert!(out.iter().all(|&x| (x - 0.5).abs() < 1e-6));
    }

    #[test]
    fn 細切れに渡しても同じ長さになる() {
        let data: Vec<f32> = (0..44_100).map(|i| ((i % 100) as f32) / 100.0).collect();
        let mut a = ToMono16k::new(44_100, 1);
        let mut oa = Vec::new();
        a.push(&data, &mut oa);
        let mut b = ToMono16k::new(44_100, 1);
        let mut ob = Vec::new();
        for c in data.chunks(777) {
            b.push(c, &mut ob);
        }
        assert_eq!(oa.len(), ob.len());
        assert!((oa.len() as i64 - 16_000).abs() <= 1);
        for (x, y) in oa.iter().zip(ob.iter()) {
            assert!((x - y).abs() < 1e-5);
        }
    }

    #[test]
    fn 八千から一万六千は二倍の長さになる() {
        let mut r = ToMono16k::new(8_000, 1);
        let mut out = Vec::new();
        r.push(&vec![0.25; 800], &mut out);
        assert_eq!(out.len(), 1600);
    }
}
