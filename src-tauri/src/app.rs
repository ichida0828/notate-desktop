//! Tauri の土台: タスクトレイ・ショートカット・窓・画面から呼ぶコマンド。
//! 録音や文字起こしの中身は notate-core / notate-asr にある。

use notate_asr::CrispLoader;
use notate_core::export::{self, ExportKind};
use notate_core::library::{self, RecordingSummary};
use notate_core::notes::{self, Note};
use notate_core::search::{self, Hit, RecordingHits};
use notate_core::silence;
use notate_core::session::{Event, EventSink, RecordingSession, SessionConfig};
use notate_core::settings::Settings;
use notate_core::transcript::{RecordingMeta, Speaker};
use notate_core::vad::VadConfig;
use serde::Serialize;
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, WindowEvent};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};

/// 録音中の情報（画面用）
#[derive(Clone, Serialize)]
pub(crate) struct RecordingInfo {
    pub(crate) id: String,
    /// 開始時刻（UNIX エポックからのミリ秒）。小窓の経過時間の表示に使う
    started_ms: u64,
    stars: usize,
}

pub(crate) struct Active {
    pub(crate) session: RecordingSession,
    pub(crate) info: RecordingInfo,
}

pub struct AppState {
    pub(crate) settings: Mutex<Settings>,
    settings_path: PathBuf,
    default_root: PathBuf,
    pub(crate) active: Mutex<Option<Active>>,
    /// 保存・作り直しの最中の録音（id → 状態）
    pub(crate) busy: Mutex<HashMap<String, String>>,
    /// meta.json の読み→書きが重ならないようにする（編集・★・題名）
    pub(crate) edit_lock: Mutex<()>,
    /// 登録したショートカット（録音の開始・停止／★／スクショ）
    shortcuts: Mutex<[Option<Shortcut>; 3]>,
    /// 添付（attachments.json）の読み→書きが重ならないようにする
    pub(crate) attach_lock: Mutex<()>,
    /// 文字を取り出している最中の添付（`録音id/添付id`）
    pub(crate) attach_busy: Mutex<HashSet<String>>,
    /// スクショの範囲を選んでいる最中の状態
    pub(crate) snip: Mutex<Option<crate::attach::SnipState>>,
    toggle_item: Mutex<Option<MenuItem<tauri::Wry>>>,
    /// 動いている重い AI の処理（同時に 1 つだけ）
    pub(crate) heavy: Mutex<Option<crate::ai::HeavyJob>>,
    /// 話者の区別のモデルの置き場所（アプリのデータフォルダの diar）
    pub(crate) diar_dir: PathBuf,
    pub(crate) downloading: Mutex<bool>,
    pub(crate) dl_cancel: Arc<std::sync::atomic::AtomicBool>,
    /// 今開いているフォルダ（保存先ルートからの相対パス。空ならルート）。新しい録音はここに入る
    pub(crate) current_folder: Mutex<String>,
    /// フォルダの索引（`.notate/index.json`）の更新が重ならないようにする
    pub(crate) index_lock: Mutex<()>,
}

impl AppState {
    pub(crate) fn root(&self) -> PathBuf {
        self.settings.lock().unwrap().root(&self.default_root)
    }

    /// 本文（meta.json）を書き換えてよい録音か。録音中・保存中・作り直し中は不可
    /// （終わるときに本文を丸ごと書き込むので、途中で直すと消える）。
    pub(crate) fn ensure_editable(&self, id: &str, what: &str) -> Result<(), String> {
        let recording = self.active.lock().unwrap().as_ref().map(|a| a.info.id == id).unwrap_or(false);
        if recording || self.busy.lock().unwrap().contains_key(id) {
            return Err(format!("録音中・保存中・作り直しの最中は{what}を変えられません。終わってからお試しください"));
        }
        Ok(())
    }
}

/// notate-core のイベントを画面へ流す
pub(crate) struct TauriSink {
    pub(crate) app: AppHandle,
}

