//! WASAPI でマイク（自分）と PC の音（相手、ループバック）を別々に拾う。
//! どちらも 16kHz モノラルの f32 にして `TrackMsg` で送る。

use crate::track::TrackMsg;
use crate::transcript::Speaker;
use anyhow::{anyhow, bail, Result};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::{Duration, Instant};
use serde::Serialize;
use wasapi::{AudioClient, DeviceEnumerator, DeviceState, Direction, SampleType, StreamMode, WaveFormat};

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

/// 音声デバイス（入力のマイク、または出力のスピーカー）の情報。画面の選択欄に出す
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct InputDevice {
    /// WASAPI のデバイス ID
    pub id: String,
    /// 表示名
    pub name: String,
    /// Windows の既定か
    pub is_default: bool,
}

/// 出力デバイス（スピーカー）の情報。形は入力と同じ
pub type OutputDevice = InputDevice;

fn list_devices(dir: Direction) -> Result<Vec<InputDevice>> {
    let _ = wasapi::initialize_mta();
    let enumerator = DeviceEnumerator::new().map_err(we)?;
    let default_id = enumerator.get_default_device(dir).ok().and_then(|d| d.get_id().ok());
    let col = enumerator.get_device_collection(dir).map_err(we)?;
    let mut out = Vec::new();
    for dev in &col {
        let Ok(dev) = dev else { continue };
        if !matches!(dev.get_state(), Ok(DeviceState::Active)) {
            continue;
        }
        let Ok(id) = dev.get_id() else { continue };
        let name = dev.get_friendlyname().unwrap_or_else(|_| "（名前を取得できません）".into());
        let is_default = default_id.as_deref() == Some(id.as_str());
        out.push(InputDevice { id, name, is_default });
    }
    Ok(out)
}

/// 有効な入力デバイスの一覧。COM を使うので、呼ぶスレッドで MTA を初期化する。
pub fn list_input_devices() -> Result<Vec<InputDevice>> {
    list_devices(Direction::Capture)
}

/// 有効な出力デバイスの一覧（ループバックで録れる元）。
pub fn list_output_devices() -> Result<Vec<OutputDevice>> {
    list_devices(Direction::Render)
}

/// 録音に使うデバイスの選び方
#[derive(Clone)]
pub struct CaptureOptions {
    /// マイクのデバイス ID。空なら Windows の既定
    pub mic_device_id: String,
    /// 保存した表示名（案内文用）
    pub mic_device_name: String,
    /// PC の音を録る出力デバイスの ID。空なら Windows の既定の出力
    pub out_device_id: String,
    /// 保存した出力の表示名（案内文用）
    pub out_device_name: String,
    /// 選んだデバイスが見つからず既定に戻したときなどの知らせ先
    pub notify: Arc<dyn Fn(String) + Send + Sync>,
}

impl CaptureOptions {
    /// 既定のマイクと既定の出力を使い、知らせはログに出すだけ
    pub fn default_mic() -> Self {
        CaptureOptions {
            mic_device_id: String::new(),
            mic_device_name: String::new(),
            out_device_id: String::new(),
            out_device_name: String::new(),
            notify: Arc::new(|m| eprintln!("[notate] {m}")),
        }
    }
}

/// 開くデバイスを選ぶ。設定の ID を優先し、見つからない・無効なら既定に戻して知らせる。
/// マイクは入力デバイス、PC の音は出力デバイスのループバック。
fn pick_device(enumerator: &DeviceEnumerator, speaker: Speaker, opts: &CaptureOptions) -> Result<wasapi::Device> {
    let (dir, id, name, what, default_what) = if speaker == Speaker::Me {
        (Direction::Capture, opts.mic_device_id.trim(), opts.mic_device_name.as_str(), "マイク", "既定のマイク")
    } else {
        (Direction::Render, opts.out_device_id.trim(), opts.out_device_name.as_str(), "出力", "既定の出力")
    };
    if !id.is_empty() {
        let chosen = enumerator
            .get_device(id)
            .ok()
            .filter(|d| matches!(d.get_state(), Ok(DeviceState::Active)))
            // 入力と出力の ID を取り違えていないか（向きが違うデバイスは使わない）
            .filter(|d| d.get_direction() == dir);
        match chosen {
            Some(d) => return Ok(d),
            None => {
                let label = if name.is_empty() { id } else { name };
                (opts.notify)(format!("選んだ{what}「{label}」が見つからないので、Windows の{default_what}で録音します"));
            }
        }
    }
    enumerator.get_default_device(dir).map_err(we)
}

/// デバイスを開く。まず Windows に 16kHz モノラルへ変換してもらい、だめなら機器の形式で開いて自分で変換する。
fn open_client(speaker: Speaker, opts: &CaptureOptions) -> Result<(AudioClient, InputFormat)> {
    let enumerator = DeviceEnumerator::new().map_err(we)?;
    let device = pick_device(&enumerator, speaker, opts)?;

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
    run_capture_with(speaker, start, stop, tx, &CaptureOptions::default_mic())
}

/// デバイスの選び方を指定して拾う。
pub fn run_capture_with(
    speaker: Speaker,
    start: Instant,
    stop: Arc<AtomicBool>,
    tx: Sender<TrackMsg>,
    opts: &CaptureOptions,
) -> Result<()> {
    let _ = wasapi::initialize_mta();
    let (client, fmt) = open_client(speaker, opts)?;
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
