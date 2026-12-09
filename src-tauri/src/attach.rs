//! 段階 3: スクショ・PC 内ファイルの添付・動画や音声の取り込み（画面から呼ぶコマンド）。
//! 中身（添付の保存形式・文字の抜き出し・変換・取り込みの流れ）は notate-core にある。

use crate::app::AppState;
use crate::ai;
use notate_asr::CrispLoader;
use notate_core::attach::{self, Attachment, Kind};
use notate_core::extract::{self, FileKind};
use notate_core::imaging::{self, Rgba};
use notate_core::import::{run_import, title_from_path, ImportRequest, Stage, MEDIA_EXTS};
use notate_core::library;
use notate_core::llm::is_cancelled;
use notate_core::winmedia;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_dialog::DialogExt;

/// 撮った全画面と、撮った先（録音と時刻）。範囲を選び終わるまで持つ。
pub(crate) struct SnipState {
    id: String,
    ms: u64,
    img: Rgba,
    png: Vec<u8>,
    /// 撮る前に隠したメイン窓を、終わったら戻す
    hid_main: bool,
}

impl SnipState {
    pub(crate) fn id(&self) -> &str {
        &self.id
    }
}

// ---------------------------------------------------------------- 画面に返す形

#[derive(Serialize)]
pub struct AttachView {
    #[serde(flatten)]
    att: Attachment,
    /// 実際のファイルが今もあるか（リンクの先が消えていないか）
    exists: bool,
    /// 実際のファイルの場所（スクショの表示に使う）
    abs: String,
    /// 本文の何行目の前に差し込むか（本文がまだ無い録音中などは None）
    slot: Option<usize>,
    type_label: &'static str,
    /// 文字を取り出せる形式か
    readable: bool,
    /// 文字を取り出している最中か
    busy: bool,
    /// 取り出した文字（画像の文字）の数
    text_chars: usize,
}

fn views(app: &AppHandle, id: &str, dir: &Path) -> Vec<AttachView> {
    let st = app.state::<AppState>();
    let busy = st.attach_busy.lock().unwrap().clone();
    let meta = library::load_meta(dir).ok();
    attach::load_or_empty(dir)
        .into_iter()
        .map(|a| {
            let path = a.abs_path(dir);
            let kind = FileKind::from_path(Path::new(&a.name));
            let slot = a.ms.and_then(|ms| meta.as_ref().map(|m| attach::insert_positions(&m.lines, &[ms])[0]));
            let text_chars = match a.kind {
                Kind::Shot => a.desc.chars().count(),
                Kind::File => attach::read_text(dir, &a).map(|t| t.chars().count()).unwrap_or_else(|| a.desc.chars().count()),
            };
            AttachView {
                exists: path.is_file(),
                abs: path.display().to_string(),
                slot,
                type_label: if a.kind == Kind::Shot { "スクショ" } else { kind.label() },
                readable: a.kind == Kind::Shot || kind.readable(),
                busy: busy.contains(&format!("{id}/{}", a.id)),
                text_chars,
                att: a,
            }
        })
        .collect()
}

fn rec_dir(app: &AppHandle, id: &str) -> Result<PathBuf, String> {
    let root = app.state::<AppState>().root();
    let dir = library::recording_dir(&root, id).map_err(|e| e.to_string())?;
    if !dir.is_dir() {
        return Err("録音が見つかりません".into());
    }
    Ok(dir)
}

fn changed(app: &AppHandle, id: &str) {
    let _ = app.emit("attachments-changed", json!({ "id": id }));
}

/// 添付を書き換えたあとの後始末（本文の transcript.md に反映）。
fn refresh(app: &AppHandle, id: &str, dir: &Path) {
    if let Err(e) = library::refresh_transcript(dir) {
        eprintln!("[notate] transcript.md を書き直せません: {e:#}");
    }
    changed(app, id);
}

#[tauri::command]
pub fn get_attachments(app: AppHandle, id: String) -> Result<Vec<AttachView>, String> {
    let dir = rec_dir(&app, &id)?;
    Ok(views(&app, &id, &dir))
}

// ---------------------------------------------------------------- 文字の抜き出し（別スレッド）