impl EventSink for TauriSink {
    fn emit(&self, event: Event) {
        let st = self.app.state::<AppState>();
        match event {
            Event::Live(line) => {
                let _ = self.app.emit("live-line", line);
            }
            Event::Phase { id, phase, message } => {
                {
                    let mut busy = st.busy.lock().unwrap();
                    match phase {
                        "finishing" | "refining" => {
                            busy.insert(id.clone(), phase.to_string());
                        }
                        "idle" => {
                            busy.remove(&id);
                        }
                        _ => {}
                    }
                }
                let _ = self.app.emit("phase", json!({ "id": id, "phase": phase, "message": message }));
            }
            Event::RefineProgress { id, done, total } => {
                let _ = self.app.emit("refine-progress", json!({ "id": id, "done": done, "total": total }));
            }
            Event::Saved { id } => {
                let _ = self.app.emit("saved", json!({ "id": id }));
            }
            Event::Warning(msg) => {
                eprintln!("[notate] {msg}");
                let _ = self.app.emit("warning", msg);
            }
        }
    }
}

fn now_epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 保存先を、音声を再生できる場所（asset プロトコルの許可範囲）に加える
fn allow_root(app: &AppHandle, root: &PathBuf) {
    let _ = std::fs::create_dir_all(root);
    if let Err(e) = app.asset_protocol_scope().allow_directory(root, true) {
        eprintln!("[notate] 再生の許可に失敗: {e}");
    }
}

fn update_tray(app: &AppHandle, recording: bool) {
    let st = app.state::<AppState>();
    let guard = st.toggle_item.lock().unwrap();
    if let Some(item) = guard.as_ref() {
        let _ = item.set_text(if recording { "録音を停止" } else { "録音を開始" });
    }
}

pub(crate) fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

/// 録音中の小窓を右下に出す
pub(crate) fn show_mini(app: &AppHandle) {
    let Some(w) = app.get_webview_window("mini") else { return };
    if let (Ok(Some(mon)), Ok(size)) = (w.primary_monitor(), w.outer_size()) {
        let scale = mon.scale_factor();
        let mp = mon.position();
        let ms = mon.size();
        let x = mp.x + ms.width as i32 - size.width as i32 - (16.0 * scale) as i32;
        let y = mp.y + ms.height as i32 - size.height as i32 - (64.0 * scale) as i32;
        let _ = w.set_position(tauri::PhysicalPosition::new(x, y));
    }
    let _ = w.set_always_on_top(true);
    let _ = w.show();
}

fn hide_mini(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("mini") {
        let _ = w.hide();
    }
}

fn do_start(app: &AppHandle) -> Result<RecordingInfo, String> {
    let st = app.state::<AppState>();
    let mut active = st.active.lock().unwrap();
    if active.is_some() {
        return Err("すでに録音中です".into());
    }
    let settings = st.settings.lock().unwrap().clone();
    let root = settings.root(&st.default_root);
    allow_root(app, &root);
    // 今開いているフォルダに入れる（消えていたらルート）
    let folder = {
        let f = st.current_folder.lock().unwrap().clone();
        if notate_core::folders::folder_exists(&root, &f) { f } else { String::new() }
    };
    let cfg = SessionConfig {
        root,
        folder,
        nano_model: settings.nano_model.clone(),
        big_model: settings.big_model.clone(),
        live_threads: settings.live_threads,
        final_threads: settings.final_threads,
        loader: Arc::new(CrispLoader),
        sink: Arc::new(TauriSink { app: app.clone() }),
        capture: notate_core::device_capture(notate_core::capture::CaptureOptions {
            mic_device_id: settings.mic_device_id.clone(),
            mic_device_name: settings.mic_device_name.clone(),
            out_device_id: settings.out_device_id.clone(),
            out_device_name: settings.out_device_name.clone(),
            notify: {
                let app = app.clone();
                Arc::new(move |msg: String| {
                    eprintln!("[notate] {msg}");
                    let _ = app.emit("warning", msg);
                })
            },
        }),
        vad: VadConfig::default(),
    };
    let session = RecordingSession::start(cfg).map_err(|e| format!("録音を始められません: {e:#}"))?;
    let info = RecordingInfo { id: session.id().to_string(), started_ms: now_epoch_ms(), stars: 0 };
    *active = Some(Active { session, info: info.clone() });
    drop(active);
    // 録音中は AI を動かさない。動いているものがあれば止める
    crate::ai::cancel_ai_for_recording(app);
    update_tray(app, true);
    show_mini(app);
    let _ = app.emit("recording-started", info.clone());
    Ok(info)
}

