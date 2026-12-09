//! 16kHz・モノラル・16bit PCM の WAV の読み書き。

use anyhow::{bail, Context, Result};
use std::fs::File;
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// このアプリで扱う音声の標本化周波数
pub const SAMPLE_RATE: u32 = 16_000;

/// 追記しながら書ける WAV ライター。録音中に落ちても読めるよう、`checkpoint` でヘッダーの長さを更新できる。
pub struct WavWriter {
    file: BufWriter<File>,
    samples: u64,
    path: PathBuf,
}

impl WavWriter {
    pub fn create(path: &Path) -> Result<Self> {
        let file = File::create(path).with_context(|| format!("{} を作れません", path.display()))?;
        let mut w = WavWriter { file: BufWriter::new(file), samples: 0, path: path.to_path_buf() };
        w.file.write_all(&header_bytes(0))?;
        Ok(w)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 書き込んだ標本数
    pub fn samples(&self) -> u64 {
        self.samples
    }

    pub fn write_f32(&mut self, data: &[f32]) -> Result<()> {
        let mut buf = Vec::with_capacity(data.len() * 2);
        for &x in data {
            buf.extend_from_slice(&f32_to_i16(x).to_le_bytes());
        }
        self.file.write_all(&buf)?;
        self.samples += data.len() as u64;
        Ok(())
    }

    /// 無音を `n` 標本ぶん書く
    pub fn write_silence(&mut self, n: usize) -> Result<()> {
        const CHUNK: usize = 16_000;
        let zeros = vec![0u8; CHUNK * 2];
        let mut left = n;
        while left > 0 {
            let k = left.min(CHUNK);
            self.file.write_all(&zeros[..k * 2])?;
            left -= k;
        }
        self.samples += n as u64;
        Ok(())
    }

    /// ここまでの長さをヘッダーに反映してディスクへ流す（録音が途中で止まっても再生できるように）
    pub fn checkpoint(&mut self) -> Result<()> {
        self.file.flush()?;
        let header = header_bytes(self.samples);
        let f = self.file.get_mut();
        f.seek(SeekFrom::Start(0))?;
        f.write_all(&header)?;
        f.seek(SeekFrom::End(0))?;
        f.flush()?;
        Ok(())
    }

    pub fn finalize(mut self) -> Result<u64> {
        self.checkpoint()?;
        Ok(self.samples)
    }
}

fn f32_to_i16(x: f32) -> i16 {
    (x.clamp(-1.0, 1.0) * 32767.0).round() as i16
}

fn header_bytes(samples: u64) -> [u8; 44] {
    let data_len = (samples * 2).min(u32::MAX as u64 - 36) as u32;
    let mut h = [0u8; 44];
    h[0..4].copy_from_slice(b"RIFF");
    h[4..8].copy_from_slice(&(36 + data_len).to_le_bytes());
    h[8..12].copy_from_slice(b"WAVE");
    h[12..16].copy_from_slice(b"fmt ");
    h[16..20].copy_from_slice(&16u32.to_le_bytes());
    h[20..22].copy_from_slice(&1u16.to_le_bytes()); // PCM
    h[22..24].copy_from_slice(&1u16.to_le_bytes()); // モノラル
    h[24..28].copy_from_slice(&SAMPLE_RATE.to_le_bytes());
    h[28..32].copy_from_slice(&(SAMPLE_RATE * 2).to_le_bytes());
    h[32..34].copy_from_slice(&2u16.to_le_bytes());
    h[34..36].copy_from_slice(&16u16.to_le_bytes());
    h[36..40].copy_from_slice(b"data");
    h[40..44].copy_from_slice(&data_len.to_le_bytes());
    h
}

/// 読み込んだ WAV の情報
#[derive(Debug, Clone, Copy)]
pub struct WavInfo {
    pub sample_rate: u32,
    pub channels: u16,
    pub bits: u16,
    /// data チャンクの先頭のバイト位置
    pub data_offset: u64,
    /// data チャンクのバイト数（ファイルの実際の長さを上限にする）
    pub data_len: u64,
}

impl WavInfo {
    /// フレーム数（チャンネルをまとめて 1 と数える）
    pub fn frames(&self) -> u64 {
        self.data_len / (self.channels as u64 * (self.bits as u64 / 8)).max(1)
    }
}

pub fn read_info(f: &mut File) -> Result<WavInfo> {
    let total = f.metadata()?.len();
    f.seek(SeekFrom::Start(0))?;
    let mut head = [0u8; 12];
    f.read_exact(&mut head).context("WAV のヘッダーを読めません")?;
    if &head[0..4] != b"RIFF" || &head[8..12] != b"WAVE" {
        bail!("WAV ではありません");
    }
    let (mut rate, mut ch, mut bits, mut fmt_tag) = (0u32, 0u16, 0u16, 0u16);
    let mut pos = 12u64;
    loop {
        if pos + 8 > total {
            bail!("data チャンクが見つかりません");
        }
        f.seek(SeekFrom::Start(pos))?;
        let mut ck = [0u8; 8];
        f.read_exact(&mut ck)?;
        let size = u32::from_le_bytes([ck[4], ck[5], ck[6], ck[7]]) as u64;
        let body = pos + 8;
        match &ck[0..4] {
            b"fmt " => {
                let mut b = [0u8; 16];
                f.read_exact(&mut b)?;
                fmt_tag = u16::from_le_bytes([b[0], b[1]]);
                ch = u16::from_le_bytes([b[2], b[3]]);
                rate = u32::from_le_bytes([b[4], b[5], b[6], b[7]]);
                bits = u16::from_le_bytes([b[14], b[15]]);
            }
            b"data" => {
                if fmt_tag != 1 && fmt_tag != 0xFFFE || bits != 16 || ch == 0 {
                    bail!("16bit PCM の WAV だけ読めます（形式 {fmt_tag}、{bits}bit）");
                }
                // 録音の途中で止まったファイルは data の長さが 0 や過大なことがあるので、実ファイルの長さで切る
                let avail = total.saturating_sub(body);
                let len = if size == 0 || size > avail { avail } else { size };
                return Ok(WavInfo { sample_rate: rate, channels: ch, bits, data_offset: body, data_len: len });
            }
            _ => {}
        }
        pos = body + size + (size & 1);
    }
}

/// 標本 `start..end`（16kHz モノラルの WAV 前提）を f32 で読む。範囲が長さを超えたら切り詰める。
pub fn read_range(path: &Path, start: u64, end: u64) -> Result<Vec<f32>> {
    let mut f = File::open(path).with_context(|| format!("{} を開けません", path.display()))?;
    let info = read_info(&mut f)?;
    if info.channels != 1 || info.sample_rate != SAMPLE_RATE {
        bail!("16kHz モノラルの WAV が必要です（{}Hz・{}ch）", info.sample_rate, info.channels);
    }
    let total = info.frames();
    let s = start.min(total);
    let e = end.min(total).max(s);
    f.seek(SeekFrom::Start(info.data_offset + s * 2))?;
    let mut bytes = vec![0u8; ((e - s) * 2) as usize];
    f.read_exact(&mut bytes)?;
    Ok(bytes.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0).collect())
}

