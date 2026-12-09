//! 動画・音声ファイルの取り込み。16kHz モノラルの WAV に変換し、新しい録音（話者は「相手」1 本扱い）として
//! 2B で文字起こしする。変換（Windows の MediaTranscoder）とモデルは差し替えられるので、部品なしでテストできる。
//!
//! 保存の形は録音と同じ: `system.wav`（変換した音）、`mic.wav`（同じ長さの無音）、`mix.wav`、`meta.json`、`transcript.md`。

use crate::asr::ModelLoader;
use crate::library;
use crate::llm::Cancelled;
use crate::track::SegRange;
use crate::transcript::{sort_lines, Line, RecordingMeta, Speaker};
use crate::vad::{Vad, VadConfig};
use crate::wav::{self, WavWriter, SAMPLE_RATE};
use anyhow::{anyhow, Context, Result};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

/// 取り込みの進み具合
#[derive(Debug, Clone, PartialEq)]
pub enum Stage {
    /// 音を取り出して WAV にしている（0.0〜1.0）
    Converting(f64),
    /// 無音の mic.wav と mix.wav を作り、声のある区間を探している
    Preparing,
    /// 2B のモデルを読み込んでいる
    LoadingModel,
    /// 区間ごとに文字起こししている
    Transcribing { done: usize, total: usize },
}

pub struct ImportRequest<'a> {
    /// 作っておいた録音フォルダ
    pub dir: &'a Path,
    pub id: &'a str,
    /// 開始日時（`YYYY-MM-DD HH:MM:SS`）
    pub started_at: String,
    /// 題名（元のファイル名など）
    pub title: String,
    /// 文字起こしのモデル（2B）
    pub model_path: &'a str,
    pub threads: u32,
    /// 確認用: 先頭のこの秒数ぶんだけ文字起こしする（None なら全部）
    pub max_seconds: Option<f64>,
    pub cancel: &'a AtomicBool,
}

/// 変換の関数。保存先の WAV と、進み具合（0.0〜1.0）の知らせ先を受け取る。
pub type ConvertFn<'a> = &'a mut dyn FnMut(&Path, &mut dyn FnMut(f64)) -> Result<()>;

fn check(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        return Err(Cancelled.into());
    }
    Ok(())
}

/// WAV を先頭から順に読んで VAD にかけ、声のある区間の位置だけを返す（長い音声でもメモリを使わない）。
pub fn find_speech_ranges(path: &Path, cancel: &AtomicBool) -> Result<Vec<SegRange>> {
    let total = wav::sample_count(path)?;
    let mut vad = Vad::new(VadConfig::default());
    let mut ranges = Vec::new();
    let step = SAMPLE_RATE as u64 * 10;
    let mut pos = 0u64;
    let push = |segs: Vec<crate::vad::Segment>, ranges: &mut Vec<SegRange>| {
        for s in segs {
            ranges.push(SegRange { speaker: Speaker::Other, start: s.start, end: s.end });
        }
    };
    while pos < total {
        check(cancel)?;
        let end = (pos + step).min(total);
        let pcm = wav::read_range(path, pos, end)?;
        push(vad.push(&pcm), &mut ranges);
        pos = end;
    }
    push(vad.finish(), &mut ranges);
    Ok(ranges)
}

