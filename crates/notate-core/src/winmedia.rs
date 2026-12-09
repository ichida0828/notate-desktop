//! Windows 内蔵の部品を使う所: 文字認識（Windows.Media.Ocr）、動画・音声から WAV への変換（MediaTranscoder）、
//! 画面の撮影（GDI）。どれも `windows` クレートで呼び、追加の DLL は要らない。
//! WinRT の非同期は `.join()` で待つので、UI のスレッドでなく専用のスレッドで呼ぶこと。

use crate::imaging::Rgba;
use anyhow::{anyhow, bail, Context, Result};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use windows::core::HSTRING;
use windows::Foundation::{AsyncActionProgressHandler, AsyncStatus};
use windows::Globalization::Language;
use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapDecoder, BitmapPixelFormat, BitmapTransform, ColorManagementMode, ExifOrientationMode};
use windows::Media::MediaProperties::{AudioEncodingQuality, MediaEncodingProfile};
use windows::Media::Ocr::OcrEngine;
use windows::Media::Transcoding::{MediaTranscoder, TranscodeFailureReason};
use windows::Storage::{CreationCollisionOption, FileAccessMode, StorageFile, StorageFolder};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT,
    DIB_RGB_COLORS, SRCCOPY,
};
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};

/// このスレッドで WinRT を使えるようにする（すでに初期化済みでも害はない）
pub fn init_winrt() {
    unsafe {
        let _ = RoInitialize(RO_INIT_MULTITHREADED);
    }
}

/// 画面の座標が実際の画素になるよう、このプロセスを DPI 対応にする（アプリ本体は最初から対応済み。確認用の実行ファイル用）
pub fn set_dpi_aware() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

fn path_hstring(p: &Path) -> HSTRING {
    // Windows.Storage は `\\?\` 付きの長い形式を受け付けない
    let s = crate::attach::plain_path(p);
    HSTRING::from(s.replace('/', "\\"))
}

// ---------------------------------------------------------------- OCR

/// 日本語、無ければ英語、それも無ければユーザーの言語で、文字認識の部品を作る
fn ocr_engine() -> Result<OcrEngine> {
    for tag in ["ja", "en-US"] {
        if let Ok(lang) = Language::CreateLanguage(&HSTRING::from(tag)) {
            if let Ok(e) = OcrEngine::TryCreateFromLanguage(&lang) {
                return Ok(e);
            }
        }
    }
    OcrEngine::TryCreateFromUserProfileLanguages().map_err(|_| anyhow!("文字認識の言語（日本語・英語）が Windows に入っていません"))
}

/// 画像ファイルの文字を読む（Windows.Media.Ocr）。返すのは読み取った生の文字（行は改行区切り）。
/// 日本語の文字間の空白は `extract::clean_ocr_text` で取り除く。
pub fn ocr_image_raw(path: &Path) -> Result<String> {
    init_winrt();
    let engine = ocr_engine()?;
    let file = StorageFile::GetFileFromPathAsync(&path_hstring(path))
        .and_then(|op| op.join())
        .with_context(|| format!("{} を開けません", path.display()))?;
    let stream = file.OpenAsync(FileAccessMode::Read)?.join()?;
    let decoder = BitmapDecoder::CreateAsync(&stream)?.join().map_err(|e| anyhow!("画像を読めません（対応していない形式かもしれません）: {e}"))?;
    let (w, h) = (decoder.PixelWidth()?, decoder.PixelHeight()?);
    let max = OcrEngine::MaxImageDimension()?;
    let bitmap = if w.max(h) > max {
        // 大きすぎる画像は、文字認識が受け付ける大きさまで縮める
        let scale = max as f64 / w.max(h) as f64;
        let t = BitmapTransform::new()?;
        t.SetScaledWidth(((w as f64 * scale) as u32).max(1))?;
        t.SetScaledHeight(((h as f64 * scale) as u32).max(1))?;
        decoder
            .GetSoftwareBitmapTransformedAsync(BitmapPixelFormat::Bgra8, BitmapAlphaMode::Premultiplied, &t, ExifOrientationMode::IgnoreExifOrientation, ColorManagementMode::DoNotColorManage)?
            .join()?
    } else {
        decoder.GetSoftwareBitmapConvertedAsync(BitmapPixelFormat::Bgra8, BitmapAlphaMode::Premultiplied)?.join()?
    };
    let result = engine.RecognizeAsync(&bitmap)?.join()?;
    let mut out = Vec::new();
    for line in result.Lines()? {
        out.push(line.Text()?.to_string_lossy());
    }
    Ok(out.join("\n"))
}

/// 画像ファイルの文字を読み、日本語の文字間の空白を取り除いて返す
pub fn ocr_image(path: &Path) -> Result<String> {
    Ok(crate::extract::clean_ocr_text(&ocr_image_raw(path)?))
}

