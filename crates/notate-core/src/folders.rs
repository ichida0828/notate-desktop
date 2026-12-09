//! フォルダ分け（段階 4）。保存先ルートの下のサブフォルダを「フォルダ」として扱う（エクスプローラーで見ても同じ形）。
//!
//! - 録音の id は、ルートからの相対パス（`/` 区切り。例: `授業/2026-12-09_1930`）。ルート直下の既存の録音は今までどおり
//!   `2026-12-09_1930` のまま読める。
//! - フォルダの id（パス）も同じ形。ルートは空文字。
//! - 録音のフォルダは `meta.json`・`mic.wav`・`system.wav` のどれかがあるフォルダ。それ以外の（`.` で始まらない）
//!   フォルダを「フォルダ」と見なす。`.notate` はフォルダごとの索引・質問・まとめを置く場所で、一覧に出さない。

use anyhow::{anyhow, bail, Context, Result};
use serde::Serialize;
use std::path::{Path, PathBuf};

/// フォルダごとの索引・質問・まとめを置く隠しフォルダ
pub const META_DIR: &str = ".notate";

const MAX_DEPTH: usize = 8;

/// フォルダ名（録音のフォルダ名も）として使えるか。Windows で使えない文字・名前、`.` で始まる名前は不可。
pub fn valid_folder_name(name: &str) -> bool {
    if name.is_empty() || name.chars().count() > 60 || name != name.trim() || name.starts_with('.') || name.ends_with('.') {
        return false;
    }
    if name.chars().any(|c| c.is_control() || matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|')) {
        return false;
    }
    let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str())
        || ((stem.starts_with("COM") || stem.starts_with("LPT")) && stem.len() == 4 && stem.as_bytes()[3].is_ascii_digit() && stem.as_bytes()[3] != b'0');
    !reserved
}

/// 相対パス（`/` 区切り）の各部分。空文字はルート（部分なし）。正しくなければ None。
pub fn split_rel(rel: &str) -> Option<Vec<&str>> {
    if rel.is_empty() {
        return Some(Vec::new());
    }
    let parts: Vec<&str> = rel.split('/').collect();
    if parts.len() > MAX_DEPTH + 1 || !parts.iter().all(|p| valid_folder_name(p)) {
        return None;
    }
    Some(parts)
}

/// ルートからの相対パスの絶対パス。ルート（空）も可。存在は確かめない。
pub fn rel_dir(root: &Path, rel: &str) -> Result<PathBuf> {
    let parts = split_rel(rel).ok_or_else(|| anyhow!("フォルダの名前が正しくありません: {rel}"))?;
    let mut p = root.to_path_buf();
    for s in parts {
        p.push(s);
    }
    Ok(p)
}

/// 録音のフォルダか（録音の保存途中も含める）
pub fn is_recording_dir(p: &Path) -> bool {
    ["meta.json", "mic.wav", "system.wav"].iter().any(|f| p.join(f).is_file())
}

pub fn join_rel(parent: &str, name: &str) -> String {
    if parent.is_empty() {
        name.to_string()
    } else {
        format!("{parent}/{name}")
    }
}

/// 相対パスの親（ルート直下なら空）
pub fn parent_of(rel: &str) -> &str {
    rel.rsplit_once('/').map(|(p, _)| p).unwrap_or("")
}

/// 相対パスの最後の部分
pub fn leaf_of(rel: &str) -> &str {
    rel.rsplit_once('/').map(|(_, l)| l).unwrap_or(rel)
}

/// `id` が `folder`（とその下）に入っているか。`folder` が空ならすべて。
pub fn in_folder(id: &str, folder: &str) -> bool {
    folder.is_empty() || id == folder || id.starts_with(&format!("{folder}/"))
}

/// フォルダの木の 1 つ
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct FolderNode {
    /// ルートからの相対パス（ルートは空）
    pub path: String,
    /// 表示名（ルートは空）
    pub name: String,
    /// このフォルダ直下の録音の数
    pub count: usize,
    /// その下も含めた録音の数
    pub total: usize,
    pub children: Vec<FolderNode>,
}

fn sorted_subdirs(dir: &Path) -> Vec<(String, PathBuf)> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut v: Vec<(String, PathBuf)> = rd
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_dir())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            valid_folder_name(&name).then(|| (name, e.path()))
        })
        .collect();
    v.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()).then(a.0.cmp(&b.0)));
    v
}

