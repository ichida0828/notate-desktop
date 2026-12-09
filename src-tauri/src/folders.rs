//! フォルダ分けと、フォルダ全体への質問・まとめ（段階 4）。
//!
//! 録音の id は保存先ルートからの相対パス（`/` 区切り）。フォルダの名前変更・録音の移動は、録音中・保存中・
//! 作り直し中・AI の処理中は断る（id が変わる・ファイルが動くため）。
//! AI の処理は `ai.rs` の枠（`begin` / `spawn_llm` / `finish`）に乗せ、重い処理は同時に 1 つだけ。
//! フォルダの処理の id は `folder:<パス>`（画面の `S.run.id`）。

use crate::ai::{begin, check_llm_model, emit_stream, set_progress, spawn_llm, Throttle};
use crate::app::AppState;
use notate_core::folders::{self, FolderNode};
use notate_core::index::{self, UpdateStats};
use notate_core::library;
use notate_core::llm::folder::{self as fllm, FPiece, FolderMsg, Source, SumBlock};
use notate_core::llm::summary::{self, Reporter};
use notate_core::transcript::RecordingMeta;
use serde::Serialize;
use serde_json::json;
use std::collections::HashMap;
use std::path::PathBuf;
use tauri::{AppHandle, Manager};

fn job_id(folder: &str) -> String {
    format!("folder:{folder}")
}

/// 録音の id が変わる操作（フォルダの名前変更・削除・録音の移動）をしてよい状態か
fn ensure_idle(st: &AppState, what: &str) -> Result<(), String> {
    if st.active.lock().unwrap().is_some() || !st.busy.lock().unwrap().is_empty() {
        return Err(format!("録音中・保存中・作り直しの最中は{what}できません。終わってからお試しください"));
    }
    if let Some(j) = st.heavy.lock().unwrap().as_ref() {
        return Err(format!("AI の処理（{}）が動いている間は{what}できません。終わるか中止してからお試しください", match j.kind {
            "summary" => "要約",
            "ask" => "質問",
            "glossary" => "用語集",
            "diarize" => "話者の区別",
            "folder_ask" => "フォルダへの質問",
            "folder_summary" => "フォルダのまとめ",
            _ => "処理",
        }));
    }
    Ok(())
}

fn folder_dir(app: &AppHandle, folder: &str) -> Result<PathBuf, String> {
    let root = app.state::<AppState>().root();
    if !folders::folder_exists(&root, folder) {
        return Err("フォルダが見つかりません".into());
    }
    folders::rel_dir(&root, folder).map_err(|e| format!("{e:#}"))
}

// ---------------------------------------------------------------- フォルダの操作

#[tauri::command]
pub fn list_folders(app: AppHandle) -> FolderNode {
    folders::folder_tree(&app.state::<AppState>().root())
}

#[tauri::command]
pub fn create_folder(app: AppHandle, parent: String, name: String) -> Result<String, String> {
    folders::create_folder(&app.state::<AppState>().root(), &parent, &name).map_err(|e| format!("{e:#}"))
}

#[tauri::command]
pub fn rename_folder(app: AppHandle, path: String, name: String) -> Result<String, String> {
    let st = app.state::<AppState>();
    let _g = st.edit_lock.lock().unwrap();
    ensure_idle(&st, "フォルダの名前を変え")?;
    let new = folders::rename_folder(&st.root(), &path, &name).map_err(|e| format!("{e:#}"))?;
    // 今開いているフォルダの名前を変えたなら、追いかける
    let mut cur = st.current_folder.lock().unwrap();
    if folders::in_folder(&cur, &path) {
        *cur = format!("{new}{}", &cur[path.len()..]);
    }
    Ok(new)
}

/// 中が空のフォルダだけ消せる
#[tauri::command]
pub fn delete_folder(app: AppHandle, path: String) -> Result<(), String> {
    let st = app.state::<AppState>();
    let _g = st.edit_lock.lock().unwrap();
    ensure_idle(&st, "フォルダを消")?;
    folders::delete_folder(&st.root(), &path).map_err(|e| format!("{e:#}"))?;
    let mut cur = st.current_folder.lock().unwrap();
    if folders::in_folder(&cur, &path) {
        *cur = folders::parent_of(&path).to_string();
    }
    Ok(())
}