/// 変換 → 無音の mic.wav と mix.wav → 区間の検出 → 2B で文字起こし → meta.json と transcript.md を保存。
/// 途中で失敗・中止しても録音フォルダは消さない（作った側が片付ける）。中止は `llm::is_cancelled` で見分ける。
pub fn run_import(req: &ImportRequest, loader: &dyn ModelLoader, convert: ConvertFn, on_stage: &mut dyn FnMut(Stage)) -> Result<RecordingMeta> {
    let system = req.dir.join("system.wav");
    on_stage(Stage::Converting(0.0));
    convert(&system, &mut |p| on_stage(Stage::Converting(p)))?;
    check(req.cancel)?;

    on_stage(Stage::Preparing);
    let n = wav::sample_count(&system).context("変換した音声を読めません")?;
    if n == 0 {
        return Err(anyhow!("音声が取り出せませんでした（音の入っていないファイルかもしれません）"));
    }
    let mut mic = WavWriter::create(&req.dir.join("mic.wav"))?;
    mic.write_silence(n as usize)?;
    mic.finalize()?;
    wav::mix_files(&req.dir.join("mic.wav"), &system, &req.dir.join("mix.wav"))?;
    let mut ranges = find_speech_ranges(&system, req.cancel)?;
    if let Some(sec) = req.max_seconds {
        let limit = (sec * SAMPLE_RATE as f64) as u64;
        ranges.retain(|r| r.start < limit);
    }

    on_stage(Stage::LoadingModel);
    let mut model = loader.load(req.model_path, req.threads).map_err(|e| anyhow!("文字起こしのモデル（2B）を読めません: {e:#}"))?;
    check(req.cancel)?;
    let total = ranges.len();
    let mut lines: Vec<Line> = Vec::new();
    let mut failed = 0usize;
    for (i, r) in ranges.iter().enumerate() {
        check(req.cancel)?;
        on_stage(Stage::Transcribing { done: i, total });
        let pcm = wav::read_range(&system, r.start, r.end)?;
        match model.transcribe(&pcm) {
            Ok(text) if !text.trim().is_empty() => lines.push(Line {
                start_ms: r.start * 1000 / SAMPLE_RATE as u64,
                end_ms: r.end * 1000 / SAMPLE_RATE as u64,
                speaker: Speaker::Other,
                text,
                star: false,
                edited: false,
                other_no: None,
            }),
            Ok(_) => {}
            Err(_) => failed += 1,
        }
    }
    check(req.cancel)?;
    on_stage(Stage::Transcribing { done: total, total });
    drop(model);
    if total > 0 && failed == total {
        return Err(anyhow!("文字起こしに失敗しました（すべての区間でエラー）"));
    }
    sort_lines(&mut lines);
    let meta = RecordingMeta {
        version: 1,
        title: req.title.clone(),
        id: req.id.to_string(),
        started_at: req.started_at.clone(),
        duration_ms: n * 1000 / SAMPLE_RATE as u64,
        model: "2b".into(),
        refine: "done".into(),
        stars_ms: Vec::new(),
        other_names: Vec::new(),
        lines,
    };
    library::save_meta(req.dir, &meta)?;
    Ok(meta)
}

/// 動画・音声として選べる拡張子（ファイル選択の絞り込み用。Windows が読めるものだけ実際には変換できる）
pub const MEDIA_EXTS: [&str; 17] = ["mp4", "m4v", "mov", "wmv", "avi", "mkv", "webm", "mp3", "m4a", "wav", "wma", "aac", "flac", "ogg", "opus", "3gp", "mpg"];

