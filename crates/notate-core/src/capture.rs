//! WASAPI でマイク（自分）と PC の音（相手、ループバック）を別々に拾う。
//! どちらも 16kHz モノラルの f32 にして `TrackMsg` で送る。

use crate::track::TrackMsg;
use crate::transcript::Speaker;
use anyhow::{anyhow, bail, Result};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::{Duration, Instant};
use wasapi::{AudioClient, DeviceEnumerator, Direction, SampleType, StreamMode, WaveFormat};

use crate::resample::ToMono16k;
use crate::wav::SAMPLE_RATE;

/// 入力の形（Windows に 16kHz モノラルへ変換させられたときは `convert` が不要）
struct InputFormat {
    rate: u32,
    channels: u16,
    bits: u16,
    float: bool,
    needs_convert: bool,
}

fn we<E: std::fmt::Display>(e: E) -> anyhow::Error {
    anyhow!("{e}")
}

/// 既定のデバイスを開く。まず Windows に 16kHz モノラルへ変換してもらい、だめなら機器の形式で開いて自分で変換する。
fn open_client(speaker: Speaker) -> Result<(AudioClient, InputFormat)> {
    // マイクは入力デバイス、PC の音は出力デバイスをループバックで開く
    let dir = if speaker == Speaker::Me { Direction::Capture } else { Direction::Render };
    let enumerator = DeviceEnumerator::new().map_err(we)?;
    let device = enumerator.get_default_device(dir).map_err(we)?;

    let want = WaveFormat::new(32, 32, SampleType::Float, SAMPLE_RATE as usize, 1, None);
    let mode = StreamMode::PollingShared { autoconvert: true, buffer_duration_hns: 10_000_000 };
    let mut client = device.get_iaudioclient().map_err(we)?;
    if client.initialize_client(&want, Direction::Capture, mode, None).is_ok() {
        return Ok((client, InputFormat { rate: SAMPLE_RATE, channels: 1, bits: 32, float: true, needs_convert: false }));
    }

    // 作り直し: 機器の標準の形式で開く
    let mut client = device.get_iaudioclient().map_err(we)?;
    let fmt = client.get_mixformat().map_err(we)?;
    let float = matches!(fmt.get_subformat(), Ok(SampleType::Float));
    let bits = fmt.get_bitspersample();
    if !(float && bits == 32) && !(!float && (bits == 16 || bits == 32)) {
        bail!("対応していない音の形式です（{bits}bit・{}）", if float { "float" } else { "整数" });
    }
    client.initialize_client(&fmt, Direction::Capture, mode_no_convert(), None).map_err(we)?;
    Ok((
        client,
        InputFormat {
            rate: fmt.get_samplespersec(),
            channels: fmt.get_nchannels(),
            bits,
            float,
            needs_convert: true,
        },
    ))
}

fn mode_no_convert() -> StreamMode {
    StreamMode::PollingShared { autoconvert: false, buffer_duration_hns: 10_000_000 }
}

/// `stop` が立つまで拾い続ける。デバイスを開けないときは `Err`。
pub fn run_capture(speaker: Speaker, start: Instant, stop: Arc<AtomicBool>, tx: Sender<TrackMsg>) -> Result<()> {
    let _ = wasapi::initialize_mta();
    let (client, fmt) = open_client(speaker)?;
    let cap = client.get_audiocaptureclient().map_err(we)?;
    client.start_stream().map_err(we)?;

    let mut conv = ToMono16k::new(fmt.rate, fmt.channels);
    let mut raw: std::collections::VecDeque<u8> = std::collections::VecDeque::new();
    let bytes_per_sample = (fmt.bits / 8) as usize;

    let result = (|| -> Result<()> {
        while !stop.load(Ordering::Relaxed) {
            loop {
                match cap.get_next_packet_size().map_err(we)? {
                    Some(n) if n > 0 => {
                        cap.read_from_device_to_deque(&mut raw).map_err(we)?;
                    }
                    _ => break,
                }
            }
            let elapsed = start.elapsed().as_secs_f64();
            if raw.is_empty() {
                let _ = tx.send(TrackMsg::Idle { elapsed });
            } else {
                let bytes = raw.make_contiguous();
                let usable = bytes.len() / bytes_per_sample * bytes_per_sample;
                let floats: Vec<f32> = if fmt.float {
                    bytes[..usable].chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect()
                } else if fmt.bits == 16 {
                    bytes[..usable].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0).collect()
                } else {
                    bytes[..usable]
                        .chunks_exact(4)
                        .map(|b| i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2_147_483_648.0)
                        .collect()
                };
                raw.drain(..usable);
                let samples = if fmt.needs_convert {
                    let mut out = Vec::with_capacity(floats.len() / 2);
                    conv.push(&floats, &mut out);
                    out
                } else {
                    floats
                };
                if !samples.is_empty() {
                    let _ = tx.send(TrackMsg::Data { elapsed, samples });
                }
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        Ok(())
    })();
    let _ = client.stop_stream();
    result
}