/// 録音をフォルダごと別のフォルダへ移す。新しい id を返す。
#[tauri::command]
pub fn move_recording(app: AppHandle, id: String, dest: String) -> Result<String, String> {
    let st = app.state::<AppState>();
    let _g = st.edit_lock.lock().unwrap();
    st.ensure_editable(&id, "録音の場所")?;
    if let Some(j) = st.heavy.lock().unwrap().as_ref() {
        return Err(format!("AI の処理が動いている間は録音を移せません（{}）。終わるか中止してからお試しください", j.status));
    }
    // 添付の文字の取り出し・スクショの範囲選びの最中は、録音の場所が変わると行き先を見失う
    let prefix = format!("{id}/");
    if st.attach_busy.lock().unwrap().iter().any(|k| k.starts_with(&prefix)) || st.snip.lock().unwrap().as_ref().map(|s| s.id() == id).unwrap_or(false) {
        return Err("添付の文字を取り出している間・スクショを撮っている間は録音を移せません。終わってからお試しください".into());
    }
    folders::move_recording(&st.root(), &id, &dest).map_err(|e| format!("{e:#}"))
}

/// 今開いているフォルダを覚える（新しい録音の入れ先）
#[tauri::command]
pub fn set_current_folder(app: AppHandle, path: String) {
    let st = app.state::<AppState>();
    let root = st.root();
    *st.current_folder.lock().unwrap() = if folders::folder_exists(&root, &path) { path } else { String::new() };
}

// ---------------------------------------------------------------- フォルダの情報

#[derive(Serialize)]
pub struct MissingSummary {
    id: String,
    title: String,
}

#[derive(Serialize)]
pub struct FolderInfo {
    path: String,
    recordings: usize,
    duration_ms: u64,
    paras: usize,
    stats: UpdateStats,
    /// 要約（summary.md）がある録音の数
    summaries: usize,
    missing: Vec<MissingSummary>,
    /// フォルダのまとめを作った日時
    summary_created: Option<String>,
}

fn file_time(p: &std::path::Path) -> Option<String> {
    let t = std::fs::metadata(p).ok()?.modified().ok()?;
    Some(chrono::DateTime::<chrono::Local>::from(t).format("%Y-%m-%d %H:%M").to_string())
}

/// 索引を今の録音に合わせて更新する（重ならないよう順番に）
fn refresh_index(app: &AppHandle, folder: &str) -> Result<(index::FolderIndex, UpdateStats), String> {
    let st = app.state::<AppState>();
    let _g = st.index_lock.lock().unwrap();
    index::update_index(&st.root(), folder).map_err(|e| format!("{e:#}"))
}

#[tauri::command]
pub fn get_folder_info(app: AppHandle, folder: String) -> Result<FolderInfo, String> {
    let dir = folder_dir(&app, &folder)?;
    let root = app.state::<AppState>().root();
    let (idx, stats) = refresh_index(&app, &folder)?;
    let mut missing = Vec::new();
    let mut have = 0;
    for r in &idx.recs {
        let has = library::recording_dir(&root, &r.id).ok().and_then(|d| summary::read_summary(&d)).is_some();
        if has {
            have += 1;
        } else {
            missing.push(MissingSummary { id: r.id.clone(), title: r.title.clone() });
        }
    }
    Ok(FolderInfo {
        path: folder,
        recordings: idx.recs.len(),
        duration_ms: idx.recs.iter().map(|r| r.duration_ms).sum(),
        paras: idx.para_count(),
        stats,
        summaries: have,
        missing,
        summary_created: file_time(&dir.join(folders::META_DIR).join(fllm::SUMMARY_FILE)),
    })
}

// ---------------------------------------------------------------- 質問・まとめの読み出し