/// ファイルから文字を取り出して保存する。画像は OCR（画像の説明）、それ以外は `attachments/<id>.txt`。
/// `want_ai` なら成功したとき「AI に読ませる」を入れ、失敗したら入れない。
fn spawn_text_job(app: &AppHandle, id: String, att_id: String, want_ai: bool) {
    let key = format!("{id}/{att_id}");
    app.state::<AppState>().attach_busy.lock().unwrap().insert(key.clone());
    changed(app, &id);
    let app = app.clone();
    std::thread::spawn(move || {
        winmedia::init_winrt();
        let st = app.state::<AppState>();
        let done = (|| -> Result<(), String> {
            let dir = rec_dir(&app, &id)?;
            let a = attach::load(&dir).map_err(|e| format!("{e:#}"))?.into_iter().find(|a| a.id == att_id).ok_or("添付が見つかりません")?;
            let path = a.abs_path(&dir);
            let result = if path.is_file() { extract::extract_file(&path, &winmedia::ocr_image).map_err(|e| e.to_string()) } else { Err("ファイルが見つかりません（移動・削除された可能性があります）".to_string()) };
            let _g = st.attach_lock.lock().unwrap();
            let is_image = a.kind == Kind::Shot || FileKind::from_path(&path) == FileKind::Image;
            let saved = match &result {
                Ok(text) if !is_image => Some(attach::save_text(&dir, &att_id, text).map_err(|e| format!("{e:#}"))?),
                _ => None,
            };
            attach::update(&dir, &att_id, |x| match &result {
                Ok(text) => {
                    if is_image {
                        x.desc = text.clone();
                    }
                    if let Some(rel) = &saved {
                        x.text_file = Some(rel.clone());
                    }
                    x.note.clear();
                    if want_ai {
                        x.read_ai = true;
                    }
                }
                Err(msg) => {
                    x.note = msg.clone();
                    if want_ai {
                        x.read_ai = false;
                    }
                }
            })
            .map_err(|e| format!("{e:#}"))?;
            drop(_g);
            refresh(&app, &id, &dir);
            Ok(())
        })();
        st.attach_busy.lock().unwrap().remove(&key);
        if let Err(e) = done {
            let _ = app.emit("warning", format!("文字を取り出せませんでした: {e}"));
        }
        changed(&app, &id);
    });
}

// ---------------------------------------------------------------- ファイルを添える

#[derive(Serialize)]
pub struct AddReport {
    added: usize,
    already: usize,
    skipped: Vec<String>,
}

fn add_paths(app: &AppHandle, id: &str, paths: &[PathBuf]) -> Result<AddReport, String> {
    let dir = rec_dir(app, id)?;
    let st = app.state::<AppState>();
    let mut rep = AddReport { added: 0, already: 0, skipped: Vec::new() };
    for p in paths {
        if !p.is_file() {
            rep.skipped.push(format!("{}（ファイルではありません）", p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));
            continue;
        }
        let res = {
            let _g = st.attach_lock.lock().unwrap();
            attach::add_file(&dir, p)
        };
        match res {
            Ok((a, true)) => {
                rep.added += 1;
                // 画像は文字を読んで説明にする（AI に読ませるかは本人が選ぶ）
                if FileKind::from_path(p) == FileKind::Image {
                    spawn_text_job(app, id.to_string(), a.id.clone(), false);
                }
            }
            Ok((_, false)) => rep.already += 1,
            Err(e) => rep.skipped.push(format!("{}（{e:#}）", p.display())),
        }
    }
    if rep.added > 0 {
        refresh(app, id, &dir);
    }
    Ok(rep)
}

/// ファイル選択（複数）で添える
#[tauri::command]
pub async fn pick_attach_files(app: AppHandle, id: String) -> Result<Option<AddReport>, String> {
    rec_dir(&app, &id)?;
    let Some(files) = app.dialog().file().set_title("録音に添えるファイルを選ぶ").blocking_pick_files() else { return Ok(None) };
    let paths: Vec<PathBuf> = files.into_iter().filter_map(|f| f.into_path().ok()).collect();
    add_paths(&app, &id, &paths).map(Some)
}

/// ドラッグ＆ドロップで添える
#[tauri::command]
pub fn attach_paths(app: AppHandle, id: String, paths: Vec<String>) -> Result<AddReport, String> {
    let paths: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
    add_paths(&app, &id, &paths)
}