/// ファイル名（拡張子なし）から題名を作る
pub fn title_from_path(p: &Path) -> String {
    p.file_stem().map(|s| s.to_string_lossy().trim().to_string()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asr::Transcriber;
    use crate::llm::is_cancelled;
    use std::sync::Mutex;

    struct FakeModel;
    impl Transcriber for FakeModel {
        fn transcribe(&mut self, pcm: &[f32]) -> Result<String> {
            Ok(format!("文字{:.1}秒", pcm.len() as f32 / 16_000.0))
        }
    }
    struct FakeLoader {
        fail: bool,
    }
    impl ModelLoader for FakeLoader {
        fn load(&self, _path: &str, _t: u32) -> Result<Box<dyn Transcriber>> {
            if self.fail {
                Err(anyhow!("読めない"))
            } else {
                Ok(Box::new(FakeModel))
            }
        }
    }

    fn tone(sec: f32) -> Vec<f32> {
        (0..(sec * 16_000.0) as usize).map(|i| 0.2 * (2.0 * std::f32::consts::PI * 220.0 * i as f32 / 16_000.0).sin()).collect()
    }

    /// 1〜3 秒と 6〜8 秒に声のある 10 秒の音を書く「変換」
    fn fake_convert(dst: &Path, progress: &mut dyn FnMut(f64)) -> Result<()> {
        let mut w = WavWriter::create(dst)?;
        w.write_silence(16_000)?;
        w.write_f32(&tone(2.0))?;
        progress(0.5);
        w.write_silence(3 * 16_000)?;
        w.write_f32(&tone(2.0))?;
        w.write_silence(2 * 16_000)?;
        w.finalize()?;
        progress(1.0);
        Ok(())
    }

    fn dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("notate-import-{}-{}", std::process::id(), name));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn request<'a>(d: &'a Path, cancel: &'a AtomicBool, max: Option<f64>) -> ImportRequest<'a> {
        ImportRequest { dir: d, id: "2026-12-10_1000", started_at: "2026-12-10 10:00:00".into(), title: "講義".into(), model_path: "m", threads: 1, max_seconds: max, cancel }
    }

    #[test]
    fn 変換から文字起こしまで通り_録音と同じ形で保存される() {
        let d = dir("full");
        let cancel = AtomicBool::new(false);
        let stages = Mutex::new(Vec::new());
        let meta = run_import(&request(&d, &cancel, None), &FakeLoader { fail: false }, &mut fake_convert, &mut |s| stages.lock().unwrap().push(s)).unwrap();
        for f in ["system.wav", "mic.wav", "mix.wav", "meta.json", "transcript.md"] {
            assert!(d.join(f).is_file(), "{f}");
        }
        // 3 本とも同じ長さ（10 秒）。mic は無音
        for f in ["system.wav", "mic.wav", "mix.wav"] {
            assert_eq!(wav::sample_count(&d.join(f)).unwrap(), 160_000, "{f}");
        }
        assert!(wav::read_all_mono16k(&d.join("mic.wav"), None).unwrap().iter().all(|&x| x == 0.0));
        assert_eq!(meta.duration_ms, 10_000);
        assert_eq!((meta.model.as_str(), meta.refine.as_str(), meta.title.as_str()), ("2b", "done", "講義"));
        assert_eq!(meta.lines.len(), 2);
        assert!(meta.lines.iter().all(|l| l.speaker == Speaker::Other && l.text.starts_with("文字")));
        assert!(meta.lines[0].start_ms >= 600 && meta.lines[0].start_ms <= 1_100, "{}", meta.lines[0].start_ms);
        assert!(meta.lines[1].start_ms >= 5_600 && meta.lines[1].start_ms <= 6_100, "{}", meta.lines[1].start_ms);
        let md = std::fs::read_to_string(d.join("transcript.md")).unwrap();
        assert!(md.starts_with("# 講義\n") && md.contains("相手: 文字"));
        assert_eq!(library::load_meta(&d).unwrap().lines.len(), 2);
        let st = stages.lock().unwrap();
        assert!(matches!(st.first(), Some(Stage::Converting(_))));
        assert!(st.contains(&Stage::Preparing) && st.contains(&Stage::LoadingModel));
        assert_eq!(st.last(), Some(&Stage::Transcribing { done: 2, total: 2 }));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn 先頭の秒数だけ文字起こしできる() {
        let d = dir("max");
        let cancel = AtomicBool::new(false);
        let meta = run_import(&request(&d, &cancel, Some(4.0)), &FakeLoader { fail: false }, &mut fake_convert, &mut |_| {}).unwrap();
        assert_eq!(meta.lines.len(), 1);
        assert_eq!(meta.duration_ms, 10_000); // 音声の長さは全体
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn 中止すると途中で止まり_中止として見分けられる() {
        let d = dir("cancel");
        let cancel = AtomicBool::new(false);
        // 変換のあとで中止が立つ
        let mut conv = |dst: &Path, p: &mut dyn FnMut(f64)| -> Result<()> {
            fake_convert(dst, p)?;
            cancel.store(true, Ordering::Relaxed);
            Ok(())
        };
        let err = run_import(&request(&d, &cancel, None), &FakeLoader { fail: false }, &mut conv, &mut |_| {}).unwrap_err();
        assert!(is_cancelled(&err));
        assert!(!d.join("meta.json").exists());
        // 文字起こしの途中で中止
        let cancel2 = AtomicBool::new(false);
        let err = run_import(&request(&d, &cancel2, None), &FakeLoader { fail: false }, &mut fake_convert, &mut |s| {
            if matches!(s, Stage::Transcribing { done: 1, .. }) {
                cancel2.store(true, Ordering::Relaxed);
            }
        })
        .unwrap_err();
        assert!(is_cancelled(&err));
        assert!(!d.join("meta.json").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn 変換の失敗とモデルの失敗は分かる文で返る() {
        let d = dir("fail");
        let cancel = AtomicBool::new(false);
        let mut bad = |_: &Path, _: &mut dyn FnMut(f64)| -> Result<()> { Err(anyhow!("この形式は変換できません")) };
        let e = run_import(&request(&d, &cancel, None), &FakeLoader { fail: false }, &mut bad, &mut |_| {}).unwrap_err();
        assert!(e.to_string().contains("変換できません"));
        let e = run_import(&request(&d, &cancel, None), &FakeLoader { fail: true }, &mut fake_convert, &mut |_| {}).unwrap_err();
        assert!(e.to_string().contains("2B"), "{e}");
        // 空の音声
        let mut empty = |dst: &Path, _: &mut dyn FnMut(f64)| -> Result<()> {
            WavWriter::create(dst)?.finalize()?;
            Ok(())
        };
        let e = run_import(&request(&d, &cancel, None), &FakeLoader { fail: false }, &mut empty, &mut |_| {}).unwrap_err();
        assert!(e.to_string().contains("音声が取り出せませんでした"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn 題名は拡張子を除いたファイル名() {
        assert_eq!(title_from_path(Path::new("C:\\x\\第3回 講義.mp4")), "第3回 講義");
        assert_eq!(title_from_path(Path::new("")), "");
    }
}