#[derive(Serialize)]
pub struct FolderTextView {
    text: String,
    lines: Vec<Vec<FPiece>>,
    created: Option<String>,
    /// 材料にした録音（番号と題名）
    sources: Vec<Source>,
}

#[derive(Serialize)]
struct FolderAskMsg {
    role: String,
    content: String,
    lines: Vec<Vec<FPiece>>,
}

#[derive(Serialize)]
pub struct FolderAiView {
    summary: Option<FolderTextView>,
    ask: Vec<FolderAskMsg>,
}

/// フォルダの要約（まとめ）と会話を読む。根拠の `#N` は、録音の開始日時でいまの録音に結びつける。
#[tauri::command]
pub fn get_folder_ai(app: AppHandle, folder: String) -> Result<FolderAiView, String> {
    let dir = folder_dir(&app, &folder)?;
    let root = app.state::<AppState>().root();
    let (idx, _) = refresh_index(&app, &folder)?;
    let mut cache: HashMap<String, Option<RecordingMeta>> = HashMap::new();
    let mut load = |id: &str| -> Option<RecordingMeta> {
        cache
            .entry(id.to_string())
            .or_insert_with(|| library::recording_dir(&root, id).ok().and_then(|d| library::load_meta(&d).ok()))
            .clone()
    };
    let summary = fllm::read_summary_file(&dir).map(|(text, sources)| FolderTextView {
        lines: fllm::resolve_pieces(&text, &sources, &idx, &mut load),
        created: file_time(&dir.join(folders::META_DIR).join(fllm::SUMMARY_FILE)),
        text,
        sources,
    });
    let ask = fllm::read_history(&dir)
        .into_iter()
        .map(|m| {
            let lines = if m.role == "assistant" { fllm::resolve_pieces(&m.content, &m.sources, &idx, &mut load) } else { Vec::new() };
            FolderAskMsg { role: m.role, content: m.content, lines }
        })
        .collect();
    Ok(FolderAiView { summary, ask })
}

// ---------------------------------------------------------------- 質問

#[tauri::command]
pub fn start_folder_ask(app: AppHandle, folder: String, question: String) -> Result<(), String> {
    let question = question.trim().to_string();
    if question.is_empty() {
        return Err("質問を入力してください".into());
    }
    let dir = folder_dir(&app, &folder)?;
    check_llm_model(&app)?;
    let id = job_id(&folder);
    let abort = begin(&app, &id, "folder_ask")?;
    spawn_llm(&app, id, "folder_ask", abort, move |g, app, id| {
        set_progress(app, id, "folder_ask", "索引を更新しています…", None);
        let (idx, stats) = refresh_index(app, &folder).map_err(|e| anyhow::anyhow!(e))?;
        if idx.para_count() == 0 {
            anyhow::bail!("このフォルダには文字起こしのある録音がありません");
        }
        let mut history = fllm::read_history(&dir);
        history.push(FolderMsg::user(question));
        set_progress(app, id, "folder_ask", "関係する段落を選んで、考えています…", None);
        let (a2, i2) = (app.clone(), id.to_string());
        let mut th = Throttle::new();
        let ans = fllm::run_folder_ask(g, &idx, &fllm::to_chat_history(&history), &mut |s| {
            if th.due() {
                emit_stream(&a2, &i2, "folder_ask", s);
            }
        })?;
        if ans.text.trim().is_empty() {
            anyhow::bail!("答えが空でした。もう一度お試しください");
        }
        history.push(FolderMsg::assistant(ans.text, ans.sources));
        fllm::write_history(&dir, &history)?;
        Ok(json!({ "paras": ans.paras, "context_chars": ans.context_chars, "rebuilt": stats.rebuilt }))
    });
    Ok(())
}

#[tauri::command]
pub fn clear_folder_ask(app: AppHandle, folder: String) -> Result<(), String> {
    let dir = folder_dir(&app, &folder)?;
    if let Some(j) = app.state::<AppState>().heavy.lock().unwrap().as_ref() {
        if j.id == job_id(&folder) && j.kind == "folder_ask" {
            return Err("質問に答えている最中は会話を消せません。終わるか中止してからお試しください".into());
        }
    }
    fllm::clear_history(&dir).map_err(|e| format!("{e:#}"))
}