/// 全体を読む。複数チャンネルなら平均してモノラルにする。標本化周波数は 16kHz のみ受け付ける。
pub fn read_all_mono16k(path: &Path, max_seconds: Option<f64>) -> Result<Vec<f32>> {
    let mut f = File::open(path).with_context(|| format!("{} を開けません", path.display()))?;
    let info = read_info(&mut f)?;
    if info.sample_rate != SAMPLE_RATE {
        bail!("16kHz の WAV だけ読めます（{}Hz）", info.sample_rate);
    }
    let mut frames = info.frames();
    if let Some(s) = max_seconds {
        frames = frames.min((s * SAMPLE_RATE as f64) as u64);
    }
    f.seek(SeekFrom::Start(info.data_offset))?;
    let ch = info.channels as usize;
    let mut bytes = vec![0u8; frames as usize * ch * 2];
    f.read_exact(&mut bytes)?;
    let out = bytes
        .chunks_exact(ch * 2)
        .map(|fr| {
            let sum: f32 = fr.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0).sum();
            sum / ch as f32
        })
        .collect();
    Ok(out)
}

/// WAV の長さ（標本数）。ヘッダーだけ読む。
pub fn sample_count(path: &Path) -> Result<u64> {
    let mut f = File::open(path)?;
    Ok(read_info(&mut f)?.frames())
}