fn do_stop(app: &AppHandle) -> Result<(), String> {
    let st = app.state::<AppState>();
    let taken = st.active.lock().unwrap().take();
    let Some(a) = taken else { return Err("録音していません".into()) };
    let id = a.info.id.clone();
    // 保存と作り直しは別スレッドで進む。ここはすぐ戻る
    let _ = a.session.stop();
    update_tray(app, false);
    hide_mini(app);
    let _ = app.emit("recording-stopped", json!({ "id": id }));
    Ok(())
}

fn do_toggle(app: &AppHandle) {
    let recording = app.state::<AppState>().active.lock().unwrap().is_some();
    let r = if recording { do_stop(app) } else { do_start(app).map(|_| ()) };
    if let Err(e) = r {
        let _ = app.emit("warning", e);
        show_main(app);
    }
}

fn do_star(app: &AppHandle) -> Option<usize> {
    let st = app.state::<AppState>();
    let mut active = st.active.lock().unwrap();
    let a = active.as_mut()?;
    let count = a.session.mark_star();
    a.info.stars = count;
    let at = a.session.elapsed_ms();
    drop(active);
    let _ = app.emit("star-added", json!({ "count": count, "at_ms": at }));
    Some(count)
}

/// スクショのショートカット。録音中ならそのまま範囲選びを始める（録音に紐付く）。
/// 録音していなければ、開いている録音と再生位置を知っている画面側に頼む。
fn do_snip_hotkey(app: &AppHandle) {
    let recording = app.state::<AppState>().active.lock().unwrap().is_some();
    if recording {
        if let Err(e) = tauri::async_runtime::block_on(crate::attach::start_snip(app.clone(), None, None, false)) {
            let _ = app.emit("warning", e);
        }
    } else {
        let _ = app.emit("screenshot-request", ());
    }
}

/// 設定どおりにショートカットを登録し直す。失敗した分は messages に入れて返す。
fn register_shortcuts(app: &AppHandle) -> Vec<String> {
    let st = app.state::<AppState>();
    let s = st.settings.lock().unwrap().clone();
    let gs = app.global_shortcut();
    let _ = gs.unregister_all();
    let mut msgs = Vec::new();
    let mut parsed: [Option<Shortcut>; 3] = [None, None, None];
    for (i, (name, text)) in [("録音の開始・停止", &s.shortcut_record), ("★", &s.shortcut_star), ("スクショ", &s.shortcut_shot)].into_iter().enumerate() {
        match Shortcut::from_str(text) {
            Ok(sc) => match gs.register(sc) {
                Ok(()) => parsed[i] = Some(sc),
                Err(e) => msgs.push(format!("{name}のショートカット {text} を登録できません（他のアプリが使っている可能性）: {e}")),
            },
            Err(e) => msgs.push(format!("{name}のショートカット「{text}」の書き方が正しくありません: {e}")),
        }
    }
    *st.shortcuts.lock().unwrap() = parsed;
    msgs
}

// ---------------------------------------------------------------- 画面から呼ぶコマンド

#[derive(Serialize)]
struct StateView {
    settings: Settings,
    root: String,
    default_root: String,
    recording: Option<RecordingInfo>,
    busy: HashMap<String, String>,
    heavy: Option<crate::ai::HeavyView>,
    diar: crate::ai::DiarInfo,
    llm_presets: Vec<crate::ai::LlmPreset>,
}

