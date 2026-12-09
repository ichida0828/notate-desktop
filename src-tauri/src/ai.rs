//! AI まわりの処理（要約・質問・用語集・相手の話者の区別・手動の作り直し・話者の区別のモデルの取得）。
//!
//! メモリと順番（計画書 4 章）: 重い処理は同時に 1 つだけ（`heavy`）。録音中と、録音の保存・作り直しの最中は始めない。
//! AI のモデルは使うときに読み込み、終わったら下ろす（処理のスレッドの中だけで持つ）。
//! 録音を始めたときは、動いている AI の処理を中止してから始める（`cancel_ai_for_recording`）。

use crate::app::{AppState, TauriSink};
use notate_asr::chat::CrispChatLoader;
use notate_asr::diar::CrispDiarizer;
use notate_asr::CrispLoader;
use notate_core::diarize::{self, DiarProgress};
use notate_core::download;
use notate_core::library;
use notate_core::llm::ask::{self, run_ask_with_refs};
use notate_core::llm::glossary::{self, glossarize_recording, Term};
use notate_core::llm::prompts::prompt_lines;
use notate_core::llm::refs::{split_text_lines, Piece};
use notate_core::llm::summary::{self, summarize_recording, Reporter};
use notate_core::llm::{is_cancelled, ChatLoader, ChatMessage, Gen};
use notate_core::session::{self, Event, EventSink};
use notate_core::settings::{self, Settings};
use serde::Serialize;
use serde_json::json;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};

/// 動いている重い AI の処理 1 つ
pub struct HeavyJob {
    pub id: String,
    pub kind: &'static str,
    pub abort: Arc<AtomicBool>,
    pub status: String,
    pub percent: Option<u32>,
}

#[derive(Clone, Serialize)]
pub struct HeavyView {
    id: String,
    kind: String,
    status: String,
    percent: Option<u32>,
}

pub fn heavy_view(st: &AppState) -> Option<HeavyView> {
    st.heavy.lock().unwrap().as_ref().map(|j| HeavyView { id: j.id.clone(), kind: j.kind.to_string(), status: j.status.clone(), percent: j.percent })
}

fn kind_label(kind: &str) -> &'static str {
    match kind {
        "summary" => "要約",
        "ask" => "質問",
        "glossary" => "用語集",
        "diarize" => "話者の区別",
        "rebuild" => "作り直し",
        "import" => "取り込み",
        "folder_ask" => "フォルダへの質問",
        "folder_summary" => "フォルダのまとめ",
        _ => "処理",
    }
}

/// 重い処理を始める枠を取る。録音中・録音の保存や作り直しの最中・別の重い処理の最中は断る。
pub(crate) fn begin(app: &AppHandle, id: &str, kind: &'static str) -> Result<Arc<AtomicBool>, String> {
    let st = app.state::<AppState>();
    let abort = Arc::new(AtomicBool::new(false));
    {
        let mut h = st.heavy.lock().unwrap();
        if let Some(j) = h.as_ref() {
            return Err(format!("{}が動いています。終わるか、中止してからお試しください", kind_label(j.kind)));
        }
        *h = Some(HeavyJob { id: id.to_string(), kind, abort: abort.clone(), status: "準備しています…".into(), percent: None });
    }
    // 枠を取ってから確かめる（録音を始める側は、先に録音中にしてから枠を見るので、どちらかが相手に気づく）
    let recording = st.active.lock().unwrap().is_some();
    let busy = if kind == "rebuild" { st.busy.lock().unwrap().iter().any(|(k, _)| k != id) } else { !st.busy.lock().unwrap().is_empty() };
    if recording || busy {
        *st.heavy.lock().unwrap() = None;
        return Err(if recording {
            "録音中は AI の処理を動かせません。録音を止めてからお試しください".into()
        } else {
            "録音の保存・作り直しの最中は AI の処理を動かせません。終わってからお試しください".into()
        });
    }
    Ok(abort)
}