/// 2 本の WAV（16kHz モノラル）を足し合わせて `out` に書く。長いほうに合わせ、足りない側は無音扱い。
/// 足した結果が範囲を超えたら 2 で割らず頭打ちにする（会話では同時に大きく鳴ることが少ないため）。
pub fn mix_files(a: &Path, b: &Path, out: &Path) -> Result<u64> {
    let na = sample_count(a)?;
    let nb = sample_count(b)?;
    let total = na.max(nb);
    let mut w = WavWriter::create(out)?;
    const BLOCK: u64 = 16_000 * 10;
    let mut pos = 0;
    while pos < total {
        let end = (pos + BLOCK).min(total);
        let xa = read_range(a, pos, end)?;
        let xb = read_range(b, pos, end)?;
        let n = (end - pos) as usize;
        let mixed: Vec<f32> = (0..n)
            .map(|i| xa.get(i).copied().unwrap_or(0.0) + xb.get(i).copied().unwrap_or(0.0))
            .collect();
        w.write_f32(&mixed)?;
        pos = end;
    }
    w.finalize()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("notate-test-{}-{}", std::process::id(), name));
        let _ = std::fs::remove_file(&d);
        d
    }

    #[test]
    fn 書いて読むと同じ長さと値になる() {
        let p = tmp("rw.wav");
        let mut w = WavWriter::create(&p).unwrap();
        w.write_f32(&[0.0, 0.5, -0.5, 1.0]).unwrap();
        w.write_silence(3).unwrap();
        assert_eq!(w.finalize().unwrap(), 7);
        let x = read_all_mono16k(&p, None).unwrap();
        assert_eq!(x.len(), 7);
        assert!((x[1] - 0.5).abs() < 1e-3 && (x[2] + 0.5).abs() < 1e-3 && x[3] > 0.999);
        assert_eq!(&x[4..], &[0.0, 0.0, 0.0]);
        assert_eq!(sample_count(&p).unwrap(), 7);
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn ヘッダーは四十四バイトで一万六千ヘルツのモノラル十六ビット() {
        let h = header_bytes(100);
        assert_eq!(&h[0..4], b"RIFF");
        assert_eq!(u32::from_le_bytes([h[24], h[25], h[26], h[27]]), 16_000);
        assert_eq!(u16::from_le_bytes([h[22], h[23]]), 1);
        assert_eq!(u16::from_le_bytes([h[34], h[35]]), 16);
        assert_eq!(u32::from_le_bytes([h[40], h[41], h[42], h[43]]), 200);
        assert_eq!(u32::from_le_bytes([h[4], h[5], h[6], h[7]]), 236);
    }

    #[test]
    fn 範囲読みは長さを超えても切り詰める() {
        let p = tmp("range.wav");
        let mut w = WavWriter::create(&p).unwrap();
        w.write_f32(&vec![0.25; 100]).unwrap();
        w.finalize().unwrap();
        assert_eq!(read_range(&p, 10, 50).unwrap().len(), 40);
        assert_eq!(read_range(&p, 90, 500).unwrap().len(), 10);
        assert_eq!(read_range(&p, 500, 600).unwrap().len(), 0);
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn チェックポイントだけでも読める() {
        let p = tmp("ck.wav");
        let mut w = WavWriter::create(&p).unwrap();
        w.write_f32(&vec![0.1; 1000]).unwrap();
        w.checkpoint().unwrap();
        // finalize せずに（落ちた想定で）読む
        assert_eq!(sample_count(&p).unwrap(), 1000);
        drop(w);
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn 混ぜると長いほうの長さで足し算になる() {
        let (a, b, o) = (tmp("a.wav"), tmp("b.wav"), tmp("o.wav"));
        let mut wa = WavWriter::create(&a).unwrap();
        wa.write_f32(&vec![0.2; 100]).unwrap();
        wa.finalize().unwrap();
        let mut wb = WavWriter::create(&b).unwrap();
        wb.write_f32(&vec![0.3; 150]).unwrap();
        wb.finalize().unwrap();
        assert_eq!(mix_files(&a, &b, &o).unwrap(), 150);
        let x = read_all_mono16k(&o, None).unwrap();
        assert!((x[0] - 0.5).abs() < 1e-3);
        assert!((x[120] - 0.3).abs() < 1e-3);
        for p in [a, b, o] {
            let _ = std::fs::remove_file(p);
        }
    }
}