fn build_node(dir: &Path, path: &str, name: &str, depth: usize) -> FolderNode {
    let mut count = 0;
    let mut children = Vec::new();
    for (n, p) in sorted_subdirs(dir) {
        if is_recording_dir(&p) {
            count += 1;
        } else if depth < MAX_DEPTH {
            children.push(build_node(&p, &join_rel(path, &n), &n, depth + 1));
        }
    }
    let total = count + children.iter().map(|c| c.total).sum::<usize>();
    FolderNode { path: path.to_string(), name: name.to_string(), count, total, children }
}

/// 保存先ルートから見たフォルダの木（ルート自身が最上位の 1 つ）
pub fn folder_tree(root: &Path) -> FolderNode {
    build_node(root, "", "", 0)
}

/// 木のすべてのフォルダのパス（ルートを含む。上から順）
pub fn flatten(node: &FolderNode) -> Vec<String> {
    let mut v = vec![node.path.clone()];
    for c in &node.children {
        v.extend(flatten(c));
    }
    v
}

/// フォルダがあるか（ルートは常にあるとする）
pub fn folder_exists(root: &Path, rel: &str) -> bool {
    match rel_dir(root, rel) {
        Ok(p) => rel.is_empty() || (p.is_dir() && !is_recording_dir(&p)),
        Err(_) => false,
    }
}

fn clean_name(name: &str) -> Result<String> {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if !valid_folder_name(&name) {
        bail!("フォルダの名前に使えません（空・長すぎる・`\\ / : * ? \" < > |`・先頭が「.」・末尾が「.」などは不可）: {name}");
    }
    Ok(name)
}

/// 親フォルダの下にフォルダを作る。作ったフォルダのパスを返す。
pub fn create_folder(root: &Path, parent: &str, name: &str) -> Result<String> {
    let name = clean_name(name)?;
    if !folder_exists(root, parent) {
        bail!("作る場所のフォルダが見つかりません");
    }
    if split_rel(parent).map_or(true, |p| p.len() >= MAX_DEPTH) {
        bail!("フォルダが深すぎます");
    }
    let rel = join_rel(parent, &name);
    let dir = rel_dir(root, &rel)?;
    if dir.exists() {
        bail!("同じ名前のフォルダか録音がすでにあります: {name}");
    }
    std::fs::create_dir_all(root).ok();
    std::fs::create_dir(&dir).with_context(|| format!("{} を作れません", dir.display()))?;
    Ok(rel)
}

/// フォルダの名前を変える（中の録音の id も変わる）。新しいパスを返す。
pub fn rename_folder(root: &Path, path: &str, new_name: &str) -> Result<String> {
    if path.is_empty() {
        bail!("保存先のルートの名前は変えられません");
    }
    if !folder_exists(root, path) {
        bail!("フォルダが見つかりません");
    }
    let name = clean_name(new_name)?;
    if name == leaf_of(path) {
        return Ok(path.to_string());
    }
    let new_rel = join_rel(parent_of(path), &name);
    let (from, to) = (rel_dir(root, path)?, rel_dir(root, &new_rel)?);
    // 大文字小文字だけの違いは同じ名前として扱われるので、別のものがあるときだけ断る
    if to.exists() && !name.eq_ignore_ascii_case(leaf_of(path)) {
        bail!("同じ名前のフォルダか録音がすでにあります: {name}");
    }
    rename_retry(&from, &to)?;
    Ok(new_rel)
}

/// 中が空のフォルダを消す（`.notate` だけは中身ごと消す）。録音・サブフォルダ・ほかのファイルがあれば消さない。
pub fn delete_folder(root: &Path, path: &str) -> Result<()> {
    if path.is_empty() {
        bail!("保存先のルートは消せません");
    }
    if !folder_exists(root, path) {
        bail!("フォルダが見つかりません");
    }
    let dir = rel_dir(root, path)?;
    for e in std::fs::read_dir(&dir)?.filter_map(|e| e.ok()) {
        if e.file_name().to_string_lossy() != META_DIR {
            bail!("中に録音・フォルダ・ファイルがあるため消せません。先に中身を移すか消してください");
        }
    }
    let meta = dir.join(META_DIR);
    if meta.is_dir() {
        std::fs::remove_dir_all(&meta).with_context(|| format!("{} を消せません", meta.display()))?;
    }
    std::fs::remove_dir(&dir).with_context(|| format!("{} を消せません", dir.display()))?;
    Ok(())
}

