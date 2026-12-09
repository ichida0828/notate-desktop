//! Tauri の土台: タスクトレイ・ショートカット・窓・画面から呼ぶコマンド。
//! 録音や文字起こしの中身は notate-core / notate-asr にある。

use notate_asr::CrispLoader;
use notate_core::library::{self, RecordingSummary};
use notate_core::session::{Event, EventSink, RecordingSession, SessionConfig};
use notate_core::settings::Settings;
use notate_core::transcript::RecordingMeta;
use notate_core::vad::VadConfig;
use serde::Serialize;
use serde_json::json;
use std::collections::HashMap;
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
struct RecordingInfo {
    id: String,
    /// 開始時刻（UNIX エポックからのミリ秒）。小窓の経過時間の表示に使う
    started_ms: u64,
    stars: usize,
}

struct Active {
    session: RecordingSession,
    info: RecordingInfo,
}

pub struct AppState {
    settings: Mutex<Settings>,
    settings_path: PathBuf,
    default_root: PathBuf,
    active: Mutex<Option<Active>>,
    /// 保存・作り直しの最中の録音（id → 状態）
    busy: Mutex<HashMap<String, String>>,
    shortcuts: Mutex<(Option<Shortcut>, Option<Shortcut>)>,
    toggle_item: Mutex<Option<MenuItem<tauri::Wry>>>,
}

impl AppState {
    fn root(&self) -> PathBuf {
        self.settings.lock().unwrap().root(&self.default_root)
    }
}

/// notate-core のイベントを画面へ流す
struct TauriSink {
    app: AppHandle,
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

fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

/// 録音中の小窓を右下に出す
fn show_mini(app: &AppHandle) {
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
    let cfg = SessionConfig {
        root,
        nano_model: settings.nano_model.clone(),
        big_model: settings.big_model.clone(),
        live_threads: settings.live_threads,
        final_threads: settings.final_threads,
        loader: Arc::new(CrispLoader),
        sink: Arc::new(TauriSink { app: app.clone() }),
        capture: notate_core::device_capture(notate_core::capture::CaptureOptions {
            mic_device_id: settings.mic_device_id.clone(),
            mic_device_name: settings.mic_device_name.clone(),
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

/// 設定どおりにショートカットを登録し直す。失敗した分は messages に入れて返す。
fn register_shortcuts(app: &AppHandle) -> Vec<String> {
    let st = app.state::<AppState>();
    let s = st.settings.lock().unwrap().clone();
    let gs = app.global_shortcut();
    let _ = gs.unregister_all();
    let mut msgs = Vec::new();
    let mut parsed: [Option<Shortcut>; 2] = [None, None];
    for (i, (name, text)) in [("録音の開始・停止", &s.shortcut_record), ("★", &s.shortcut_star)].into_iter().enumerate() {
        match Shortcut::from_str(text) {
            Ok(sc) => match gs.register(sc) {
                Ok(()) => parsed[i] = Some(sc),
                Err(e) => msgs.push(format!("{name}のショートカット {text} を登録できません（他のアプリが使っている可能性）: {e}")),
            },
            Err(e) => msgs.push(format!("{name}のショートカット「{text}」の書き方が正しくありません: {e}")),
        }
    }
    *st.shortcuts.lock().unwrap() = (parsed[0], parsed[1]);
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
}

#[tauri::command]
fn get_recording(app: AppHandle, id: String) -> Result<RecordingView, String> {
    let root = app.state::<AppState>().root();
    let dir = library::recording_dir(&root, &id).map_err(|e| e.to_string())?;
    let meta = library::load_meta(&dir).map_err(|e| format!("{e:#}"))?;
    Ok(RecordingView { meta, mix_path: dir.join("mix.wav").display().to_string(), dir: dir.display().to_string() })
}

#[tauri::command]
fn set_star(app: AppHandle, id: String, index: usize, star: bool) -> Result<RecordingMeta, String> {
    let st = app.state::<AppState>();
    if st.busy.lock().unwrap().contains_key(&id) {
        return Err("保存か作り直しの最中は★を変えられません。終わってからお試しください".into());
    }
    library::set_line_star(&st.root(), &id, index, star).map_err(|e| format!("{e:#}"))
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
        .plugin(tauri_plugin_dialog::init())
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, shortcut, event| {
                    if event.state() != ShortcutState::Pressed {
                        return;
                    }
                    let (rec, star) = *app.state::<AppState>().shortcuts.lock().unwrap();
                    let app = app.clone();
                    if Some(*shortcut) == rec {
                        std::thread::spawn(move || do_toggle(&app));
                    } else if Some(*shortcut) == star {
                        std::thread::spawn(move || {
                            do_star(&app);
                        });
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
                shortcuts: Mutex::new((None, None)),
                toggle_item: Mutex::new(None),
            });
            allow_root(&handle, &handle.state::<AppState>().root());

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
            start_recording,
            stop_recording,
            mark_star,
            save_settings,
            list_input_devices,
            pick_folder,
            open_folder,
            show_main_window,
        ])
        .run(tauri::generate_context!())
        .expect("Notate を起動できませんでした");
}