fn state_view(app: &AppHandle) -> StateView {
    let st = app.state::<AppState>();
    let settings = st.settings.lock().unwrap().clone();
    let recording = st.active.lock().unwrap().as_ref().map(|a| a.info.clone());
    let busy = st.busy.lock().unwrap().clone();
    StateView {
        root: settings.root(&st.default_root).display().to_string(),
        default_root: st.default_root.display().to_string(),
        settings,
        recording,
        busy,
        heavy: crate::ai::heavy_view(&st),
        diar: crate::ai::diar_info(app),
        llm_presets: crate::ai::llm_presets(),
    }
}

#[tauri::command]
fn get_state(app: AppHandle) -> StateView {
    state_view(&app)
}

#[tauri::command]
fn list_recordings(app: AppHandle) -> Vec<RecordingSummary> {
    library::list(&app.state::<AppState>().root())
}

#[derive(Serialize)]
struct RecordingView {
    meta: RecordingMeta,
    dir: String,
    mix_path: String,
    notes: Vec<Note>,
    /// 無音を飛ばす再生で飛ばす区間（ミリ秒）
    silence: Vec<[u64; 2]>,
}

#[tauri::command]
fn get_recording(app: AppHandle, id: String) -> Result<RecordingView, String> {
    let root = app.state::<AppState>().root();
    let dir = library::recording_dir(&root, &id).map_err(|e| e.to_string())?;
    let meta = library::load_meta(&dir).map_err(|e| format!("{e:#}"))?;
    let notes = notes::load_notes(&dir).map_err(|e| format!("{e:#}"))?;
    let silence = silence::silence_ranges(&meta.lines, meta.duration_ms);
    Ok(RecordingView { meta, mix_path: dir.join("mix.wav").display().to_string(), dir: dir.display().to_string(), notes, silence })
}

#[tauri::command]
fn set_star(app: AppHandle, id: String, index: usize, star: bool) -> Result<RecordingMeta, String> {
    let st = app.state::<AppState>();
    let _g = st.edit_lock.lock().unwrap();
    st.ensure_editable(&id, "★")?;
    library::set_line_star(&st.root(), &id, index, star).map_err(|e| format!("{e:#}"))
}

/// 行の文字（と話者）を直す。時刻・★は保つ
#[tauri::command]
fn update_line(app: AppHandle, id: String, index: usize, text: String, speaker: Speaker) -> Result<RecordingMeta, String> {
    let st = app.state::<AppState>();
    let _g = st.edit_lock.lock().unwrap();
    st.ensure_editable(&id, "本文")?;
    library::update_line(&st.root(), &id, index, &text, speaker).map_err(|e| format!("{e:#}"))
}

#[tauri::command]
fn set_title(app: AppHandle, id: String, title: String) -> Result<RecordingMeta, String> {
    let st = app.state::<AppState>();
    let _g = st.edit_lock.lock().unwrap();
    st.ensure_editable(&id, "題名")?;
    library::set_title(&st.root(), &id, &title).map_err(|e| format!("{e:#}"))
}

/// メモは本文と別のファイル（notes.md）なので、録音中でも書ける
#[tauri::command]
fn get_notes(app: AppHandle, id: String) -> Result<Vec<Note>, String> {
    let dir = library::recording_dir(&app.state::<AppState>().root(), &id).map_err(|e| e.to_string())?;
    notes::load_notes(&dir).map_err(|e| format!("{e:#}"))
}

#[tauri::command]
fn save_notes(app: AppHandle, id: String, notes: Vec<Note>) -> Result<Vec<Note>, String> {
    let dir = library::recording_dir(&app.state::<AppState>().root(), &id).map_err(|e| e.to_string())?;
    if !dir.is_dir() {
        return Err("録音のフォルダが見つかりません".into());
    }
    notes::save_notes(&dir, &notes).map_err(|e| format!("{e:#}"))
}