/// 録音のフォルダごと、別のフォルダへ移す。新しい id を返す。名前が重なるときは `_2`、`_3` … を付ける。
/// `meta.json` の id も新しいものに合わせる。移す先が今と同じなら何もしない。
pub fn move_recording(root: &Path, id: &str, dest_folder: &str) -> Result<String> {
    if id.is_empty() || split_rel(id).is_none() {
        bail!("録音の名前が正しくありません");
    }
    let from = rel_dir(root, id)?;
    if !from.is_dir() || !is_recording_dir(&from) {
        bail!("録音が見つかりません");
    }
    if !folder_exists(root, dest_folder) {
        bail!("移す先のフォルダが見つかりません");
    }
    if parent_of(id) == dest_folder {
        return Ok(id.to_string());
    }
    let leaf = leaf_of(id);
    let mut new_leaf = leaf.to_string();
    let mut n = 2;
    while rel_dir(root, &join_rel(dest_folder, &new_leaf))?.exists() {
        new_leaf = format!("{leaf}_{n}");
        n += 1;
    }
    let new_id = join_rel(dest_folder, &new_leaf);
    let to = rel_dir(root, &new_id)?;
    rename_retry(&from, &to)?;
    // meta.json の id を合わせる（失敗しても移動自体は済んでいる）
    if let Ok(mut meta) = crate::library::load_meta(&to) {
        meta.id = new_id.clone();
        let _ = crate::library::save_meta(&to, &meta);
    }
    Ok(new_id)
}