// ---------------------------------------------------------------- まとめ

/// フォルダ全体のまとめを作る。要約の無い録音があるときは、`missing` で扱いを決める:
/// `"ask"`（既定。あれば `MISSING:<件数>` で断る）／`"make"`（先に録音ごとの要約を作る）／`"skip"`（ある分だけでまとめる）。
#[tauri::command]
pub fn start_folder_summary(app: AppHandle, folder: String, missing: String) -> Result<(), String> {
    let dir = folder_dir(&app, &folder)?;
    check_llm_model(&app)?;
    let root = app.state::<AppState>().root();
    let (idx, _) = refresh_index(&app, &folder)?;
    if idx.recs.is_empty() {
        return Err("このフォルダには録音がありません".into());
    }
    let no_summary: Vec<String> = idx
        .recs
        .iter()
        .filter(|r| library::recording_dir(&root, &r.id).ok().and_then(|d| summary::read_summary(&d)).is_none())
        .map(|r| r.id.clone())
        .collect();
    let make = match missing.as_str() {
        "make" => true,
        "skip" => false,
        _ => {
            if !no_summary.is_empty() {
                return Err(format!("MISSING:{}", no_summary.len()));
            }
            false
        }
    };
    if !make && no_summary.len() == idx.recs.len() {
        return Err("要約のある録音がありません。先に録音ごとの要約を作ってください".into());
    }
    let id = job_id(&folder);
    let abort = begin(&app, &id, "folder_summary")?;
    spawn_llm(&app, id, "folder_summary", abort, move |g, app, id| {
        // 足りない要約を、1 件ずつ先に作る
        if make {
            let total = no_summary.len();
            for (i, rid) in no_summary.iter().enumerate() {
                g.check()?;
                let rdir = library::recording_dir(&root, rid)?;
                let label = format!("録音の要約を作っています（{} / {}）", i + 1, total);
                set_progress(app, id, "folder_summary", &format!("{label}…"), None);
                let (a1, i1, l1) = (app.clone(), id.to_string(), label);
                let mut st = move |s: &str| set_progress(&a1, &i1, "folder_summary", &format!("{l1}: {s}"), None);
                let mut sm = |_: &str| {};
                let mut rep = Reporter { status: &mut st, stream: &mut sm };
                summary::summarize_recording(g, &rdir, &mut rep)?;
            }
        }
        // 材料: 録音の要約（開始日時の順に番号を振る）
        let mut blocks: Vec<SumBlock> = Vec::new();
        for r in &idx.recs {
            if let Some(text) = library::recording_dir(&root, &r.id).ok().and_then(|d| summary::read_summary(&d)) {
                let source = Source { n: blocks.len() + 1, key: r.key.clone(), title: r.title.clone() };
                blocks.push(SumBlock::new(source, &text));
            }
        }
        let (a1, i1) = (app.clone(), id.to_string());
        let (a2, i2) = (app.clone(), id.to_string());
        let mut th = Throttle::new();
        let mut st = move |s: &str| set_progress(&a1, &i1, "folder_summary", s, None);
        let mut sm = move |s: &str| {
            if th.due() {
                emit_stream(&a2, &i2, "folder_summary", s);
            }
        };
        let mut rep = Reporter { status: &mut st, stream: &mut sm };
        let text = fllm::run_folder_summary(g, &blocks, &mut rep)?;
        if text.trim().is_empty() {
            anyhow::bail!("まとめが空でした。もう一度お試しください");
        }
        let sources: Vec<Source> = blocks.iter().map(|b| b.source.clone()).collect();
        fllm::write_summary_file(&dir, &text, &sources)?;
        Ok(json!({ "recordings": blocks.len(), "made": if make { no_summary.len() } else { 0 } }))
    });
    Ok(())
}
