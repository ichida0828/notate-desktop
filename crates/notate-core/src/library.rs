//! 保存先（普通のフォルダ）の読み書き。録音 1 回が `YYYY-MM-DD_HHMM` のフォルダ 1 つ。

use crate::transcript::{build_transcript_md_with, RecordingMeta, Speaker};
use anyhow::{anyhow, bail, Context, Result};
use serde::Serialize;
use std::path::{Path, PathBuf};

/// 一覧に出す 1 件
#[derive(Debug, Clone, Serialize)]
pub struct RecordingSummary {
    /// ルートからの相対パス（`/` 区切り。ルート直下なら録音のフォルダ名だけ）
    pub id: String,
    /// 入っているフォルダ（ルートは空）
    pub folder: String,
    /// 付けた題名（無ければ空）
    pub title: String,
    pub edited_count: usize,
    pub started_at: String,
    pub duration_ms: u64,
    pub star_count: usize,
    pub line_count: usize,
    pub model: String,
    pub refine: String,
}

/// 一覧に出す要約の冒頭の文字数
pub const SUMMARY_EXCERPT_CHARS: usize = 120;

/// フォルダ名として安全な id か（`..` や区切り文字を弾く）
pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// 録音（またはフォルダ）の id → 絶対パス。id は `/` 区切りの相対パスで、各部分がフォルダ名として正しいものだけ通す。
pub fn recording_dir(root: &Path, id: &str) -> Result<PathBuf> {
    if id.is_empty() {
        bail!("録音の名前が正しくありません");
    }
    crate::folders::rel_dir(root, id).map_err(|_| anyhow!("録音の名前が正しくありません: {id}"))
}

/// 新しい録音フォルダを作る。同じ分に 2 回目なら `_2`、`_3` … を付ける。
pub fn create_recording_dir(root: &Path, now: chrono::NaiveDateTime) -> Result<(String, PathBuf)> {
    create_recording_dir_in(root, "", now)
}

/// フォルダ `folder`（ルートからの相対パス。空ならルート直下）の中に新しい録音フォルダを作る。id はルートからの相対パス。
pub fn create_recording_dir_in(root: &Path, folder: &str, now: chrono::NaiveDateTime) -> Result<(String, PathBuf)> {
    let parent = crate::folders::rel_dir(root, folder)?;
    std::fs::create_dir_all(&parent).with_context(|| format!("{} を作れません", parent.display()))?;
    let base = now.format("%Y-%m-%d_%H%M").to_string();
    let mut leaf = base.clone();
    let mut n = 2;
    while parent.join(&leaf).exists() {
        leaf = format!("{base}_{n}");
        n += 1;
    }
    let dir = parent.join(&leaf);
    std::fs::create_dir(&dir)?;
    Ok((crate::folders::join_rel(folder, &leaf), dir))
}

/// meta.json と transcript.md を書く（一度別名に書いてから置き換える）
pub fn save_meta(dir: &Path, meta: &RecordingMeta) -> Result<()> {
    let json = serde_json::to_string_pretty(meta)?;
    write_atomic(&dir.join("meta.json"), json.as_bytes())?;
    write_transcript(dir, meta)
}

/// transcript.md だけを書く。添付（スクショ・時刻に差し込んだファイル）は attachments.json から読んで本文に差し込む。
fn write_transcript(dir: &Path, meta: &RecordingMeta) -> Result<()> {
    let items = crate::attach::load_or_empty(dir);
    let md = build_transcript_md_with(&meta.heading(), &meta.lines, &|l| meta.line_label(l), &items);
    write_atomic(&dir.join("transcript.md"), md.as_bytes())
}

/// 添付が変わったあとに transcript.md を書き直す。meta.json がまだ無い（録音中・保存中）なら何もしない。
pub fn refresh_transcript(dir: &Path) -> Result<()> {
    if !dir.join("meta.json").is_file() {
        return Ok(());
    }
    let meta = load_meta(dir)?;
    write_transcript(dir, &meta)
}

fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, data).with_context(|| format!("{} に書けません", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("{} に置き換えられません", path.display()))?;
    Ok(())
}

pub fn load_meta(dir: &Path) -> Result<RecordingMeta> {
    let s = std::fs::read_to_string(dir.join("meta.json")).with_context(|| format!("{} の meta.json を読めません", dir.display()))?;
    Ok(serde_json::from_str(s.trim_start_matches('\u{feff}'))?)
}

/// 保存先の全録音の一覧（サブフォルダの中も含む）。新しい順。meta.json の無いフォルダは飛ばす。
pub fn list(root: &Path) -> Vec<RecordingSummary> {
    list_in(root, "")
}

/// フォルダ `folder`（とその下）の録音の一覧。新しい順（録音のフォルダ名＝日時の降順）。
pub fn list_in(root: &Path, folder: &str) -> Vec<RecordingSummary> {
    let Ok(base) = crate::folders::rel_dir(root, folder) else { return Vec::new() };
    let mut out = Vec::new();
    walk(&base, folder, 0, &mut out);
    out.sort_by(|a, b| crate::folders::leaf_of(&b.id).cmp(crate::folders::leaf_of(&a.id)).then(b.id.cmp(&a.id)));
    out
}

fn walk(dir: &Path, rel: &str, depth: usize, out: &mut Vec<RecordingSummary>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.filter_map(|e| e.ok()).filter(|e| e.path().is_dir()) {
        let name = e.file_name().to_string_lossy().into_owned();
        if !crate::folders::valid_folder_name(&name) {
            continue;
        }
        let path = e.path();
        let id = crate::folders::join_rel(rel, &name);
        if crate::folders::is_recording_dir(&path) {
            if let Ok(m) = load_meta(&path) {
                out.push(RecordingSummary {
                    id,
                    folder: rel.to_string(),
                    title: m.title.trim().to_string(),
                    edited_count: m.edited_count(),
                    started_at: m.started_at.clone(),
                    duration_ms: m.duration_ms,
                    star_count: m.star_count(),
                    line_count: m.lines.iter().filter(|l| !l.text.trim().is_empty()).count(),
                    model: m.model.clone(),
                    refine: m.refine.clone(),
                });
            }
        } else if depth < 8 {
            walk(&path, &id, depth + 1, out);
        }
    }
}

/// 行の★を付け外しして保存する
pub fn set_line_star(root: &Path, id: &str, index: usize, star: bool) -> Result<RecordingMeta> {
    let dir = recording_dir(root, id)?;
    let mut meta = load_meta(&dir)?;
    let line = meta.lines.get_mut(index).ok_or_else(|| anyhow!("行 {index} はありません"))?;
    line.star = star;
    save_meta(&dir, &meta)?;
    Ok(meta)
}

/// 行の文字（と話者）を直して保存する。時刻・★は変えない。何も変わらなければ「編集済み」にしない。
pub fn update_line(root: &Path, id: &str, index: usize, text: &str, speaker: Speaker) -> Result<RecordingMeta> {
    let dir = recording_dir(root, id)?;
    let mut meta = load_meta(&dir)?;
    let text = text.trim();
    if text.is_empty() {
        bail!("文字を空にはできません");
    }
    let line = meta.lines.get_mut(index).ok_or_else(|| anyhow!("行 {index} はありません"))?;
    if line.text != text || line.speaker != speaker {
        line.text = text.to_string();
        line.speaker = speaker;
        if speaker == Speaker::Me {
            line.other_no = None;
        }
        line.edited = true;
        save_meta(&dir, &meta)?;
    }
    Ok(meta)
}

