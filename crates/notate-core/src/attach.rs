//! 録音に添えるもの（スクショと PC 内のファイル）。録音フォルダの `attachments.json` に持つ。
//!
//! meta.json と分けてあるのは、録音中にも足せるようにするため（meta.json は録音を止めたときに丸ごと書かれ、
//! 作り直しでも書き直される）。画像は `images/`、「AI に読ませる」で抜き出した文字は `attachments/` に置く。
//! ファイルは**リンク**で、元のファイルは複製も変更もしない。

use crate::transcript::{format_timestamp, Line};
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const FILE: &str = "attachments.json";
pub const IMAGES_DIR: &str = "images";
pub const TEXT_DIR: &str = "attachments";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// 撮ったスクショ（録音フォルダの images/ の PNG）
    Shot,
    /// PC 内のファイルへのリンク
    File,
}

/// 添付 1 件
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Attachment {
    pub id: String,
    pub kind: Kind,
    /// 表示名（ファイル名、スクショは「スクショ mm:ss」）
    pub name: String,
    /// スクショは録音フォルダからの相対パス（`images/shot-001.png`）、ファイルは元の場所（絶対パス）
    pub path: String,
    /// 本文に差し込む時刻（ミリ秒）。スクショは撮った時刻。ファイルは「この時刻に差し込む」にしたときだけ。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ms: Option<u64>,
    /// AI（要約・質問）に読ませる
    #[serde(default)]
    pub read_ai: bool,
    /// 画像の説明（OCR で読めた文字）。検索の対象にもなる
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub desc: String,
    /// 抜き出した文字の保存先（録音フォルダからの相対パス）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_file: Option<String>,
    /// 文字を読めなかった理由など（画面に出す）
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

impl Attachment {
    /// 実際のファイルの場所
    pub fn abs_path(&self, dir: &Path) -> PathBuf {
        match self.kind {
            Kind::Shot => dir.join(&self.path),
            Kind::File => PathBuf::from(&self.path),
        }
    }
}

#[derive(Serialize, Deserialize, Default)]
struct Store {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    items: Vec<Attachment>,
}

/// 添付の一覧。ファイルが無ければ空。
pub fn load(dir: &Path) -> Result<Vec<Attachment>> {
    match std::fs::read_to_string(dir.join(FILE)) {
        Ok(s) => {
            let st: Store = serde_json::from_str(s.trim_start_matches('\u{feff}')).with_context(|| format!("{FILE} を読めません"))?;
            Ok(st.items)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(anyhow!("{FILE} を読めません: {e}")),
    }
}

/// 読めなければ空として扱う版（transcript.md の組み立てなど、止めたくない所用）
pub fn load_or_empty(dir: &Path) -> Vec<Attachment> {
    load(dir).unwrap_or_default()
}

/// 別名に書いてから置き換える。空なら消す。
pub fn save(dir: &Path, items: &[Attachment]) -> Result<()> {
    let p = dir.join(FILE);
    if items.is_empty() {
        return match std::fs::remove_file(&p) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(anyhow!("{FILE} を消せません: {e}")),
        };
    }
    let json = serde_json::to_string_pretty(&Store { version: 1, items: items.to_vec() })?;
    let tmp = dir.join("attachments.json.tmp");
    std::fs::write(&tmp, json).with_context(|| format!("{} に書けません", tmp.display()))?;
    std::fs::rename(&tmp, &p).with_context(|| format!("{} に置き換えられません", p.display()))?;
    Ok(())
}

fn next_id(items: &[Attachment]) -> String {
    let max = items.iter().filter_map(|a| a.id.strip_prefix('a').and_then(|n| n.parse::<u32>().ok())).max().unwrap_or(0);
    format!("a{}", max + 1)
}

/// `\\?\` の接頭辞を外す（表示・保存・Windows の API 用）
pub fn plain_path(p: &Path) -> String {
    let s = p.display().to_string();
    s.strip_prefix(r"\\?\").unwrap_or(&s).to_string()
}

/// スクショ（PNG）を保存して添付に加える。`ms` は撮った時刻、`desc` は OCR の文字（空でもよい）。
pub fn add_shot(dir: &Path, png: &[u8], ms: u64, desc: &str) -> Result<Attachment> {
    let mut items = load(dir)?;
    std::fs::create_dir_all(dir.join(IMAGES_DIR))?;
    let mut n = items.iter().filter(|a| a.kind == Kind::Shot).count() + 1;
    let rel = loop {
        let rel = format!("{IMAGES_DIR}/shot-{n:03}.png");
        if !dir.join(&rel).exists() {
            break rel;
        }
        n += 1;
    };
    std::fs::write(dir.join(&rel), png).with_context(|| format!("{rel} に書けません"))?;
    let att = Attachment {
        id: next_id(&items),
        kind: Kind::Shot,
        name: format!("スクショ {}", format_timestamp(ms)),
        path: rel,
        ms: Some(ms),
        read_ai: false,
        desc: desc.trim().to_string(),
        text_file: None,
        note: String::new(),
    };
    items.push(att.clone());
    save(dir, &items)?;
    Ok(att)
}

/// ファイルをリンクとして添える。すでに同じパスがあればそれを返す（false）。
pub fn add_file(dir: &Path, path: &Path) -> Result<(Attachment, bool)> {
    if !path.is_file() {
        bail!("{} は読めるファイルではありません", path.display());
    }
    let abs = plain_path(&path.canonicalize().unwrap_or_else(|_| path.to_path_buf()));
    let mut items = load(dir)?;
    if let Some(a) = items.iter().find(|a| a.kind == Kind::File && a.path.eq_ignore_ascii_case(&abs)) {
        return Ok((a.clone(), false));
    }
    let name = Path::new(&abs).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| abs.clone());
    let att = Attachment { id: next_id(&items), kind: Kind::File, name, path: abs, ms: None, read_ai: false, desc: String::new(), text_file: None, note: String::new() };
    items.push(att.clone());
    save(dir, &items)?;
    Ok((att, true))
}

/// 1 件を書き換えて保存する
pub fn update(dir: &Path, id: &str, f: impl FnOnce(&mut Attachment)) -> Result<Attachment> {
    let mut items = load(dir)?;
    let a = items.iter_mut().find(|a| a.id == id).ok_or_else(|| anyhow!("添付が見つかりません"))?;
    f(a);
    let out = a.clone();
    save(dir, &items)?;
    Ok(out)
}

/// 添付を外す。スクショは画像も消す。ファイルは元のファイルに触れず、抜き出した文字だけ消す。
pub fn remove(dir: &Path, id: &str) -> Result<()> {
    let mut items = load(dir)?;
    let pos = items.iter().position(|a| a.id == id).ok_or_else(|| anyhow!("添付が見つかりません"))?;
    let a = items.remove(pos);
    if a.kind == Kind::Shot {
        let _ = std::fs::remove_file(dir.join(&a.path));
    }
    if let Some(t) = &a.text_file {
        let _ = std::fs::remove_file(dir.join(t));
    }
    save(dir, &items)
}

/// 抜き出した文字を `attachments/<id>.txt` に保存する。保存先（相対パス）を返す。
pub fn save_text(dir: &Path, id: &str, text: &str) -> Result<String> {
    std::fs::create_dir_all(dir.join(TEXT_DIR))?;
    let rel = format!("{TEXT_DIR}/{id}.txt");
    std::fs::write(dir.join(&rel), text).with_context(|| format!("{rel} に書けません"))?;
    Ok(rel)
}

/// 抜き出した文字（無ければ None）
pub fn read_text(dir: &Path, a: &Attachment) -> Option<String> {
    let t = std::fs::read_to_string(dir.join(a.text_file.as_ref()?)).ok()?;
    let t = t.trim_start_matches('\u{feff}').trim().to_string();
    if t.is_empty() {
        None
    } else {
        Some(t)
    }
}

/// 開いたとき危ないので、既定のアプリで開かずフォルダで示すだけにする拡張子
pub fn is_risky_to_open(path: &Path) -> bool {
    const RISKY: [&str; 22] = [
        "exe", "com", "bat", "cmd", "ps1", "psm1", "vbs", "vbe", "js", "jse", "wsf", "wsh", "msi", "msp", "scr", "lnk", "pif", "hta", "cpl", "reg", "jar", "dll",
    ];
    path.extension().map_or(false, |e| RISKY.contains(&e.to_string_lossy().to_lowercase().as_str()))
}

// ---------------------------------------------------------------- 本文への差し込み位置

/// 各時刻 `times[k]` について、本文（開始時刻順）の「何行目の前に入れるか」を返す。
/// 開始時刻がその時刻以前の行の数 = 直前に話された行の次。0 なら先頭、行数なら末尾。
pub fn insert_positions(lines: &[Line], times: &[u64]) -> Vec<usize> {
    times.iter().map(|&t| lines.partition_point(|l| l.start_ms <= t)).collect()
}

/// 本文に差し込むもの（時刻と Markdown のブロック）。時刻のある添付だけ。時刻順（同じなら添付の順）。
pub fn transcript_inserts(items: &[Attachment]) -> Vec<(u64, String)> {
    let mut v: Vec<(u64, String)> = items
        .iter()
        .filter_map(|a| {
            let ms = a.ms?;
            let md = match a.kind {
                Kind::Shot => {
                    let mut s = format!("![{}]({})", a.name, a.path);
                    let d = a.desc.split_whitespace().collect::<Vec<_>>().join(" ");
                    if !d.is_empty() {
                        s.push_str(&format!("\n> 画像の文字: {}", d.chars().take(300).collect::<String>()));
                    }
                    s
                }
                Kind::File => format!("📎 [{}](<{}>)", a.name, a.path.replace('\\', "/")),
            };
            Some((ms, md))
        })
        .collect();
    v.sort_by_key(|(ms, _)| *ms);
    v
}

/// 時刻を持たないファイルの一覧（transcript.md の末尾に付ける）
pub fn transcript_file_list(items: &[Attachment]) -> String {
    let files: Vec<String> =
        items.iter().filter(|a| a.kind == Kind::File && a.ms.is_none()).map(|a| format!("- [{}](<{}>)", a.name, a.path.replace('\\', "/"))).collect();
    if files.is_empty() {
        String::new()
    } else {
        format!("\n## 添付ファイル\n\n{}\n", files.join("\n"))
    }
}

// ---------------------------------------------------------------- AI に渡す資料

/// AI に読ませる資料 1 件
#[derive(Debug, Clone, PartialEq)]
pub struct RefDoc {
    pub name: String,
    pub text: String,
}

/// 要約・質問に渡す資料。スクショの文字（画像の説明）は常に、ファイルは「AI に読ませる」にしたものだけ。
pub fn ref_docs(dir: &Path) -> Vec<RefDoc> {
    load_or_empty(dir)
        .iter()
        .filter_map(|a| {
            let text = match a.kind {
                Kind::Shot => a.desc.trim().to_string(),
                Kind::File if a.read_ai => read_text(dir, a).unwrap_or_else(|| a.desc.trim().to_string()),
                Kind::File => String::new(),
            };
            if text.is_empty() {
                return None;
            }
            let name = match a.kind {
                Kind::Shot => format!("{}（画像の文字）", a.name),
                Kind::File => a.name.clone(),
            };
            Some(RefDoc { name, text })
        })
        .collect()
}

/// `max_chars` 文字を、短い資料から順に取り分を決めて配り、収まらない資料は切り詰める。
fn shares(lens: &[usize], max_chars: usize) -> Vec<usize> {
    let mut order: Vec<usize> = (0..lens.len()).collect();
    order.sort_by_key(|&i| lens[i]);
    let mut left = max_chars;
    let mut out = vec![0; lens.len()];
    for (k, &i) in order.iter().enumerate() {
        let each = left / (lens.len() - k);
        out[i] = lens[i].min(each);
        left -= out[i];
    }
    out
}

/// 資料を出典名つきの 1 つの文字列にする。全体で `max_chars` 文字までに収め、長い資料は後ろを切る。
pub fn format_refs(docs: &[RefDoc], max_chars: usize) -> String {
    if docs.is_empty() || max_chars == 0 {
        return String::new();
    }
    let docs: Vec<RefDoc> = docs.iter().map(|d| RefDoc { name: d.name.clone(), text: d.text.trim().to_string() }).collect();
    let lens: Vec<usize> = docs.iter().map(|d| d.text.chars().count()).collect();
    let alloc = shares(&lens, max_chars);
    let mut out = String::new();
    for (d, (&len, &take)) in docs.iter().zip(lens.iter().zip(alloc.iter())) {
        out.push_str(&format!("■ 出典: {}\n", d.name));
        out.push_str(&d.text.chars().take(take).collect::<String>());
        if take < len {
            out.push_str("…（長いため以下は省略）");
        }
        out.push_str("\n\n");
    }
    out.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::Speaker;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("notate-attach-{}-{}", std::process::id(), name));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn line(ms: u64) -> Line {
        Line { start_ms: ms, end_ms: ms + 500, speaker: Speaker::Me, text: "x".into(), star: false, edited: false, other_no: None }
    }

    #[test]
    fn 差し込み位置は直前に話された行の次() {
        let lines = vec![line(1_000), line(5_000), line(9_000)];
        // 先頭より前 → 0、行の開始と同時刻 → その行の次、途中 → 次の行の前、最後より後 → 末尾
        assert_eq!(insert_positions(&lines, &[0, 999, 1_000, 4_999, 5_000, 8_000, 9_000, 60_000]), vec![0, 0, 1, 1, 2, 2, 3, 3]);
        assert_eq!(insert_positions(&[], &[5]), vec![0]);
        assert!(insert_positions(&lines, &[]).is_empty());
    }

    #[test]
    fn 添付の_meta_は往復でき_古い形式や空でも読める() {
        let d = tmp("roundtrip");
        assert!(load(&d).unwrap().is_empty());
        let shot = add_shot(&d, b"PNGDATA", 83_000, " 読めた 文字 ").unwrap();
        assert_eq!(shot.id, "a1");
        assert_eq!(shot.name, "スクショ 01:23");
        assert_eq!(shot.path, "images/shot-001.png");
        assert_eq!(shot.desc, "読めた 文字");
        assert_eq!(std::fs::read(d.join("images/shot-001.png")).unwrap(), b"PNGDATA");
        let file = d.join("資料 1.txt");
        std::fs::write(&file, "x").unwrap();
        let (f, added) = add_file(&d, &file).unwrap();
        assert!(added);
        assert_eq!((f.id.as_str(), f.kind, f.name.as_str()), ("a2", Kind::File, "資料 1.txt"));
        assert!(!f.path.starts_with(r"\\?\"));
        // 同じファイルは二重に足さない
        let (again, added) = add_file(&d, &file).unwrap();
        assert!(!added);
        assert_eq!(again.id, "a2");
        // 往復
        let back = load(&d).unwrap();
        assert_eq!(back.len(), 2);
        assert_eq!(back[0], shot);
        assert_eq!(back[1].ms, None);
        // 項目の少ない古い形式でも読める
        std::fs::write(d.join(FILE), r#"{"items":[{"id":"a1","kind":"file","name":"n","path":"C:\\x.pdf"}]}"#).unwrap();
        let old = load(&d).unwrap();
        assert!(!old[0].read_ai && old[0].ms.is_none() && old[0].desc.is_empty() && old[0].note.is_empty());
        // 壊れていればエラー、読めなくても止めない版は空
        std::fs::write(d.join(FILE), "{ broken").unwrap();
        assert!(load(&d).is_err());
        assert!(load_or_empty(&d).is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn 書き換えと削除_ファイルの元は消さない() {
        let d = tmp("update");
        let shot = add_shot(&d, b"x", 1_000, "").unwrap();
        let file = d.join("元.pdf");
        std::fs::write(&file, "orig").unwrap();
        let (f, _) = add_file(&d, &file).unwrap();
        let rel = save_text(&d, &f.id, "抜いた文字").unwrap();
        let f = update(&d, &f.id, |a| {
            a.read_ai = true;
            a.text_file = Some(rel.clone());
            a.ms = Some(42_000);
        })
        .unwrap();
        assert_eq!(read_text(&d, &f).as_deref(), Some("抜いた文字"));
        assert!(update(&d, "zz", |_| {}).is_err());
        // ファイルを外しても元のファイルは残り、抜いた文字は消える
        remove(&d, &f.id).unwrap();
        assert!(file.is_file());
        assert!(!d.join(&rel).exists());
        // スクショを外すと画像も消え、空になれば attachments.json も消える
        remove(&d, &shot.id).unwrap();
        assert!(!d.join("images/shot-001.png").exists());
        assert!(!d.join(FILE).exists());
        assert!(remove(&d, &shot.id).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn id_と画像名は外したあとも重ならない() {
        let d = tmp("ids");
        let a = add_shot(&d, b"1", 0, "").unwrap();
        let b = add_shot(&d, b"2", 0, "").unwrap();
        remove(&d, &a.id).unwrap();
        let c = add_shot(&d, b"3", 0, "").unwrap();
        assert_eq!((a.id.as_str(), b.id.as_str(), c.id.as_str()), ("a1", "a2", "a3"));
        assert_ne!(b.path, c.path);
        assert_eq!(std::fs::read(d.join(&b.path)).unwrap(), b"2");
        let _ = std::fs::remove_dir_all(&d);
    }

    fn att(kind: Kind, name: &str, path: &str, ms: Option<u64>, desc: &str) -> Attachment {
        Attachment { id: "a1".into(), kind, name: name.into(), path: path.into(), ms, read_ai: false, desc: desc.into(), text_file: None, note: String::new() }
    }

    #[test]
    fn 本文への差し込みは時刻のあるものだけ_時刻順() {
        let items = vec![
            att(Kind::File, "後.pdf", "C:\\a b\\後.pdf", Some(90_000), ""),
            att(Kind::Shot, "スクショ 00:10", "images/shot-001.png", Some(10_000), "第3回\n人類 進化"),
            att(Kind::File, "印なし.docx", "C:\\x\\印なし.docx", None, ""),
        ];
        let ins = transcript_inserts(&items);
        assert_eq!(ins.len(), 2);
        assert_eq!(ins[0].0, 10_000);
        assert_eq!(ins[0].1, "![スクショ 00:10](images/shot-001.png)\n> 画像の文字: 第3回 人類 進化");
        assert_eq!(ins[1].1, "📎 [後.pdf](<C:/a b/後.pdf>)");
        assert_eq!(transcript_file_list(&items), "\n## 添付ファイル\n\n- [印なし.docx](<C:/x/印なし.docx>)\n");
        assert_eq!(transcript_file_list(&items[..2]), "");
    }

    #[test]
    fn 危ない拡張子は開かない() {
        assert!(is_risky_to_open(Path::new("a.EXE")));
        assert!(is_risky_to_open(Path::new("x.ps1")));
        assert!(!is_risky_to_open(Path::new("a.pdf")));
        assert!(!is_risky_to_open(Path::new("noext")));
    }

    #[test]
    fn ai_に渡す資料は_画像の文字と_読ませたファイルだけ() {
        let d = tmp("refs");
        add_shot(&d, b"x", 5_000, "スライドの文字").unwrap();
        add_shot(&d, b"y", 6_000, "").unwrap(); // 文字が読めなかった画像は入れない
        let f1 = d.join("a.pdf");
        let f2 = d.join("b.docx");
        std::fs::write(&f1, "1").unwrap();
        std::fs::write(&f2, "2").unwrap();
        let (a, _) = add_file(&d, &f1).unwrap();
        let (b, _) = add_file(&d, &f2).unwrap();
        let rel = save_text(&d, &a.id, "PDF の本文").unwrap();
        update(&d, &a.id, |x| {
            x.read_ai = true;
            x.text_file = Some(rel.clone());
        })
        .unwrap();
        let rel2 = save_text(&d, &b.id, "読ませない文書").unwrap();
        update(&d, &b.id, |x| x.text_file = Some(rel2.clone())).unwrap(); // read_ai はオフ
        let docs = ref_docs(&d);
        assert_eq!(docs.len(), 2);
        assert_eq!(docs[0], RefDoc { name: "スクショ 00:05（画像の文字）".into(), text: "スライドの文字".into() });
        assert_eq!(docs[1], RefDoc { name: "a.pdf".into(), text: "PDF の本文".into() });
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn 資料は出典名つきで_長いと切り詰める() {
        let docs = vec![RefDoc { name: "短い.txt".into(), text: "あいう".into() }, RefDoc { name: "長い.pdf".into(), text: "あ".repeat(1000) }];
        let s = format_refs(&docs, 200);
        assert!(s.starts_with("■ 出典: 短い.txt\nあいう\n\n■ 出典: 長い.pdf\n"));
        assert!(s.ends_with("…（長いため以下は省略）"));
        // 短い資料は削られず、余った分が長い資料に回る
        let body_chars = s.split("■ 出典: 長い.pdf\n").nth(1).unwrap().chars().filter(|&c| c == 'あ').count();
        assert_eq!(body_chars, 197);
        // 収まるなら省略しない
        assert!(!format_refs(&docs[..1], 200).contains("省略"));
        assert_eq!(format_refs(&[], 200), "");
        assert_eq!(format_refs(&docs, 0), "");
    }

    #[test]
    fn 取り分は短い資料から決まる() {
        assert_eq!(shares(&[10, 1000, 1000], 300), vec![10, 145, 145]);
        assert_eq!(shares(&[5, 5], 100), vec![5, 5]);
    }
}