/// 「AI に読ませる」を切り替える。文字をまだ取り出していなければ取り出す（PDF などは少し時間がかかる）。
#[tauri::command]
pub fn set_attach_ai(app: AppHandle, id: String, att_id: String, on: bool) -> Result<(), String> {
    let dir = rec_dir(&app, &id)?;
    let st = app.state::<AppState>();
    let a = attach::load(&dir).map_err(|e| format!("{e:#}"))?.into_iter().find(|a| a.id == att_id).ok_or("添付が見つかりません")?;
    let has_text = attach::read_text(&dir, &a).is_some() || !a.desc.trim().is_empty();
    if on && !has_text {
        spawn_text_job(&app, id, att_id, true);
        return Ok(());
    }
    {
        let _g = st.attach_lock.lock().unwrap();
        attach::update(&dir, &att_id, |x| {
            x.read_ai = on;
            if on {
                x.note.clear();
            }
        })
        .map_err(|e| format!("{e:#}"))?;
    }
    refresh(&app, &id, &dir);
    Ok(())
}

/// 「この時刻に差し込む」（ms を渡す）／差し込みを外す（None）
#[tauri::command]
pub fn set_attach_ms(app: AppHandle, id: String, att_id: String, ms: Option<u64>) -> Result<(), String> {
    let dir = rec_dir(&app, &id)?;
    let st = app.state::<AppState>();
    {
        let _g = st.attach_lock.lock().unwrap();
        attach::update(&dir, &att_id, |x| x.ms = ms.map(|m| m / 1000 * 1000)).map_err(|e| format!("{e:#}"))?;
    }
    refresh(&app, &id, &dir);
    Ok(())
}

/// 添付を外す（スクショは画像も消える。ファイルは元のファイルに触れない）
#[tauri::command]
pub fn remove_attach(app: AppHandle, id: String, att_id: String) -> Result<(), String> {
    let dir = rec_dir(&app, &id)?;
    let st = app.state::<AppState>();
    {
        let _g = st.attach_lock.lock().unwrap();
        attach::remove(&dir, &att_id).map_err(|e| format!("{e:#}"))?;
    }
    refresh(&app, &id, &dir);
    Ok(())
}

/// 既定のアプリで開く。ファイルが無ければ分かる文で断る。実行ファイルなど危ない拡張子は開かず、場所を示すだけにする。
#[tauri::command]
pub fn open_attach(app: AppHandle, id: String, att_id: String) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    let dir = rec_dir(&app, &id)?;
    let a = attach::load(&dir).map_err(|e| format!("{e:#}"))?.into_iter().find(|a| a.id == att_id).ok_or("添付が見つかりません")?;
    let path = a.abs_path(&dir);
    if !path.is_file() {
        return Err(format!("ファイルが見つかりません（移動・削除された可能性があります）: {}", path.display()));
    }
    let shown = attach::plain_path(&path);
    if attach::is_risky_to_open(&path) {
        std::process::Command::new("explorer").raw_arg(format!("/select,\"{shown}\"")).spawn().map_err(|e| e.to_string())?;
        return Ok("実行できる形式のファイルなので、開かずに場所を示しました".into());
    }
    std::process::Command::new("explorer").arg(&shown).spawn().map_err(|e| e.to_string())?;
    Ok(String::new())
}

// ---------------------------------------------------------------- スクショ

#[derive(Deserialize)]
pub struct SnipRect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

fn show_mini_if_recording(app: &AppHandle) {
    if app.state::<AppState>().active.lock().unwrap().is_some() {
        crate::app::show_mini(app);
    }
}

fn end_snip(app: &AppHandle) -> Option<SnipState> {
    let s = app.state::<AppState>().snip.lock().unwrap().take();
    if let Some(w) = app.get_webview_window("snip") {
        let _ = w.destroy();
    }
    show_mini_if_recording(app);
    if s.as_ref().map_or(false, |s| s.hid_main) {
        crate::app::show_main(app);
    }
    s
}