/// フォルダの名前の付け替え。再生中の音声などが一瞬つかんでいて失敗することがあるので、少し待って数回試す。
fn rename_retry(from: &Path, to: &Path) -> Result<()> {
    let mut last = None;
    for i in 0..6 {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) => last = Some(e),
        }
        if i < 5 {
            std::thread::sleep(std::time::Duration::from_millis(150));
        }
    }
    Err(anyhow!("{} を {} に移せません（ほかのアプリが使っているかもしれません）: {}", from.display(), to.display(), last.unwrap()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("notate-folders-{}-{}", std::process::id(), name));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    pub(crate) fn test_meta(id: &str) -> crate::transcript::RecordingMeta {
        use crate::transcript::{Line, RecordingMeta, Speaker};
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
            lines: vec![Line { start_ms: 1000, end_ms: 2000, speaker: Speaker::Me, text: "あ".into(), star: false, edited: false, other_no: None }],
        }
    }

    fn rec(root: &Path, id: &str) {
        let dir = rel_dir(root, id).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        crate::library::save_meta(&dir, &test_meta(id)).unwrap();
    }

    #[test]
    fn 名前の検査() {
        for ok in ["授業", "2026-12-09_1930", "経済学 第3回", "a.b"] {
            assert!(valid_folder_name(ok), "{ok}");
        }
        for bad in ["", ".notate", "a/b", "a\\b", "..", ".", "a:", "x?", "con", "COM1", "nul.txt", " a", "a ", "a.", &"あ".repeat(61)] {
            assert!(!valid_folder_name(bad), "{bad}");
        }
        assert!(split_rel("授業/2026-12-09_1930").is_some());
        assert!(split_rel("").unwrap().is_empty());
        assert!(split_rel("../x").is_none());
        assert!(split_rel("a//b").is_none());
        assert!(split_rel("/a").is_none());
    }

    #[test]
    fn フォルダを作って木に出る_ルート直下の録音もそのまま() {
        let r = root("tree");
        rec(&r, "2026-12-08_1000");
        let a = create_folder(&r, "", "授業").unwrap();
        let b = create_folder(&r, &a, "経済").unwrap();
        assert_eq!(b, "授業/経済");
        rec(&r, "授業/2026-12-09_1930");
        rec(&r, "授業/経済/2026-12-10_0900");
        let t = folder_tree(&r);
        assert_eq!((t.count, t.total), (1, 3));
        assert_eq!(t.children.len(), 1);
        assert_eq!(t.children[0].name, "授業");
        assert_eq!((t.children[0].count, t.children[0].total), (1, 2));
        assert_eq!(t.children[0].children[0].path, "授業/経済");
        assert_eq!(flatten(&t), vec!["", "授業", "授業/経済"]);
        // 録音のフォルダはフォルダに数えない
        assert!(!folder_exists(&r, "2026-12-08_1000"));
        assert!(folder_exists(&r, "授業/経済"));
        // 重複・不正・親が無い
        assert!(create_folder(&r, "", "授業").is_err());
        assert!(create_folder(&r, "", "2026-12-08_1000").is_err());
        assert!(create_folder(&r, "", "a/b").is_err());
        assert!(create_folder(&r, "ない", "x").is_err());
        assert!(create_folder(&r, "2026-12-08_1000", "x").is_err());
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn 名前を変えると中の録音の_id_も変わる() {
        let r = root("rename");
        create_folder(&r, "", "旧").unwrap();
        rec(&r, "旧/2026-12-09_1930");
        let n = rename_folder(&r, "旧", "新  フォルダ").unwrap();
        assert_eq!(n, "新 フォルダ");
        assert!(rel_dir(&r, "新 フォルダ/2026-12-09_1930").unwrap().join("meta.json").is_file());
        assert!(!rel_dir(&r, "旧").unwrap().exists());
        // 同名・ルート・存在しない・重複
        assert_eq!(rename_folder(&r, "新 フォルダ", "新 フォルダ").unwrap(), "新 フォルダ");
        assert!(rename_folder(&r, "", "x").is_err());
        assert!(rename_folder(&r, "ない", "x").is_err());
        create_folder(&r, "", "別").unwrap();
        assert!(rename_folder(&r, "別", "新 フォルダ").is_err());
        assert!(rename_folder(&r, "別", "a/b").is_err());
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn 消せるのは中が空のフォルダだけ() {
        let r = root("delete");
        create_folder(&r, "", "空").unwrap();
        create_folder(&r, "", "中身あり").unwrap();
        rec(&r, "中身あり/2026-12-09_1930");
        create_folder(&r, "", "子あり").unwrap();
        create_folder(&r, "子あり", "子").unwrap();
        assert!(delete_folder(&r, "中身あり").is_err());
        assert!(delete_folder(&r, "子あり").is_err());
        assert!(delete_folder(&r, "").is_err());
        assert!(delete_folder(&r, "ない").is_err());
        // .notate だけなら消せる（中身ごと）
        let n = rel_dir(&r, "空").unwrap().join(META_DIR);
        std::fs::create_dir_all(&n).unwrap();
        std::fs::write(n.join("ask.json"), "[]").unwrap();
        delete_folder(&r, "空").unwrap();
        assert!(!rel_dir(&r, "空").unwrap().exists());
        // 知らないファイルがあれば消さない
        std::fs::write(rel_dir(&r, "子あり/子").unwrap().join("memo.txt"), "x").unwrap();
        assert!(delete_folder(&r, "子あり/子").is_err());
        // 録音のフォルダはフォルダとして消せない
        assert!(delete_folder(&r, "中身あり/2026-12-09_1930").is_err());
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn 録音を移すと_id_と_meta_が変わり_中身はそのまま() {
        let r = root("move");
        rec(&r, "2026-12-09_1930");
        std::fs::write(r.join("2026-12-09_1930").join("notes.md"), "- [00:05] メモ\n").unwrap();
        create_folder(&r, "", "授業").unwrap();
        create_folder(&r, "授業", "経済").unwrap();
        let id = move_recording(&r, "2026-12-09_1930", "授業/経済").unwrap();
        assert_eq!(id, "授業/経済/2026-12-09_1930");
        assert!(!r.join("2026-12-09_1930").exists());
        let dir = rel_dir(&r, &id).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("notes.md")).unwrap(), "- [00:05] メモ\n");
        assert_eq!(crate::library::load_meta(&dir).unwrap().id, id);
        // 一覧にも新しい id で出る
        let l = crate::library::list(&r);
        assert_eq!(l.len(), 1);
        assert_eq!((l[0].id.as_str(), l[0].folder.as_str()), ("授業/経済/2026-12-09_1930", "授業/経済"));
        // ルートへ戻す。同じ場所なら何もしない
        assert_eq!(move_recording(&r, &id, "授業/経済").unwrap(), id);
        assert_eq!(move_recording(&r, &id, "").unwrap(), "2026-12-09_1930");
        // 名前が重なれば連番
        rec(&r, "授業/2026-12-09_1930");
        assert_eq!(move_recording(&r, "2026-12-09_1930", "授業").unwrap(), "授業/2026-12-09_1930_2");
        // 存在しない先・存在しない録音・フォルダを録音として移す
        assert!(move_recording(&r, "授業/2026-12-09_1930", "ない").is_err());
        assert!(move_recording(&r, "ない", "授業").is_err());
        assert!(move_recording(&r, "授業", "授業/経済").is_err());
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn フォルダの内側かどうか() {
        assert!(in_folder("a/b/c", ""));
        assert!(in_folder("a/b/c", "a"));
        assert!(in_folder("a/b/c", "a/b"));
        assert!(!in_folder("ab/c", "a"));
        assert!(!in_folder("a", "a/b"));
        assert_eq!(parent_of("a/b/c"), "a/b");
        assert_eq!(parent_of("x"), "");
        assert_eq!(leaf_of("a/b/c"), "c");
    }
}