/// 全録音から探す
#[tauri::command]
fn search_all(app: AppHandle, folder: String, query: String) -> Vec<RecordingHits> {
    search::search_all(&app.state::<AppState>().root(), &folder, &query, 30, 100)
}

/// 1 つの録音の中を探す（行は全文を返す）
#[tauri::command]
fn search_in(app: AppHandle, id: String, query: String) -> Result<Vec<Hit>, String> {
    let dir = library::recording_dir(&app.state::<AppState>().root(), &id).map_err(|e| e.to_string())?;
    let meta = library::load_meta(&dir).map_err(|e| format!("{e:#}"))?;
    let notes = notes::load_notes(&dir).unwrap_or_default();
    Ok(search::search_meta(&meta, &notes, &query, None, 1000).0)
}

/// 書き出す。保存先はファイル選択ダイアログ。取り消したら None、書けたらそのパス。
#[tauri::command]
async fn export_recording(app: AppHandle, id: String, kind: String) -> Result<Option<String>, String> {
    let kind = ExportKind::parse(&kind).ok_or("書き出しの形式が正しくありません")?;
    let st = app.state::<AppState>();
    if st.busy.lock().unwrap().contains_key(&id) {
        return Err("保存か作り直しの最中は書き出せません。終わってからお試しください".into());
    }
    let dir = library::recording_dir(&st.root(), &id).map_err(|e| e.to_string())?;
    let meta = library::load_meta(&dir).map_err(|e| format!("{e:#}"))?;
    let notes = notes::load_notes(&dir).unwrap_or_default();
    let text = export::render(kind, &meta, &notes);
    let name = format!("{}.{}", export::safe_file_name(&meta.display_title()), kind.ext());
    let Some(path) = app.dialog().file().set_file_name(name).add_filter(kind.label(), &[kind.ext()]).blocking_save_file() else {
        return Ok(None);
    };
    let path = path.into_path().map_err(|e| e.to_string())?;
    // Windows のメモ帳などでも文字化けしないよう BOM 付きの UTF-8 にする（SRT は BOM なし）
    let mut bytes = Vec::new();
    if kind != ExportKind::Srt {
        bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    }
    bytes.extend_from_slice(text.as_bytes());
    std::fs::write(&path, bytes).map_err(|e| format!("{} に書けません: {e}", path.display()))?;
    Ok(Some(path.display().to_string()))
}

/// 再生の設定（無音を飛ばす・速さ）を覚える
#[tauri::command]
fn set_playback_prefs(app: AppHandle, skip_silence: bool, rate: f32) -> Result<Settings, String> {
    let st = app.state::<AppState>();
    let mut s = st.settings.lock().unwrap();
    s.skip_silence = skip_silence;
    s.playback_rate = Settings::clamp_rate(rate);
    s.save(&st.settings_path).map_err(|e| format!("{e:#}"))?;
    Ok(s.clone())
}

#[tauri::command]
fn start_recording(app: AppHandle) -> Result<RecordingInfo, String> {
    do_start(&app)
}

#[tauri::command]
fn stop_recording(app: AppHandle) -> Result<(), String> {
    do_stop(&app)
}

#[tauri::command]
fn mark_star(app: AppHandle) -> Option<usize> {
    do_star(&app)
}

#[tauri::command]
fn save_settings(app: AppHandle, settings: Settings) -> Result<StateView, String> {
    {
        let st = app.state::<AppState>();
        settings.save(&st.settings_path).map_err(|e| format!("{e:#}"))?;
        *st.settings.lock().unwrap() = settings;
        allow_root(&app, &st.root());
    }
    let msgs = register_shortcuts(&app);
    for m in msgs {
        let _ = app.emit("warning", m);
    }
    Ok(state_view(&app))
}