pub(crate) fn finish(app: &AppHandle, id: &str, kind: &str, result: Result<serde_json::Value, anyhow::Error>) {
    let st = app.state::<AppState>();
    *st.heavy.lock().unwrap() = None;
    let payload = match result {
        Ok(v) => json!({ "id": id, "kind": kind, "ok": true, "cancelled": false, "error": null, "data": v }),
        Err(e) if is_cancelled(&e) => json!({ "id": id, "kind": kind, "ok": false, "cancelled": true, "error": "中止しました", "data": null }),
        Err(e) => {
            let msg = format!("{}に失敗: {e:#}", kind_label(kind));
            eprintln!("[notate] {msg}");
            json!({ "id": id, "kind": kind, "ok": false, "cancelled": false, "error": msg, "data": null })
        }
    };
    let _ = app.emit("ai-done", payload);
}

pub(crate) fn set_progress(app: &AppHandle, id: &str, kind: &str, status: &str, percent: Option<u32>) {
    if let Some(j) = app.state::<AppState>().heavy.lock().unwrap().as_mut() {
        j.status = status.to_string();
        if percent.is_some() {
            j.percent = percent;
        }
    }
    let _ = app.emit("ai-progress", json!({ "id": id, "kind": kind, "status": status, "percent": percent }));
}