// ---------------------------------------------------------------- 動画・音声 → WAV

fn failure_text(r: TranscodeFailureReason) -> &'static str {
    match r.0 {
        1 => "原因不明の失敗",
        2 => "変換の設定が正しくありません",
        3 => "この形式を読むための部品（コーデック）が Windows に入っていません",
        _ => "変換できない形式です",
    }
}

/// 動画・音声ファイルを 16kHz モノラル 16bit の WAV にする（Windows 内蔵の MediaTranscoder）。
/// `progress` に 0.0〜1.0 を渡す。`cancel` が立つと変換を止めて、中止のエラーを返す。
pub fn transcode_to_wav(src: &Path, dst: &Path, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<()> {
    init_winrt();
    let src_file = StorageFile::GetFileFromPathAsync(&path_hstring(src))
        .and_then(|op| op.join())
        .with_context(|| format!("{} を開けません", src.display()))?;
    let dir = dst.parent().ok_or_else(|| anyhow!("保存先が正しくありません"))?;
    let folder = StorageFolder::GetFolderFromPathAsync(&path_hstring(dir))?.join()?;
    let name = dst.file_name().ok_or_else(|| anyhow!("保存先が正しくありません"))?.to_string_lossy().into_owned();
    let dst_file = folder.CreateFileAsync(&HSTRING::from(name), CreationCollisionOption::ReplaceExisting)?.join()?;

    let profile = MediaEncodingProfile::CreateWav(AudioEncodingQuality::Low)?;
    let audio = profile.Audio()?;
    audio.SetSampleRate(16_000)?;
    audio.SetChannelCount(1)?;
    audio.SetBitsPerSample(16)?;

    let tc = MediaTranscoder::new()?;
    let prep = tc.PrepareFileTranscodeAsync(&src_file, &dst_file, &profile)?.join().map_err(|e| anyhow!("変換を準備できません: {e}"))?;
    if !prep.CanTranscode()? {
        bail!("この形式は変換できません: {}", failure_text(prep.FailureReason()?));
    }
    let op = prep.TranscodeAsync()?;
    let pct = Arc::new(AtomicU64::new(0f64.to_bits()));
    let pct2 = pct.clone();
    op.SetProgress(&AsyncActionProgressHandler::new(move |_, p: windows::core::Ref<f64>| {
        pct2.store((p / 100.0f64).to_bits(), Ordering::Relaxed);
        Ok(())
    }))?;
    let mut cancelled = false;
    loop {
        match op.Status()? {
            AsyncStatus::Started => {
                if cancel.load(Ordering::Relaxed) && !cancelled {
                    cancelled = true;
                    let _ = op.Cancel();
                }
                progress(f64::from_bits(pct.load(Ordering::Relaxed)).clamp(0.0, 1.0));
                std::thread::sleep(std::time::Duration::from_millis(150));
            }
            AsyncStatus::Canceled => return Err(crate::llm::Cancelled.into()),
            _ => break,
        }
    }
    op.GetResults().map_err(|e| anyhow!("変換に失敗しました: {e}"))?;
    progress(1.0);
    Ok(())
}

// ---------------------------------------------------------------- 画面の撮影

/// 主モニターの大きさ（画素）
pub fn primary_screen_size() -> (i32, i32) {
    unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) }
}

/// 主モニター全体を撮る（GDI。重ね窓も含む）
pub fn capture_primary_screen() -> Result<Rgba> {
    let (w, h) = primary_screen_size();
    if w <= 0 || h <= 0 {
        bail!("画面の大きさを取れません");
    }
    unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() {
            bail!("画面を取得できません");
        }
        let mem = CreateCompatibleDC(Some(screen));
        let bmp = CreateCompatibleBitmap(screen, w, h);
        let old = SelectObject(mem, bmp.into());
        let blt = BitBlt(mem, 0, 0, w, h, Some(screen), 0, 0, SRCCOPY | CAPTUREBLT);
        let mut bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // 上から下へ
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut buf = vec![0u8; w as usize * h as usize * 4];
        let got = GetDIBits(mem, bmp, 0, h as u32, Some(buf.as_mut_ptr() as *mut _), &mut bi, DIB_RGB_COLORS);
        SelectObject(mem, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        blt.map_err(|e| anyhow!("画面を撮れませんでした: {e}"))?;
        if got == 0 {
            bail!("画面の画素を読めませんでした");
        }
        for px in buf.chunks_exact_mut(4) {
            px.swap(0, 2); // BGRA → RGBA
            px[3] = 255;
        }
        Rgba::new(w as u32, h as u32, buf)
    }
}