/// 入力デバイスの一覧（有効なものだけ）。COM を使うので専用スレッドで取る。
#[tauri::command]
fn list_input_devices() -> Result<Vec<notate_core::capture::InputDevice>, String> {
    std::thread::spawn(notate_core::capture::list_input_devices)
        .join()
        .map_err(|_| "マイクの一覧を取れませんでした".to_string())?
        .map_err(|e| format!("マイクの一覧を取れませんでした: {e:#}"))
}

/// 出力デバイスの一覧（有効なものだけ。ループバックで録れる元）。
#[tauri::command]
fn list_output_devices() -> Result<Vec<notate_core::capture::OutputDevice>, String> {
    std::thread::spawn(notate_core::capture::list_output_devices)
        .join()
        .map_err(|_| "出力の一覧を取れませんでした".to_string())?
        .map_err(|e| format!("出力の一覧を取れませんでした: {e:#}"))
}

/// ホーム画面の選択欄から、録音に使うマイク（kind = "mic"）か出力（kind = "out"）を選ぶ。
/// 録音中は変えられない（次の録音から使う）。id が空なら Windows の既定。
#[tauri::command]
fn set_audio_device(app: AppHandle, kind: String, id: String, name: String) -> Result<StateView, String> {
    {
        let st = app.state::<AppState>();
        if st.active.lock().unwrap().is_some() {
            return Err("録音中は変えられません。次の録音から使えます".into());
        }
        let mut settings = st.settings.lock().unwrap().clone();
        let name = if id.is_empty() { String::new() } else { name };
        match kind.as_str() {
            "mic" => {
                settings.mic_device_id = id;
                settings.mic_device_name = name;
            }
            "out" => {
                settings.out_device_id = id;
                settings.out_device_name = name;
            }
            _ => return Err("不明なデバイスの種類です".into()),
        }
        settings.save(&st.settings_path).map_err(|e| format!("{e:#}"))?;
        *st.settings.lock().unwrap() = settings;
    }
    Ok(state_view(&app))
}

#[tauri::command]
async fn pick_folder(app: AppHandle) -> Option<String> {
    let p = app.dialog().file().blocking_pick_folder()?;
    p.into_path().ok().map(|p| p.display().to_string())
}

