//! 設定（settings.json）。Tauri のアプリ設定フォルダに置く。

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// 録音の保存先のルート。空なら `ドキュメント\Notate`
    pub root_dir: String,
    /// その場の文字起こしに使うモデル（Cohere Transcribe 2 Nano）
    pub nano_model: String,
    /// 録音後の作り直しに使うモデル（Cohere Transcribe 2、2B）
    pub big_model: String,
    /// 録音の開始・停止
    pub shortcut_record: String,
    /// ★（今の時刻に印）
    pub shortcut_star: String,
    /// 録音中の文字起こしのスレッド数
    pub live_threads: u32,
    /// 作り直しのスレッド数
    pub final_threads: u32,
    /// 録音に使うマイクの WASAPI デバイス ID。空なら Windows の既定
    pub mic_device_id: String,
    /// 選んだマイクの表示名（見つからないときの案内用）
    pub mic_device_name: String,
    /// 再生で、両方の音が無音の区間を飛ばす
    pub skip_silence: bool,
    /// 再生の速さ（0.75〜2.0）
    pub playback_rate: f32,
}

impl Default for Settings {
    fn default() -> Self {
        let home = std::env::var("USERPROFILE").unwrap_or_else(|_| ".".into());
        Settings {
            root_dir: String::new(),
            nano_model: format!("{home}\\models\\cohere-transcribe-2-nano\\cohere-transcribe-2-nano-q8_0.gguf"),
            big_model: format!("{home}\\models\\cohere-transcribe-2\\cohere-transcribe-2-q5_k.gguf"),
            shortcut_record: "Ctrl+Alt+R".into(),
            shortcut_star: "Ctrl+Alt+B".into(),
            live_threads: 4,
            final_threads: 6,
            mic_device_id: String::new(),
            mic_device_name: String::new(),
            skip_silence: false,
            playback_rate: 1.0,
        }
    }
}

impl Settings {
    /// 読めない・無いときは既定値。足りない項目は既定値で埋める。
    pub fn load(path: &Path) -> Settings {
        match std::fs::read_to_string(path) {
            Ok(s) => serde_json::from_str(s.trim_start_matches('\u{feff}')).unwrap_or_default(),
            Err(_) => Settings::default(),
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let s = serde_json::to_string_pretty(self)?;
        std::fs::write(path, s).with_context(|| format!("{} に書けません", path.display()))
    }

    /// 再生の速さを 0.75〜2.0 に収める（壊れた値は 1.0）
    pub fn clamp_rate(rate: f32) -> f32 {
        if rate.is_finite() {
            rate.clamp(0.75, 2.0)
        } else {
            1.0
        }
    }

    /// 保存先のルート。空なら `default_root`（ドキュメント\Notate）。
    pub fn root(&self, default_root: &Path) -> PathBuf {
        if self.root_dir.trim().is_empty() {
            default_root.to_path_buf()
        } else {
            PathBuf::from(self.root_dir.trim())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 既定のショートカットとスレッド数() {
        let s = Settings::default();
        assert_eq!(s.shortcut_record, "Ctrl+Alt+R");
        assert_eq!(s.shortcut_star, "Ctrl+Alt+B");
        assert!(s.nano_model.ends_with("cohere-transcribe-2-nano-q8_0.gguf"));
        assert!(s.big_model.ends_with("cohere-transcribe-2-q5_k.gguf"));
    }

    #[test]
    fn 一部の項目だけの設定でも読めて残りは既定() {
        let dir = std::env::temp_dir().join(format!("notate-set-{}", std::process::id()));
        let p = dir.join("settings.json");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&p, "\u{feff}{\"shortcut_star\": \"Ctrl+Alt+S\"}").unwrap();
        let s = Settings::load(&p);
        assert_eq!(s.shortcut_star, "Ctrl+Alt+S");
        assert_eq!(s.shortcut_record, "Ctrl+Alt+R");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn 保存して読み直せる() {
        let dir = std::env::temp_dir().join(format!("notate-set2-{}", std::process::id()));
        let p = dir.join("sub").join("settings.json");
        let mut s = Settings::default();
        s.root_dir = "D:\\録音".into();
        s.save(&p).unwrap();
        assert_eq!(Settings::load(&p), s);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn マイクの項目が無い古い設定でも読めて既定のマイクになる() {
        let dir = std::env::temp_dir().join(format!("notate-set3-{}", std::process::id()));
        let p = dir.join("settings.json");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&p, "{\"shortcut_record\": \"Ctrl+Alt+Q\", \"live_threads\": 2}").unwrap();
        let s = Settings::load(&p);
        assert_eq!(s.mic_device_id, "");
        assert_eq!(s.mic_device_name, "");
        assert_eq!(s.shortcut_record, "Ctrl+Alt+Q");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn マイクの項目を保存して読み直せる() {
        let dir = std::env::temp_dir().join(format!("notate-set4-{}", std::process::id()));
        let p = dir.join("settings.json");
        let mut s = Settings::default();
        s.mic_device_id = "{0.0.1.00000000}.{abc-123}".into();
        s.mic_device_name = "マイク配列 (Senary Audio)".into();
        s.save(&p).unwrap();
        let t = Settings::load(&p);
        assert_eq!(t.mic_device_id, "{0.0.1.00000000}.{abc-123}");
        assert_eq!(t.mic_device_name, "マイク配列 (Senary Audio)");
        assert_eq!(t, s);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn 保存先が空なら既定を使う() {
        let s = Settings::default();
        assert_eq!(s.root(Path::new("X:\\Notate")), PathBuf::from("X:\\Notate"));
        let mut t = s.clone();
        t.root_dir = "D:\\a".into();
        assert_eq!(t.root(Path::new("X:\\Notate")), PathBuf::from("D:\\a"));
    }

    #[test]
    fn 再生の設定は無くても既定で読め_保存して読み直せる() {
        let dir = std::env::temp_dir().join(format!("notate-set5-{}", std::process::id()));
        let p = dir.join("settings.json");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&p, "{\"live_threads\": 2}").unwrap();
        let s = Settings::load(&p);
        assert!(!s.skip_silence);
        assert_eq!(s.playback_rate, 1.0);
        let mut t = s.clone();
        t.skip_silence = true;
        t.playback_rate = 1.5;
        t.save(&p).unwrap();
        assert_eq!(Settings::load(&p), t);
        assert_eq!(Settings::clamp_rate(3.0), 2.0);
        assert_eq!(Settings::clamp_rate(0.1), 0.75);
        assert_eq!(Settings::clamp_rate(f32::NAN), 1.0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