/// 録音を始めるときに呼ぶ。動いている AI の処理（作り直し以外）を中止して、終わるのを少し待つ。
pub fn cancel_ai_for_recording(app: &AppHandle) {
    let st = app.state::<AppState>();
    {
        let h = st.heavy.lock().unwrap();
        match h.as_ref() {
            Some(j) if j.kind != "rebuild" => j.abort.store(true, Ordering::Relaxed),
            _ => return,
        }
    }
    let _ = app.emit("warning", "録音を始めるため、AI の処理を中止しました");
    for _ in 0..150 {
        if st.heavy.lock().unwrap().is_none() {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[tauri::command]
pub fn cancel_ai(app: AppHandle) {
    if let Some(j) = app.state::<AppState>().heavy.lock().unwrap().as_ref() {
        j.abort.store(true, Ordering::Relaxed);
    }
}

// ---------------------------------------------------------------- 言語モデルの処理（要約・質問・用語集）

/// 言語モデルを読み込み、`work` を動かして、終わったらモデルを下ろす。別スレッドで動く。
pub(crate) fn spawn_llm<F>(app: &AppHandle, id: String, kind: &'static str, abort: Arc<AtomicBool>, work: F)
where
    F: FnOnce(&mut Gen, &AppHandle, &str) -> Result<serde_json::Value, anyhow::Error> + Send + 'static,
{
    let app = app.clone();
    std::thread::spawn(move || {
        let s: Settings = app.state::<AppState>().settings.lock().unwrap().clone();
        let r = (|| {
            set_progress(&app, &id, kind, "言語モデルを読み込んでいます…", None);
            let t = Instant::now();
            let mut chat = CrispChatLoader.load(&s.llm_model, s.llm_threads, s.llm_ctx, abort.clone())?;
            eprintln!("[notate] 言語モデルを読み込み: {:.1} 秒", t.elapsed().as_secs_f64());
            let mut g = Gen { chat: &mut *chat, abort: abort.clone() };
            work(&mut g, &app, &id)
            // ここで `chat` が落ち、モデルがメモリから下りる
        })();
        finish(&app, &id, kind, r);
    });
}

/// 流れてくる文字を、間引いて画面へ送る道具
pub(crate) struct Throttle {
    last: Instant,
}

impl Throttle {
    pub(crate) fn new() -> Self {
        Throttle { last: Instant::now() - Duration::from_secs(1) }
    }
    pub(crate) fn due(&mut self) -> bool {
        if self.last.elapsed() >= Duration::from_millis(80) {
            self.last = Instant::now();
            true
        } else {
            false
        }
    }
}

pub(crate) fn emit_stream(app: &AppHandle, id: &str, kind: &str, text: &str) {
    let _ = app.emit("ai-stream", json!({ "id": id, "kind": kind, "text": text }));
}

fn rec_dir(app: &AppHandle, id: &str) -> Result<PathBuf, String> {
    let root = app.state::<AppState>().root();
    let dir = library::recording_dir(&root, id).map_err(|e| e.to_string())?;
    if !dir.join("meta.json").is_file() {
        return Err("録音が見つかりません".into());
    }
    Ok(dir)
}

pub(crate) fn check_llm_model(app: &AppHandle) -> Result<(), String> {
    let p = app.state::<AppState>().settings.lock().unwrap().llm_model.clone();
    if !std::path::Path::new(&p).is_file() {
        return Err(format!("言語モデルが見つかりません: {p}\n設定の「要約・質問のモデル」で選んでください"));
    }
    Ok(())
}

#[tauri::command]
pub fn start_summary(app: AppHandle, id: String) -> Result<(), String> {
    let dir = rec_dir(&app, &id)?;
    check_llm_model(&app)?;
    let abort = begin(&app, &id, "summary")?;
    spawn_llm(&app, id, "summary", abort, move |g, app, id| {
        let (a1, i1) = (app.clone(), id.to_string());
        let (a2, i2) = (app.clone(), id.to_string());
        let mut th = Throttle::new();
        let mut st = move |s: &str| set_progress(&a1, &i1, "summary", s, None);
        let mut sm = move |s: &str| {
            if th.due() {
                emit_stream(&a2, &i2, "summary", s);
            }
        };
        let mut rep = Reporter { status: &mut st, stream: &mut sm };
        summarize_recording(g, &dir, &mut rep)?;
        Ok(json!(null))
    });
    Ok(())
}

#[tauri::command]
pub fn start_glossary(app: AppHandle, id: String) -> Result<(), String> {
    let dir = rec_dir(&app, &id)?;
    check_llm_model(&app)?;
    let abort = begin(&app, &id, "glossary")?;
    spawn_llm(&app, id, "glossary", abort, move |g, app, id| {
        let (a1, i1) = (app.clone(), id.to_string());
        let mut st = move |s: &str| set_progress(&a1, &i1, "glossary", s, None);
        let mut sm = |_: &str| {};
        let mut rep = Reporter { status: &mut st, stream: &mut sm };
        glossarize_recording(g, &dir, &mut rep)?;
        Ok(json!(null))
    });
    Ok(())
}

#[tauri::command]
pub fn start_ask(app: AppHandle, id: String, question: String) -> Result<(), String> {
    let question = question.trim().to_string();
    if question.is_empty() {
        return Err("質問を入力してください".into());
    }
    let dir = rec_dir(&app, &id)?;
    check_llm_model(&app)?;
    let abort = begin(&app, &id, "ask")?;
    spawn_llm(&app, id, "ask", abort, move |g, app, id| {
        let meta = library::load_meta(&dir)?;
        let lines = prompt_lines(&meta);
        if lines.is_empty() {
            anyhow::bail!("文字起こしがありません");
        }
        let summary = summary::read_summary(&dir);
        let mut history = ask::read_history(&dir);
        history.push(ChatMessage::user(question));
        set_progress(app, id, "ask", "考えています…", None);
        let (a2, i2) = (app.clone(), id.to_string());
        let mut th = Throttle::new();
        // 添付した資料（画像の文字と「AI に読ませる」にしたファイル）も根拠にする
        let refs = summary::refs_for_ai(g.chat.n_ctx(), &dir);
        let answer = run_ask_with_refs(g, &lines, summary.as_deref(), &refs, &history, &mut |s| {
            if th.due() {
                emit_stream(&a2, &i2, "ask", s);
            }
        })?;
        if answer.trim().is_empty() {
            anyhow::bail!("答えが空でした。もう一度お試しください");
        }
        // 画面を閉じていても会話が残るよう、答えが出たらここで保存する
        history.push(ChatMessage::assistant(answer));
        ask::write_history(&dir, &history)?;
        Ok(json!(null))
    });
    Ok(())
}

#[tauri::command]
pub fn clear_ask(app: AppHandle, id: String) -> Result<(), String> {
    let dir = rec_dir(&app, &id)?;
    if let Some(j) = app.state::<AppState>().heavy.lock().unwrap().as_ref() {
        if j.id == id && j.kind == "ask" {
            return Err("質問に答えている最中は会話を消せません。終わるか中止してからお試しください".into());
        }
    }
    ask::clear_history(&dir).map_err(|e| format!("{e:#}"))
}

#[derive(Serialize)]
struct TextView {
    text: String,
    /// 行ごとの断片（根拠の時刻は押せる印になる）
    lines: Vec<Vec<Piece>>,
    /// 作った日時（ファイルの更新日時）
    created: Option<String>,
}

#[derive(Serialize)]
struct AskMsg {
    role: String,
    content: String,
    lines: Vec<Vec<Piece>>,
}

#[derive(Serialize)]
pub struct AiView {
    summary: Option<TextView>,
    glossary: Option<Vec<Term>>,
    ask: Vec<AskMsg>,
}

fn file_time(p: &std::path::Path) -> Option<String> {
    let t = std::fs::metadata(p).ok()?.modified().ok()?;
    Some(chrono::DateTime::<chrono::Local>::from(t).format("%Y-%m-%d %H:%M").to_string())
}

/// 録音の要約・用語集・会話を読む（保存されているもの）
#[tauri::command]
pub fn get_ai(app: AppHandle, id: String) -> Result<AiView, String> {
    let dir = rec_dir(&app, &id)?;
    let meta = library::load_meta(&dir).map_err(|e| format!("{e:#}"))?;
    let summary = summary::read_summary(&dir).map(|text| TextView {
        lines: split_text_lines(&text, &meta),
        created: file_time(&dir.join(summary::SUMMARY_FILE)),
        text,
    });
    let ask = ask::read_history(&dir)
        .into_iter()
        .map(|m| {
            let lines = if m.role == "assistant" { split_text_lines(&m.content, &meta) } else { Vec::new() };
            AskMsg { role: m.role, content: m.content, lines }
        })
        .collect();
    Ok(AiView { summary, glossary: glossary::read_glossary(&dir), ask })
}

/// 流れてきた答え（途中のもの）にも根拠の時刻の印を付ける
#[tauri::command]
pub fn render_refs(app: AppHandle, id: String, text: String) -> Result<Vec<Vec<Piece>>, String> {
    let dir = rec_dir(&app, &id)?;
    let meta = library::load_meta(&dir).map_err(|e| format!("{e:#}"))?;
    Ok(split_text_lines(&text, &meta))
}

// ---------------------------------------------------------------- 相手の話者の区別

#[derive(Serialize)]
pub struct DiarInfo {
    ready: bool,
    dir: String,
    size_text: String,
    total_bytes: u64,
    downloading: bool,
}

pub fn diar_info(app: &AppHandle) -> DiarInfo {
    let st = app.state::<AppState>();
    let downloading = *st.downloading.lock().unwrap();
    DiarInfo {
        ready: download::diar_models_ready(&st.diar_dir),
        dir: st.diar_dir.display().to_string(),
        size_text: download::size_text(download::diar_total_bytes()),
        total_bytes: download::diar_total_bytes(),
        downloading,
    }
}

#[tauri::command]
pub fn get_diar_info(app: AppHandle) -> DiarInfo {
    diar_info(&app)
}

/// 相手の行に話者の区別をかける。`speakers` が 2 以上ならその人数に、0 なら自動。
#[tauri::command]
pub fn start_diarize(app: AppHandle, id: String, speakers: u32) -> Result<(), String> {
    let dir = rec_dir(&app, &id)?;
    let st = app.state::<AppState>();
    if !download::diar_models_ready(&st.diar_dir) {
        return Err("NO_DIAR_MODEL".into());
    }
    let meta = library::load_meta(&dir).map_err(|e| format!("{e:#}"))?;
    if diarize::other_line_indices(&meta).is_empty() {
        return Err("相手の行がありません（PC の音が文字になっていません）".into());
    }
    if !dir.join("system.wav").is_file() {
        return Err("相手の音声（system.wav）が見つかりません".into());
    }
    let abort = begin(&app, &id, "diarize")?;
    st.busy.lock().unwrap().insert(id.clone(), "diarizing".into());
    let _ = app.emit("phase", json!({ "id": id, "phase": "diarizing", "message": "話者を区別しています" }));
    let app2 = app.clone();
    let models = st.diar_dir.clone();
    let threads = st.settings.lock().unwrap().diar_threads;
    std::thread::spawn(move || {
        let r = (|| -> Result<serde_json::Value, anyhow::Error> {
            set_progress(&app2, &id, "diarize", "話者の区別のモデルを読み込んでいます…", Some(0));
            let mut d = CrispDiarizer::open(
                &download::model_path(&models, &download::SEGMENTATION).display().to_string(),
                &download::model_path(&models, &download::EMBEDDER).display().to_string(),
                threads,
            )?;
            let idx = diarize::other_line_indices(&meta);
            let spans = diarize::spans_of(&meta, &idx);
            let (a1, i1) = (app2.clone(), id.clone());
            let (a2, i2) = (app2.clone(), id.clone());
            let out = {
                let mut prog = DiarProgress {
                    status: &mut |s| set_progress(&a1, &i1, "diarize", s, None),
                    percent: &mut |p| set_progress(&a2, &i2, "diarize", "話者を区別しています…", Some(p)),
                };
                diarize::run_diarize(&mut d, &dir.join("system.wav"), &spans, speakers, &abort, &mut prog)?
            };
            drop(d);
            // 結果を書く（その間に本文が変わっていないか読み直して確かめる）
            let st = app2.state::<AppState>();
            let _g = st.edit_lock.lock().unwrap();
            let mut meta = library::load_meta(&dir)?;
            diarize::apply_outcome(&mut meta, &out.labels)?;
            library::save_meta(&dir, &meta)?;
            Ok(json!({
                "count": out.count, "turns": out.turns, "embedded": out.embedded,
                "seg_secs": out.seg_secs, "emb_secs": out.emb_secs,
            }))
        })();
        let st = app2.state::<AppState>();
        st.busy.lock().unwrap().remove(&id);
        let _ = app2.emit("phase", json!({ "id": id, "phase": "idle", "message": "完了" }));
        if r.is_ok() {
            let _ = app2.emit("saved", json!({ "id": id }));
        }
        finish(&app2, &id, "diarize", r);
    });
    Ok(())
}

/// 相手 N の名前を付け替える（空なら「相手N」に戻る）
#[tauri::command]
pub fn rename_other(app: AppHandle, id: String, no: u32, name: String) -> Result<notate_core::transcript::RecordingMeta, String> {
    let st = app.state::<AppState>();
    let _g = st.edit_lock.lock().unwrap();
    st.ensure_editable(&id, "話者の名前")?;
    library::rename_other(&st.root(), &id, no, &name).map_err(|e| format!("{e:#}"))
}

/// 話者の区別を消して「相手」に戻す
#[tauri::command]
pub fn clear_diarization(app: AppHandle, id: String) -> Result<notate_core::transcript::RecordingMeta, String> {
    let st = app.state::<AppState>();
    let _g = st.edit_lock.lock().unwrap();
    st.ensure_editable(&id, "話者")?;
    let dir = library::recording_dir(&st.root(), &id).map_err(|e| e.to_string())?;
    let mut meta = library::load_meta(&dir).map_err(|e| format!("{e:#}"))?;
    meta.clear_other_split();
    library::save_meta(&dir, &meta).map_err(|e| format!("{e:#}"))?;
    Ok(meta)
}

// ---------------------------------------------------------------- 話者の区別のモデルの取得（本人が押したときだけ）

#[tauri::command]
pub fn download_diar_models(app: AppHandle) -> Result<(), String> {
    let st = app.state::<AppState>();
    {
        let mut d = st.downloading.lock().unwrap();
        if *d {
            return Err("すでにダウンロード中です".into());
        }
        *d = true;
    }
    st.dl_cancel.store(false, Ordering::Relaxed);
    let dir = st.diar_dir.clone();
    let cancel = st.dl_cancel.clone();
    let app2 = app.clone();
    std::thread::spawn(move || {
        let a1 = app2.clone();
        let a2 = app2.clone();
        let r = download::download_diar_models(
            &dir,
            &cancel,
            &mut |done, total| {
                let _ = a1.emit("diar-download", json!({ "phase": "downloading", "done": done, "total": total }));
            },
            &mut || {
                let _ = a2.emit("diar-download", json!({ "phase": "verifying" }));
            },
        );
        *app2.state::<AppState>().downloading.lock().unwrap() = false;
        let payload = match r {
            Ok(()) => json!({ "phase": "done" }),
            Err(e) => json!({ "phase": "error", "message": format!("{e:#}") }),
        };
        let _ = app2.emit("diar-download", payload);
    });
    Ok(())
}

#[tauri::command]
pub fn cancel_download(app: AppHandle) {
    app.state::<AppState>().dl_cancel.store(true, Ordering::Relaxed);
}

// ---------------------------------------------------------------- 手動の作り直し（2B）

/// 録音を 2B で作り直す。編集した行があるときは `confirmed` が true でないと始めない（編集は消える）。
#[tauri::command]
pub fn start_rebuild(app: AppHandle, id: String, confirmed: bool) -> Result<(), String> {
    let dir = rec_dir(&app, &id)?;
    let st = app.state::<AppState>();
    let meta = library::load_meta(&dir).map_err(|e| format!("{e:#}"))?;
    let edited = meta.edited_count();
    if edited > 0 && !confirmed {
        return Err(format!("EDITED:{edited}"));
    }
    for f in ["mic.wav", "system.wav"] {
        if !dir.join(f).is_file() {
            return Err(format!("{f} が見つかりません"));
        }
    }
    if !std::path::Path::new(&st.settings.lock().unwrap().big_model).is_file() {
        return Err("作り直しのモデル（2B）が見つかりません。設定で確かめてください".into());
    }
    let _abort = begin(&app, &id, "rebuild")?;
    st.busy.lock().unwrap().insert(id.clone(), "refining".into());
    let _ = app.emit("phase", json!({ "id": id, "phase": "refining", "message": "作り直しを始めます" }));
    let app2 = app.clone();
    std::thread::spawn(move || {
        let st = app2.state::<AppState>();
        let s = st.settings.lock().unwrap().clone();
        let sink: Arc<dyn EventSink> = Arc::new(TauriSink { app: app2.clone() });
        let r = (|| -> Result<serde_json::Value, anyhow::Error> {
            let mut meta = library::load_meta(&dir)?;
            meta.id = id.clone(); // フォルダへ移した録音は、meta.json の id が古いことがある
            let ranges = session::ranges_from_lines(&meta);
            if ranges.is_empty() {
                anyhow::bail!("作り直す区間がありません");
            }
            session::refine_with(&CrispLoader, &s.big_model, s.final_threads, &sink, &dir, &mut meta, &ranges);
            Ok(json!({ "refine": meta.refine }))
        })();
        st.busy.lock().unwrap().remove(&id);
        sink.emit(Event::Phase { id: id.clone(), phase: "idle", message: "完了".into() });
        finish(&app2, &id, "rebuild", r);
    });
    Ok(())
}

/// 設定画面に出す、言語モデルの候補
#[derive(Serialize)]
pub struct LlmPreset {
    label: String,
    path: String,
    exists: bool,
}

pub fn llm_presets() -> Vec<LlmPreset> {
    settings::LLM_PRESETS
        .iter()
        .map(|(label, file)| {
            let path = settings::llm_preset_path(file);
            LlmPreset { label: label.to_string(), exists: std::path::Path::new(&path).is_file(), path }
        })
        .collect()
}