#[tauri::command]
fn open_folder(app: AppHandle, id: Option<String>) -> Result<(), String> {
    let root = app.state::<AppState>().root();
    let dir = match id {
        Some(id) => library::recording_dir(&root, &id).map_err(|e| e.to_string())?,
        None => root,
    };
    std::process::Command::new("explorer").arg(dir).spawn().map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
fn show_main_window(app: AppHandle) {
    show_main(&app);
}

pub fn run() {
    tauri::Builder::default()
        // 2 回目に起動されたら、新しく立ち上げずに開いている窓を前に出す（トレイのアイコンが増えないように）
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| show_main(app)))
        .plugin(tauri_plugin_dialog::init())
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, shortcut, event| {
                    if event.state() != ShortcutState::Pressed {
                        return;
                    }
                    let [rec, star, shot] = *app.state::<AppState>().shortcuts.lock().unwrap();
                    let app = app.clone();
                    if Some(*shortcut) == rec {
                        std::thread::spawn(move || do_toggle(&app));
                    } else if Some(*shortcut) == star {
                        std::thread::spawn(move || {
                            do_star(&app);
                        });
                    } else if Some(*shortcut) == shot {
                        std::thread::spawn(move || do_snip_hotkey(&app));
                    }
                })
                .build(),
        )
        .on_window_event(|window, event| {
            // 窓を閉じてもトレイに残る
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .setup(|app| {
            let handle = app.handle().clone();
            let config_dir = handle.path().app_config_dir()?;
            let settings_path = config_dir.join("settings.json");
            let settings = Settings::load(&settings_path);
            let default_root = handle.path().document_dir()?.join("Notate");
            app.manage(AppState {
                settings: Mutex::new(settings),
                settings_path,
                default_root,
                active: Mutex::new(None),
                busy: Mutex::new(HashMap::new()),
                edit_lock: Mutex::new(()),
                shortcuts: Mutex::new([None, None, None]),
                attach_lock: Mutex::new(()),
                attach_busy: Mutex::new(HashSet::new()),
                snip: Mutex::new(None),
                toggle_item: Mutex::new(None),
                heavy: Mutex::new(None),
                diar_dir: handle.path().app_data_dir()?.join("diar"),
                downloading: Mutex::new(false),
                dl_cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                current_folder: Mutex::new(String::new()),
                index_lock: Mutex::new(()),
            });
            allow_root(&handle, &handle.state::<AppState>().root());

            // 窓は状態を用意したあとで作る（設定から自動で作ると、画面の問い合わせが manage より先に届いて落ちることがある）
            for w in app.config().app.windows.clone() {
                tauri::WebviewWindowBuilder::from_config(&handle, &w)?.build()?;
            }

            // タスクトレイ
            let open = MenuItem::with_id(app, "open", "開く", true, None::<&str>)?;
            let toggle = MenuItem::with_id(app, "toggle", "録音を開始", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "終了", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&open, &toggle, &quit])?;
            *handle.state::<AppState>().toggle_item.lock().unwrap() = Some(toggle);
            let mut tray = TrayIconBuilder::new()
                .tooltip("Notate")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id().as_ref() {
                    "open" => show_main(app),
                    "toggle" => {
                        let app = app.clone();
                        std::thread::spawn(move || do_toggle(&app));
                    }
                    "quit" => {
                        if app.state::<AppState>().active.lock().unwrap().is_some() {
                            let _ = app.emit("warning", "録音中は終了できません。先に録音を止めてください");
                            show_main(app);
                        } else {
                            app.exit(0);
                        }
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                        show_main(tray.app_handle());
                    }
                });
            if let Some(icon) = app.default_window_icon() {
                tray = tray.icon(icon.clone());
            }
            tray.build(app)?;

            for m in register_shortcuts(&handle) {
                eprintln!("[notate] {m}");
                let _ = handle.emit("warning", m);
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_state,
            list_recordings,
            get_recording,
            set_star,
            update_line,
            set_title,
            get_notes,
            save_notes,
            search_all,
            search_in,
            export_recording,
            set_playback_prefs,
            start_recording,
            stop_recording,
            mark_star,
            save_settings,
            list_input_devices,
            list_output_devices,
            set_audio_device,
            pick_folder,
            open_folder,
            show_main_window,
            crate::ai::start_summary,
            crate::ai::start_glossary,
            crate::ai::start_ask,
            crate::ai::clear_ask,
            crate::ai::get_ai,
            crate::ai::render_refs,
            crate::ai::cancel_ai,
            crate::ai::get_diar_info,
            crate::ai::start_diarize,
            crate::ai::rename_other,
            crate::ai::clear_diarization,
            crate::ai::download_diar_models,
            crate::ai::cancel_download,
            crate::ai::start_rebuild,
            crate::attach::get_attachments,
            crate::attach::pick_attach_files,
            crate::attach::attach_paths,
            crate::attach::set_attach_ai,
            crate::attach::set_attach_ms,
            crate::attach::remove_attach,
            crate::attach::open_attach,
            crate::attach::start_snip,
            crate::attach::snip_image,
            crate::attach::snip_finish,
            crate::attach::import_media,
            crate::folders::list_folders,
            crate::folders::create_folder,
            crate::folders::rename_folder,
            crate::folders::delete_folder,
            crate::folders::move_recording,
            crate::folders::set_current_folder,
            crate::folders::get_folder_info,
            crate::folders::get_folder_ai,
            crate::folders::start_folder_ask,
            crate::folders::clear_folder_ask,
            crate::folders::start_folder_summary,
        ])
        .run(tauri::generate_context!())
        .expect("Notate を起動できませんでした");
}