/// 範囲選びの重ね窓を出す。録音中なら録音（と経過時間）に、そうでなければ画面が指した録音（と再生位置）に紐付ける。
/// 窓の生成は同期のコマンドから呼ぶとデッドロックするので async にしてある。
#[tauri::command]
pub async fn start_snip(app: AppHandle, id: Option<String>, ms: Option<u64>, hide_main: bool) -> Result<(), String> {
    let st = app.state::<AppState>();
    if st.snip.lock().unwrap().is_some() {
        return Err("スクショの範囲を選んでいる最中です".into());
    }
    let active = st.active.lock().unwrap().as_ref().map(|a| (a.info.id.clone(), a.session.elapsed_ms()));
    let (target, at) = match (active, id, ms) {
        (Some((id, at)), _, _) => (id, at),
        (None, Some(id), Some(at)) => (id, at),
        _ => return Err("スクショを紐付ける録音がありません。録音を開いてから撮ってください".into()),
    };
    rec_dir(&app, &target)?;
    // 隠す: 小窓（常に手前）と、ボタンから撮るときのメイン窓。撮った絵に写らないようにする
    if let Some(w) = app.get_webview_window("mini") {
        let _ = w.hide();
    }
    let mut hid_main = false;
    if hide_main {
        if let Some(w) = app.get_webview_window("main") {
            if w.is_visible().unwrap_or(false) {
                let _ = w.hide();
                hid_main = true;
            }
        }
    }
    tokio_sleep(150).await;
    let img = match winmedia::capture_primary_screen() {
        Ok(i) => i,
        Err(e) => {
            show_mini_if_recording(&app);
            if hid_main {
                crate::app::show_main(&app);
            }
            return Err(format!("画面を撮れませんでした: {e:#}"));
        }
    };
    let png = imaging::encode_png(&img, true).map_err(|e| format!("{e:#}"))?;
    *st.snip.lock().unwrap() = Some(SnipState { id: target, ms: at, img, png, hid_main });
    let built = WebviewWindowBuilder::new(&app, "snip", WebviewUrl::App("snip.html".into()))
        .title("Notate スクショ")
        .decorations(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .position(0.0, 0.0)
        .fullscreen(true)
        .focused(true)
        .build();
    if let Err(e) = built {
        end_snip(&app);
        return Err(format!("範囲選びの窓を開けませんでした: {e}"));
    }
    // 窓が動かなくなっても画面が塞がれたままにならないよう、一定時間で閉じる
    let app2 = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(90));
        if app2.state::<AppState>().snip.lock().unwrap().is_some() {
            end_snip(&app2);
        }
    });
    Ok(())
}

async fn tokio_sleep(ms: u64) {
    let _ = tauri::async_runtime::spawn_blocking(move || std::thread::sleep(std::time::Duration::from_millis(ms))).await;
}

/// 撮った全画面（PNG）。範囲選びの窓の背景に使う
#[tauri::command]
pub fn snip_image(app: AppHandle) -> Result<tauri::ipc::Response, String> {
    let s = app.state::<AppState>();
    let g = s.snip.lock().unwrap();
    let snip = g.as_ref().ok_or("撮影が始まっていません")?;
    Ok(tauri::ipc::Response::new(snip.png.clone()))
}

/// 範囲を決めた（画像の画素の座標）。None なら取り消し。
#[tauri::command]
pub fn snip_finish(app: AppHandle, rect: Option<SnipRect>) -> Result<(), String> {
    let Some(snip) = end_snip(&app) else { return Ok(()) };
    let Some(r) = rect else { return Ok(()) };
    let crop = imaging::crop(&snip.img, r.x.round() as i64, r.y.round() as i64, r.w.round() as i64, r.h.round() as i64).map_err(|e| format!("{e:#}"))?;
    if crop.width < 4 || crop.height < 4 {
        return Ok(());
    }
    let png = imaging::encode_png(&crop, false).map_err(|e| format!("{e:#}"))?;
    let dir = rec_dir(&app, &snip.id)?;
    let st = app.state::<AppState>();
    let att = {
        let _g = st.attach_lock.lock().unwrap();
        attach::add_shot(&dir, &png, snip.ms, "").map_err(|e| format!("{e:#}"))?
    };
    refresh(&app, &snip.id, &dir);
    let _ = app.emit("screenshot-taken", json!({ "id": snip.id, "ms": snip.ms }));
    // 画像の文字を読んで説明にする
    spawn_text_job(&app, snip.id, att.id, false);
    Ok(())
}

