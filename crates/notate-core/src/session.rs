//! 録音 1 回ぶんの流れ: 録音 → その場の文字起こし（Nano）→ 保存 → 作り直し（2B）。
//!
//! デバイスとモデルは差し替えられるようにしてあり（`CaptureFn`・`ModelLoader`）、
//! 画面側（Tauri）は `EventSink` でイベントを受け取る。

use crate::asr::{ModelLoader, Transcriber};
use crate::library;
use crate::track::{run_track, AsrJob, SegRange, TrackMsg, TrackProcessor};
use crate::transcript::{assign_stars, sort_lines, Line, RecordingMeta, Speaker};
use crate::vad::VadConfig;
use crate::wav::{self, SAMPLE_RATE};
use anyhow::{anyhow, Result};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Instant;

/// 画面へ知らせる出来事
#[derive(Debug, Clone)]
pub enum Event {
    /// その場の文字起こしが 1 行できた
    Live(Line),
    /// 状態が変わった（`recording` / `finishing` / `refining` / `idle`）
    Phase { id: String, phase: &'static str, message: String },
    /// 作り直しの進み具合
    RefineProgress { id: String, done: usize, total: usize },
    /// meta.json を書いた（一覧を読み直してよい）
    Saved { id: String },
    /// 続けられるが知らせたいこと
    Warning(String),
}

pub trait EventSink: Send + Sync {
    fn emit(&self, event: Event);
}

/// 音を拾って `TrackMsg` を送り続ける関数。`stop` が立つまで戻らない。
/// 話者はどちらのトラックか（自分＝マイク、相手＝PC の音）。
pub type CaptureFn = Arc<dyn Fn(Speaker, Instant, Arc<AtomicBool>, Sender<TrackMsg>) -> Result<()> + Send + Sync>;

pub struct SessionConfig {
    pub root: PathBuf,
    /// 録音を入れるフォルダ（保存先ルートからの相対パス。空ならルート直下）
    pub folder: String,
    pub nano_model: String,
    pub big_model: String,
    pub live_threads: u32,
    pub final_threads: u32,
    pub loader: Arc<dyn ModelLoader>,
    pub sink: Arc<dyn EventSink>,
    pub capture: CaptureFn,
    pub vad: VadConfig,
}

/// 録音中のもの
pub struct RecordingSession {
    id: String,
    dir: PathBuf,
    started_at: String,
    start: Instant,
    stop: Arc<AtomicBool>,
    stars: Arc<Mutex<Vec<u64>>>,
    cfg: Arc<SessionConfig>,
    captures: Vec<JoinHandle<()>>,
    track_txs: Vec<Sender<TrackMsg>>,
    tracks: Vec<JoinHandle<Result<(Vec<SegRange>, u64)>>>,
    asr: JoinHandle<Vec<Line>>,
}

impl RecordingSession {
    pub fn start(cfg: SessionConfig) -> Result<RecordingSession> {
        let now = chrono::Local::now().naive_local();
        let (id, dir) = library::create_recording_dir_in(&cfg.root, &cfg.folder, now)?;
        let started_at = now.format("%Y-%m-%d %H:%M:%S").to_string();
        let cfg = Arc::new(cfg);
        let stop = Arc::new(AtomicBool::new(false));
        let start = Instant::now();

        // その場の文字起こし。モデルは最初に 1 回だけ読む
        let (asr_tx, asr_rx) = channel::<AsrJob>();
        let live_cfg = cfg.clone();
        let asr = thread::Builder::new().name("asr-live".into()).spawn(move || live_worker(live_cfg, asr_rx))?;

        let mut captures = Vec::new();
        let mut track_txs = Vec::new();
        let mut tracks = Vec::new();
        for (speaker, file) in [(Speaker::Me, "mic.wav"), (Speaker::Other, "system.wav")] {
            let (tx, rx) = channel::<TrackMsg>();
            let proc = TrackProcessor::new(speaker, &dir.join(file), cfg.vad.clone(), Some(asr_tx.clone()))?;
            tracks.push(thread::Builder::new().name(format!("track-{file}")).spawn(move || run_track(rx, proc))?);
            track_txs.push(tx.clone());

            let (cap, stop2, sink) = (cfg.capture.clone(), stop.clone(), cfg.sink.clone());
            captures.push(thread::Builder::new().name(format!("capture-{file}")).spawn(move || {
                if let Err(e) = cap(speaker, start, stop2.clone(), tx.clone()) {
                    sink.emit(Event::Warning(format!("{}の録音を続けられません: {e}", speaker.label())));
                    // 無音のまま時刻だけ進めて、2 本の長さをそろえる
                    while !stop2.load(Ordering::Relaxed) {
                        thread::sleep(std::time::Duration::from_millis(100));
                        let _ = tx.send(TrackMsg::Idle { elapsed: start.elapsed().as_secs_f64() });
                    }
                }
            })?);
        }
        drop(asr_tx);

        cfg.sink.emit(Event::Phase { id: id.clone(), phase: "recording", message: "録音中".into() });
        Ok(RecordingSession {
            id,
            dir,
            started_at,
            start,
            stop,
            stars: Arc::new(Mutex::new(Vec::new())),
            cfg,
            captures,
            track_txs,
            tracks,
            asr,
        })
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn elapsed_ms(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }

    /// 今の時刻に★を付ける。付けた★の数を返す。
    pub fn mark_star(&self) -> usize {
        let mut s = self.stars.lock().unwrap();
        s.push(self.elapsed_ms());
        s.len()
    }

    /// 録音を止め、別スレッドで保存と作り直しまで進める（すぐ戻る）。
    pub fn stop(self) -> JoinHandle<()> {
        thread::Builder::new()
            .name("finalize".into())
            .spawn(move || {
                let id = self.id.clone();
                let sink = self.cfg.sink.clone();
                if let Err(e) = self.finalize() {
                    sink.emit(Event::Warning(format!("録音の保存でエラー: {e:#}")));
                    sink.emit(Event::Phase { id, phase: "idle", message: "エラーで終了".into() });
                }
            })
            .expect("終了処理のスレッドを作れません")
    }

    fn finalize(self) -> Result<()> {
        let RecordingSession { id, dir, started_at, start, stop, stars, cfg, captures, track_txs, tracks, asr } = self;
        let sink = cfg.sink.clone();
        sink.emit(Event::Phase { id: id.clone(), phase: "finishing", message: "録音を保存しています".into() });

        stop.store(true, Ordering::Relaxed);
        for c in captures {
            let _ = c.join();
        }
        let total = start.elapsed().as_secs_f64();
        for tx in &track_txs {
            let _ = tx.send(TrackMsg::Finish { elapsed: total });
        }
        drop(track_txs);

        let mut ranges: Vec<SegRange> = Vec::new();
        let mut samples = 0u64;
        for t in tracks {
            let (r, n) = t.join().map_err(|_| anyhow!("音の処理スレッドが異常終了しました"))??;
            ranges.extend(r);
            samples = samples.max(n);
        }
        sink.emit(Event::Phase { id: id.clone(), phase: "finishing", message: "文字起こしの残りを処理しています".into() });
        let mut lines = asr.join().unwrap_or_default();
        sort_lines(&mut lines);

        // 聞き直し用の 2 本を混ぜた音
        if let Err(e) = wav::mix_files(&dir.join("mic.wav"), &dir.join("system.wav"), &dir.join("mix.wav")) {
            sink.emit(Event::Warning(format!("mix.wav を作れませんでした: {e:#}")));
        }

        let stars_ms = stars.lock().unwrap().clone();
        assign_stars(&mut lines, &stars_ms);
        let mut meta = RecordingMeta {
            version: 1,
            title: String::new(),
            id: id.clone(),
            started_at,
            duration_ms: samples * 1000 / SAMPLE_RATE as u64,
            model: "nano".into(),
            refine: "none".into(),
            stars_ms,
            other_names: Vec::new(),
            lines,
        };
        library::save_meta(&dir, &meta)?;
        sink.emit(Event::Saved { id: id.clone() });

        refine(&cfg, &dir, &mut meta, &ranges);
        sink.emit(Event::Phase { id, phase: "idle", message: "完了".into() });
        Ok(())
    }
}

/// 録音中の文字起こし係。区間が確定するたびに文字にして画面へ送る。
fn live_worker(cfg: Arc<SessionConfig>, rx: std::sync::mpsc::Receiver<AsrJob>) -> Vec<Line> {
    let mut lines = Vec::new();
    let mut model: Option<Box<dyn Transcriber>> = match cfg.loader.load(&cfg.nano_model, cfg.live_threads) {
        Ok(m) => Some(m),
        Err(e) => {
            cfg.sink.emit(Event::Warning(format!("その場の文字起こしは使えません（録音は続けます）: {e:#}")));
            None
        }
    };
    while let Ok(job) = rx.recv() {
        let Some(m) = model.as_mut() else { continue };
        match m.transcribe(&job.samples) {
            Ok(text) if !text.trim().is_empty() => {
                let line = Line {
                    start_ms: job.start * 1000 / SAMPLE_RATE as u64,
                    end_ms: job.end * 1000 / SAMPLE_RATE as u64,
                    speaker: job.speaker,
                    text,
                    star: false,
                    edited: false,
                    other_no: None,
                };
                cfg.sink.emit(Event::Live(line.clone()));
                lines.push(line);
            }
            Ok(_) => {}
            Err(e) => cfg.sink.emit(Event::Warning(format!("文字起こしに失敗した区間があります: {e:#}"))),
        }
    }
    // ここで Nano はメモリから下ろされる（作り直しの前）
    drop(model);
    lines
}

/// 2B で同じ区切りを文字にし直し、本文を置き換える。読み込めなければ Nano の結果のまま。
/// 本文を置き換えるので、本人が直した行（`RecordingMeta::edited_count`）があるときは、
/// 呼ぶ側が先にユーザーへ確認すること（今は録音直後にだけ呼ぶので、直した行はまだ無い）。
pub fn refine(cfg: &SessionConfig, dir: &Path, meta: &mut RecordingMeta, ranges: &[SegRange]) {
    refine_with(&*cfg.loader, &cfg.big_model, cfg.final_threads, &cfg.sink, dir, meta, ranges)
}

/// 保存済みの録音の行から、作り直しの区間を作る（行の時刻がそのまま区間。話者の音声ファイルは `Speaker` で決まる）。
/// 空の行も区間に含める（作り直しで文字が出る可能性があるため）。
pub fn ranges_from_lines(meta: &RecordingMeta) -> Vec<SegRange> {
    let rate = SAMPLE_RATE as u64;
    meta.lines
        .iter()
        .filter(|l| l.end_ms > l.start_ms)
        .map(|l| SegRange { speaker: l.speaker, start: l.start_ms * rate / 1000, end: l.end_ms * rate / 1000 })
        .collect()
}

/// `refine` の本体。録音の直後以外（手動の作り直し）からも呼べるよう、設定ではなく部品を受け取る。
pub fn refine_with(
    loader: &dyn ModelLoader,
    big_model: &str,
    final_threads: u32,
    sink: &Arc<dyn EventSink>,
    dir: &Path,
    meta: &mut RecordingMeta,
    ranges: &[SegRange],
) {
    let id = meta.id.clone();
    if ranges.is_empty() {
        meta.refine = "done".into();
        let _ = library::save_meta(dir, meta);
        return;
    }
    sink.emit(Event::Phase { id: id.clone(), phase: "refining", message: "大きいモデルを読み込んでいます".into() });
    let mut model = match loader.load(big_model, final_threads) {
        Ok(m) => m,
        Err(e) => {
            sink.emit(Event::Warning(format!("作り直し用のモデルを読めなかったので、その場の結果のままにします: {e:#}")));
            meta.refine = "failed".into();
            let _ = library::save_meta(dir, meta);
            sink.emit(Event::Saved { id });
            return;
        }
    };
    let mut ordered: Vec<SegRange> = ranges.to_vec();
    ordered.sort_by_key(|r| (r.start, r.speaker == Speaker::Other));
    let total = ordered.len();
    let mut lines = Vec::new();
    let mut failed = 0usize;
    for (i, r) in ordered.iter().enumerate() {
        sink.emit(Event::RefineProgress { id: id.clone(), done: i, total });
        let pcm = match wav::read_range(&dir.join(r.speaker.track_file()), r.start, r.end) {
            Ok(p) => p,
            Err(e) => {
                failed += 1;
                sink.emit(Event::Warning(format!("区間を読めませんでした: {e:#}")));
                continue;
            }
        };
        match model.transcribe(&pcm) {
            Ok(text) if !text.trim().is_empty() => lines.push(Line {
                start_ms: r.start * 1000 / SAMPLE_RATE as u64,
                end_ms: r.end * 1000 / SAMPLE_RATE as u64,
                speaker: r.speaker,
                text,
                star: false,
                edited: false,
                other_no: None,
            }),
            Ok(_) => {}
            Err(e) => {
                failed += 1;
                sink.emit(Event::Warning(format!("作り直しに失敗した区間があります: {e:#}")));
            }
        }
    }
    sink.emit(Event::RefineProgress { id: id.clone(), done: total, total });
    if failed == total {
        meta.refine = "failed".into();
    } else {
        sort_lines(&mut lines);
        assign_stars(&mut lines, &meta.stars_ms);
        meta.lines = lines;
        // 行が入れ替わるので、相手の話者の区別は消える（やり直してもらう）
        meta.other_names.clear();
        meta.model = "2b".into();
        meta.refine = "done".into();
    }
    if let Err(e) = library::save_meta(dir, meta) {
        sink.emit(Event::Warning(format!("作り直しの結果を保存できませんでした: {e:#}")));
    }
    sink.emit(Event::Saved { id });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 区間の長さを文字数にして返す偽のモデル
    struct FakeModel(&'static str);
    impl Transcriber for FakeModel {
        fn transcribe(&mut self, pcm: &[f32]) -> Result<String> {
            Ok(format!("{}{:.1}秒", self.0, pcm.len() as f32 / 16_000.0))
        }
    }
    struct FakeLoader {
        fail_big: bool,
    }
    impl ModelLoader for FakeLoader {
        fn load(&self, path: &str, _t: u32) -> Result<Box<dyn Transcriber>> {
            if path == "nano" {
                Ok(Box::new(FakeModel("N:")))
            } else if self.fail_big {
                Err(anyhow!("読めない"))
            } else {
                Ok(Box::new(FakeModel("B:")))
            }
        }
    }
    #[derive(Default)]
    struct Collect(Mutex<Vec<Event>>);
    impl EventSink for Collect {
        fn emit(&self, e: Event) {
            self.0.lock().unwrap().push(e);
        }
    }

    fn tone(sec: f32) -> Vec<f32> {
        (0..(sec * 16_000.0) as usize)
            .map(|i| 0.2 * (2.0 * std::f32::consts::PI * 220.0 * i as f32 / 16_000.0).sin())
            .collect()
    }

    /// 偽の録音: マイクは 0.5〜1.5 秒に声、PC の音は 1.5〜2.5 秒に声（マイクは無音も送り続け、PC の音は声の間だけ送る）。
    /// 実時間で 0.1 秒ずつ進め、2.5 秒ぶん送ってから止まるのを待つ。
    fn fake_capture() -> CaptureFn {
        Arc::new(move |speaker, start, stop, tx| {
            let voice_at = if speaker == Speaker::Me { 0.5 } else { 1.5 };
            for step in 1..=25 {
                thread::sleep(std::time::Duration::from_millis(100));
                let t = step as f64 * 0.1;
                let elapsed = start.elapsed().as_secs_f64();
                let in_voice = t > voice_at + 1e-9 && t <= voice_at + 1.0 + 1e-9;
                if in_voice {
                    tx.send(TrackMsg::Data { elapsed, samples: tone(0.1) }).unwrap();
                } else if speaker == Speaker::Me {
                    tx.send(TrackMsg::Data { elapsed, samples: vec![0.0; 1600] }).unwrap();
                } else {
                    tx.send(TrackMsg::Idle { elapsed }).unwrap();
                }
            }
            while !stop.load(Ordering::Relaxed) {
                thread::sleep(std::time::Duration::from_millis(10));
            }
            Ok(())
        })
    }

    fn cfg(root: &Path, sink: Arc<Collect>, fail_big: bool) -> SessionConfig {
        SessionConfig {
            root: root.to_path_buf(),
            folder: String::new(),
            nano_model: "nano".into(),
            big_model: "big".into(),
            live_threads: 1,
            final_threads: 1,
            loader: Arc::new(FakeLoader { fail_big }),
            sink,
            capture: fake_capture(),
            vad: VadConfig::default(),
        }
    }

    fn root(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("notate-sess-{}-{}", std::process::id(), name));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn 録音から作り直しまで通る() {
        let r = root("full");
        let sink = Arc::new(Collect::default());
        let s = RecordingSession::start(cfg(&r, sink.clone(), false)).unwrap();
        thread::sleep(std::time::Duration::from_millis(200));
        assert_eq!(s.mark_star(), 1);
        thread::sleep(std::time::Duration::from_millis(2500));
        let id = s.id().to_string();
        s.stop().join().unwrap();

        let dir = r.join(&id);
        for f in ["mic.wav", "system.wav", "mix.wav", "meta.json", "transcript.md"] {
            assert!(dir.join(f).is_file(), "{f} がありません");
        }
        // 2 本とも同じ長さ
        let a = wav::sample_count(&dir.join("mic.wav")).unwrap();
        let b = wav::sample_count(&dir.join("system.wav")).unwrap();
        assert_eq!(a, b);
        assert_eq!(wav::sample_count(&dir.join("mix.wav")).unwrap(), a);
        let meta = library::load_meta(&dir).unwrap();
        assert_eq!(meta.model, "2b");
        assert_eq!(meta.refine, "done");
        assert_eq!(meta.lines.len(), 2);
        assert_eq!(meta.lines[0].speaker, Speaker::Me);
        assert_eq!(meta.lines[1].speaker, Speaker::Other);
        assert!(meta.lines.iter().all(|l| l.text.starts_with("B:")));
        // 相手の声は 1.5 秒付近から（前に付く余白ぶん少し早い）
        assert!(meta.lines[1].start_ms >= 1_100 && meta.lines[1].start_ms <= 1_900, "{}", meta.lines[1].start_ms);
        // ★は録音の序盤（0.2 秒）なので最初の行に付く
        assert!(meta.lines[0].star);
        let md = std::fs::read_to_string(dir.join("transcript.md")).unwrap();
        assert!(md.contains("自分: B:") && md.contains("相手: B:"));

        let ev = sink.0.lock().unwrap();
        assert!(ev.iter().any(|e| matches!(e, Event::Live(l) if l.text.starts_with("N:"))));
        assert!(ev.iter().any(|e| matches!(e, Event::RefineProgress { done, total, .. } if done == total && *total == 2)));
        assert!(ev.iter().any(|e| matches!(e, Event::Phase { phase: "idle", .. })));
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn 作り直しのモデルが読めなければ_その場の結果のまま() {
        let r = root("failbig");
        let sink = Arc::new(Collect::default());
        let s = RecordingSession::start(cfg(&r, sink.clone(), true)).unwrap();
        let id = s.id().to_string();
        thread::sleep(std::time::Duration::from_millis(2700));
        s.stop().join().unwrap();
        let meta = library::load_meta(&r.join(&id)).unwrap();
        assert_eq!(meta.model, "nano");
        assert_eq!(meta.refine, "failed");
        assert_eq!(meta.lines.len(), 2);
        assert!(meta.lines.iter().all(|l| l.text.starts_with("N:")));
        assert!(sink.0.lock().unwrap().iter().any(|e| matches!(e, Event::Warning(w) if w.contains("読めなかった"))));
        let _ = std::fs::remove_dir_all(&r);
    }
}