/// 相手の話者（「相手N」）の名前を付け替えて保存する。空なら既定名に戻る。
pub fn rename_other(root: &Path, id: &str, no: u32, name: &str) -> Result<RecordingMeta> {
    let dir = recording_dir(root, id)?;
    let mut meta = load_meta(&dir)?;
    if !meta.rename_other(no, name) {
        bail!("相手{no}はいません");
    }
    save_meta(&dir, &meta)?;
    Ok(meta)
}

/// 題名を付ける（空なら日時に戻る）
pub fn set_title(root: &Path, id: &str, title: &str) -> Result<RecordingMeta> {
    let dir = recording_dir(root, id)?;
    let mut meta = load_meta(&dir)?;
    meta.title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    save_meta(&dir, &meta)?;
    Ok(meta)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::{Line, Speaker};
    use chrono::NaiveDate;

    fn root(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("notate-lib-{}-{}", std::process::id(), name));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn meta(id: &str) -> RecordingMeta {
        RecordingMeta {
            version: 1,
            title: String::new(),
            id: id.into(),
            started_at: "2026-12-09 19:30:12".into(),
            duration_ms: 90_000,
            model: "nano".into(),
            refine: "none".into(),
            stars_ms: vec![],
            other_names: Vec::new(),
            lines: vec![
                Line { start_ms: 1000, end_ms: 2000, speaker: Speaker::Me, text: "あ".into(), star: false, edited: false, other_no: None },
                Line { start_ms: 3000, end_ms: 4000, speaker: Speaker::Other, text: "い".into(), star: true, edited: false, other_no: None },
            ],
        }
    }

    #[test]
    fn 相手の名前を付け替えて保存できる() {
        let r = root("rename");
        let id = "2026-12-09_1930";
        let dir = r.join(id);
        std::fs::create_dir_all(&dir).unwrap();
        let mut m = meta(id);
        m.lines[1].other_no = Some(2);
        m.lines[0].other_no = None;
        save_meta(&dir, &m).unwrap();
        let m = rename_other(&r, id, 2, "  山田  さん ").unwrap();
        assert_eq!(m.line_label(&m.lines[1]), "山田 さん");
        assert!(std::fs::read_to_string(dir.join("transcript.md")).unwrap().contains("山田 さん: い"));
        // 空に戻すと既定名
        let m = rename_other(&r, id, 2, "").unwrap();
        assert_eq!(m.line_label(&m.lines[1]), "相手2");
        assert!(m.other_names.is_empty());
        assert!(rename_other(&r, id, 3, "x").is_err());
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn フォルダ名は日時で_同じ分なら連番() {
        let r = root("create");
        let t = NaiveDate::from_ymd_opt(2026, 12, 9).unwrap().and_hms_opt(19, 30, 5).unwrap();
        let (a, _) = create_recording_dir(&r, t).unwrap();
        let (b, dir_b) = create_recording_dir(&r, t).unwrap();
        assert_eq!(a, "2026-12-09_1930");
        assert_eq!(b, "2026-12-09_1930_2");
        assert!(dir_b.is_dir());
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn フォルダの中にも録音のフォルダを作れる_id_はルートからの相対パス() {
        let r = root("create-in");
        let t = NaiveDate::from_ymd_opt(2026, 12, 9).unwrap().and_hms_opt(19, 30, 5).unwrap();
        crate::folders::create_folder(&r, "", "授業").ok(); // ルートがまだ無くても作れる
        let (a, dir_a) = create_recording_dir_in(&r, "", t).unwrap();
        let (b, dir_b) = create_recording_dir_in(&r, "授業", t).unwrap();
        let (c, _) = create_recording_dir_in(&r, "授業", t).unwrap();
        assert_eq!((a.as_str(), b.as_str(), c.as_str()), ("2026-12-09_1930", "授業/2026-12-09_1930", "授業/2026-12-09_1930_2"));
        assert!(dir_a.is_dir() && dir_b.is_dir());
        assert_eq!(recording_dir(&r, &b).unwrap(), dir_b);
        // 正しくない場所・id は断る
        assert!(create_recording_dir_in(&r, "../x", t).is_err());
        assert!(recording_dir(&r, "../x").is_err());
        assert!(recording_dir(&r, "a//b").is_err());
        assert!(recording_dir(&r, "").is_err());
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn 保存すると_meta_と_transcript_が並ぶ() {
        let r = root("save");
        std::fs::create_dir_all(r.join("2026-12-09_1930")).unwrap();
        let dir = r.join("2026-12-09_1930");
        save_meta(&dir, &meta("2026-12-09_1930")).unwrap();
        let md = std::fs::read_to_string(dir.join("transcript.md")).unwrap();
        assert!(md.contains("[00:01] 自分: あ\n"));
        assert!(md.contains("[00:03] 相手: い ★\n"));
        assert!(!dir.join("meta.tmp").exists());
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn 一覧は新しい順で_meta_の無いフォルダは出さない() {
        let r = root("list");
        for id in ["2026-12-08_1000", "2026-12-09_1930"] {
            std::fs::create_dir_all(r.join(id)).unwrap();
            save_meta(&r.join(id), &meta(id)).unwrap();
        }
        std::fs::create_dir_all(r.join("関係ないフォルダ")).unwrap();
        std::fs::create_dir_all(r.join("2026-12-10_0900")).unwrap();
        let l = list(&r);
        assert_eq!(l.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["2026-12-09_1930", "2026-12-08_1000"]);
        assert_eq!(l[0].star_count, 1);
        assert_eq!(l[0].line_count, 2);
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn 行の星を付け外しできる() {
        let r = root("star");
        let id = "2026-12-09_1930";
        std::fs::create_dir_all(r.join(id)).unwrap();
        save_meta(&r.join(id), &meta(id)).unwrap();
        let m = set_line_star(&r, id, 0, true).unwrap();
        assert!(m.lines[0].star);
        let m = set_line_star(&r, id, 1, false).unwrap();
        assert!(!m.lines[1].star);
        assert!(set_line_star(&r, id, 9, true).is_err());
        let md = std::fs::read_to_string(r.join(id).join("transcript.md")).unwrap();
        assert!(md.contains("自分: あ ★"));
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn 添付を足すと_transcript_に画像のリンクが入る() {
        let r = root("attach");
        let id = "2026-12-09_1930";
        let dir = r.join(id);
        std::fs::create_dir_all(&dir).unwrap();
        // 録音中に撮った（meta.json はまだ無い）→ 何も書かない
        crate::attach::add_shot(&dir, b"png", 2_000, "画面の文字").unwrap();
        refresh_transcript(&dir).unwrap();
        assert!(!dir.join("transcript.md").exists());
        // 保存すると差し込まれる（1 行目[00:01]と 2 行目[00:03]の間）
        save_meta(&dir, &meta(id)).unwrap();
        let md = std::fs::read_to_string(dir.join("transcript.md")).unwrap();
        let a = md.find("[00:01] 自分: あ").unwrap();
        let b = md.find("![スクショ 00:02](images/shot-001.png)").unwrap();
        let c = md.find("[00:03] 相手: い").unwrap();
        assert!(a < b && b < c, "{md}");
        assert!(md.contains("> 画像の文字: 画面の文字"));
        // 添付を外して書き直すと消える
        crate::attach::remove(&dir, "a1").unwrap();
        refresh_transcript(&dir).unwrap();
        assert!(!std::fs::read_to_string(dir.join("transcript.md")).unwrap().contains("shot-001"));
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn 危ない_id_は弾く() {
        assert!(!valid_id("../x"));
        assert!(!valid_id("a/b"));
        assert!(!valid_id(""));
        assert!(valid_id("2026-12-09_1930_2"));
        assert!(recording_dir(Path::new("C:\\x"), "..\\y").is_err());
    }

    #[test]
    fn 行を直すと_meta_と_transcript_に残り_読み直せる() {
        let r = root("edit");
        let id = "2026-12-09_1930";
        std::fs::create_dir_all(r.join(id)).unwrap();
        save_meta(&r.join(id), &meta(id)).unwrap();
        // 文字だけ直す。時刻と★は保つ
        let m = update_line(&r, id, 1, "  直した文。 ", Speaker::Other).unwrap();
        assert_eq!(m.lines[1].text, "直した文。");
        assert!(m.lines[1].edited && m.lines[1].star);
        assert_eq!((m.lines[1].start_ms, m.lines[1].end_ms), (3000, 4000));
        assert!(!m.lines[0].edited);
        // 話者の付け替え
        let m = update_line(&r, id, 0, "あ", Speaker::Other).unwrap();
        assert_eq!(m.lines[0].speaker, Speaker::Other);
        assert!(m.lines[0].edited);
        // 読み直し
        let back = load_meta(&r.join(id)).unwrap();
        assert_eq!(back.edited_count(), 2);
        let md = std::fs::read_to_string(r.join(id).join("transcript.md")).unwrap();
        assert!(md.contains("[00:01] 相手: あ
"));
        assert!(md.contains("[00:03] 相手: 直した文。 ★
"));
        assert_eq!(list(&r)[0].edited_count, 2);
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn 同じ内容で確定しても編集済みにならない_空や範囲外は断る() {
        let r = root("edit2");
        let id = "2026-12-09_1930";
        std::fs::create_dir_all(r.join(id)).unwrap();
        save_meta(&r.join(id), &meta(id)).unwrap();
        let m = update_line(&r, id, 0, "あ", Speaker::Me).unwrap();
        assert!(!m.lines[0].edited);
        assert!(update_line(&r, id, 0, "  ", Speaker::Me).is_err());
        assert!(update_line(&r, id, 9, "x", Speaker::Me).is_err());
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn 古い_meta_json_は題名も編集の印も無くても読める() {
        let r = root("old");
        let id = "2026-12-09_1930";
        std::fs::create_dir_all(r.join(id)).unwrap();
        let old = r#"{"version":1,"id":"2026-12-09_1930","started_at":"2026-12-09 19:30:12","duration_ms":1000,"model":"2b","lines":[{"start_ms":0,"end_ms":500,"speaker":"me","text":"a"}]}"#;
        std::fs::write(r.join(id).join("meta.json"), old).unwrap();
        let m = load_meta(&r.join(id)).unwrap();
        assert_eq!(m.title, "");
        assert!(!m.lines[0].edited);
        assert_eq!(m.display_title(), "2026-12-09 19:30");
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn 題名は_meta_と_transcript_の見出しと一覧に出る() {
        let r = root("title");
        let id = "2026-12-09_1930";
        std::fs::create_dir_all(r.join(id)).unwrap();
        save_meta(&r.join(id), &meta(id)).unwrap();
        let md = std::fs::read_to_string(r.join(id).join("transcript.md")).unwrap();
        assert!(md.starts_with("# 2026-12-09 19:30 の録音
"));
        let m = set_title(&r, id, "  第3回   経済学  ").unwrap();
        assert_eq!(m.title, "第3回 経済学");
        let md = std::fs::read_to_string(r.join(id).join("transcript.md")).unwrap();
        assert!(md.starts_with("# 第3回 経済学
"));
        assert_eq!(list(&r)[0].title, "第3回 経済学");
        assert_eq!(load_meta(&r.join(id)).unwrap().display_title(), "第3回 経済学");
        // 空に戻すと日時に戻る
        let m = set_title(&r, id, " ").unwrap();
        assert_eq!(m.display_title(), "2026-12-09 19:30");
        let json = std::fs::read_to_string(r.join(id).join("meta.json")).unwrap();
        assert!(!json.contains("\"title\""));
        let _ = std::fs::remove_dir_all(&r);
    }
}