// ---------------------------------------------------------------- 動画・音声の取り込み

fn now_started_at() -> (chrono::NaiveDateTime, String) {
    let now = chrono::Local::now().naive_local();
    (now, now.format("%Y-%m-%d %H:%M:%S").to_string())
}

/// 動画・音声を選んで取り込む。選んだら取り込みを別スレッドで始めてすぐ戻る（進み具合は ai-progress、終わりは ai-done）。
/// 取り消したら None。
#[tauri::command]
pub async fn import_media(app: AppHandle) -> Result<Option<String>, String> {
    let st = app.state::<AppState>();
    let model = st.settings.lock().unwrap().big_model.clone();
    if !Path::new(&model).is_file() {
        return Err(format!("文字起こしのモデル（2B）が見つかりません: {model}\n設定の「作り直しのモデル（2B）」で確かめてください"));
    }
    let Some(file) = app
        .dialog()
        .file()
        .set_title("文字起こしする動画・音声を選ぶ")
        .add_filter("動画・音声", &MEDIA_EXTS)
        .add_filter("すべてのファイル", &["*"])
        .blocking_pick_file()
    else {
        return Ok(None);
    };
    let src = file.into_path().map_err(|e| e.to_string())?;
    if !src.is_file() {
        return Err("ファイルを読めません".into());
    }
    let root = st.root();
    let (now, started_at) = now_started_at();
    // 今開いているフォルダに入れる（消えていたらルート）。id はルートからの相対パス
    let folder = {
        let f = st.current_folder.lock().unwrap().clone();
        if notate_core::folders::folder_exists(&root, &f) { f } else { String::new() }
    };
    let (id, dir) = library::create_recording_dir_in(&root, &folder, now).map_err(|e| format!("{e:#}"))?;
    let abort = match ai::begin(&app, &id, "import") {
        Ok(a) => a,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(e);
        }
    };
    let threads = st.settings.lock().unwrap().final_threads;
    let app2 = app.clone();
    let id2 = id.clone();
    std::thread::spawn(move || {
        winmedia::init_winrt();
        let r = (|| -> Result<serde_json::Value, anyhow::Error> {
            let req = ImportRequest {
                dir: &dir,
                id: &id2,
                started_at,
                title: title_from_path(&src),
                model_path: &model,
                threads,
                max_seconds: None,
                cancel: &abort,
            };
            let (a1, i1) = (app2.clone(), id2.clone());
            let abort2 = abort.clone();
            let src2 = src.clone();
            let mut convert = move |dst: &Path, progress: &mut dyn FnMut(f64)| winmedia::transcode_to_wav(&src2, dst, &abort2, progress);
            let meta = run_import(&req, &CrispLoader, &mut convert, &mut |s| match s {
                Stage::Converting(p) => ai::set_progress(&a1, &i1, "import", &format!("音声を取り出しています… {:.0}%", p * 100.0), Some((p * 100.0) as u32)),
                Stage::Preparing => ai::set_progress(&a1, &i1, "import", "声のある区間を探しています…", Some(0)),
                Stage::LoadingModel => ai::set_progress(&a1, &i1, "import", "文字起こしのモデル（2B）を読み込んでいます…", Some(0)),
                Stage::Transcribing { done, total } => ai::set_progress(
                    &a1,
                    &i1,
                    "import",
                    &format!("文字起こししています… {done} / {total}"),
                    Some(if total == 0 { 100 } else { (done * 100 / total) as u32 }),
                ),
            })?;
            Ok(json!({ "id": id2, "lines": meta.lines.len(), "title": meta.title }))
        })();
        // 失敗・中止なら、作りかけの録音フォルダを片付ける
        if r.is_err() {
            let _ = std::fs::remove_dir_all(&dir);
        } else {
            let _ = app2.emit("saved", json!({ "id": id2 }));
        }
        if let Err(e) = &r {
            if !is_cancelled(e) {
                eprintln!("[notate] 取り込みに失敗: {e:#}");
            }
        }
        ai::finish(&app2, &id2, "import", r);
    });
    Ok(Some(id))
}
