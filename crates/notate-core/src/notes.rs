//! メモ欄（録音フォルダの `notes.md`）。人が読める Markdown で、各項目は `- [mm:ss] 本文`。
//! 複数行のメモは、2 行目以降を半角空白 2 つで字下げして続ける。時刻は秒の単位で持つ。

use crate::transcript::format_timestamp;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

pub const FILE: &str = "notes.md";

/// メモ 1 件。`ms` は録音の先頭からの時刻（再生位置、録音中なら経過時間）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    pub ms: u64,
    pub text: String,
}

/// 秒の単位にそろえ、空のメモを除き、時刻順（同じ時刻なら元の順）に並べる
pub fn normalize(notes: &[Note]) -> Vec<Note> {
    let mut v: Vec<Note> = notes
        .iter()
        .map(|n| Note { ms: n.ms / 1000 * 1000, text: n.text.trim().to_string() })
        .filter(|n| !n.text.is_empty())
        .collect();
    v.sort_by_key(|n| n.ms);
    v
}

pub fn format_notes(notes: &[Note]) -> String {
    let mut out = String::from("# メモ\n\n");
    for n in normalize(notes) {
        let mut it = n.text.lines();
        out.push_str(&format!("- [{}] {}\n", format_timestamp(n.ms), it.next().unwrap_or("")));
        for l in it {
            if l.trim().is_empty() {
                out.push_str("  \n");
            } else {
                out.push_str(&format!("  {l}\n"));
            }
        }
    }
    out
}

/// `[mm:ss]`・`[h:mm:ss]` の時刻をミリ秒に
fn parse_stamp(s: &str) -> Option<u64> {
    let parts: Vec<&str> = s.split(':').collect();
    let nums: Option<Vec<u64>> = parts.iter().map(|p| if p.is_empty() { None } else { p.parse().ok() }).collect();
    let nums = nums?;
    let secs = match nums.as_slice() {
        [m, s] if *s < 60 => m * 60 + s,
        [h, m, s] if *m < 60 && *s < 60 => h * 3600 + m * 60 + s,
        _ => return None,
    };
    Some(secs * 1000)
}

/// `- [mm:ss] 本文` の行から (時刻, 本文) を取り出す
fn parse_item(line: &str) -> Option<(u64, String)> {
    let rest = line.strip_prefix("- [").or_else(|| line.strip_prefix("* ["))?;
    let (stamp, text) = rest.split_once(']')?;
    Some((parse_stamp(stamp.trim())?, text.trim().to_string()))
}

/// 書式に合わない行（見出し・空行など）は読み飛ばす。手で直されていても読める。
pub fn parse_notes(md: &str) -> Vec<Note> {
    let mut notes: Vec<Note> = Vec::new();
    let mut open = false; // 直前が項目で、続きの行を受け付ける
    for raw in md.lines() {
        let line = raw.trim_end();
        if let Some((ms, text)) = parse_item(line) {
            notes.push(Note { ms, text });
            open = true;
        } else if open && raw.starts_with("  ") {
            if let Some(last) = notes.last_mut() {
                last.text.push('\n');
                last.text.push_str(raw[2..].trim_end());
            }
        } else {
            open = false;
        }
    }
    normalize(&notes)
}

/// notes.md が無ければ空
pub fn load_notes(dir: &Path) -> Result<Vec<Note>> {
    let p = dir.join(FILE);
    match std::fs::read_to_string(&p) {
        Ok(s) => Ok(parse_notes(s.trim_start_matches('\u{feff}'))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e).with_context(|| format!("{} を読めません", p.display())),
    }
}

/// 整えて保存し、保存した内容を返す。メモが 1 件も無ければ notes.md は作らない（あれば消す）。
pub fn save_notes(dir: &Path, notes: &[Note]) -> Result<Vec<Note>> {
    let v = normalize(notes);
    let p = dir.join(FILE);
    if v.is_empty() {
        match std::fs::remove_file(&p) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).with_context(|| format!("{} を消せません", p.display())),
        }
        return Ok(v);
    }
    let tmp = p.with_extension("tmp");
    std::fs::write(&tmp, format_notes(&v)).with_context(|| format!("{} に書けません", tmp.display()))?;
    std::fs::rename(&tmp, &p).with_context(|| format!("{} に置き換えられません", p.display()))?;
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(ms: u64, t: &str) -> Note {
        Note { ms, text: t.into() }
    }

    fn tmp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("notate-notes-{}-{}", std::process::id(), name));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn 書式は_時刻_本文() {
        let md = format_notes(&[n(65_400, "あとで調べる"), n(5_400_000, "試験に出る")]);
        assert_eq!(md, "# メモ\n\n- [01:05] あとで調べる\n- [90:00] 試験に出る\n");
    }

    #[test]
    fn 書いて読み直せる_複数行も() {
        let d = tmp("rt");
        let saved = save_notes(&d, &[n(61_000, "一行目\n二行目\n\n四行目"), n(3_000, "先"), n(9_000, "  ")]).unwrap();
        assert_eq!(saved.len(), 2);
        assert_eq!(saved[0], n(3_000, "先")); // 時刻順
        let back = load_notes(&d).unwrap();
        assert_eq!(back, saved);
        assert_eq!(back[1].text, "一行目\n二行目\n\n四行目");
        let md = std::fs::read_to_string(d.join("notes.md")).unwrap();
        assert!(md.contains("- [01:01] 一行目\n  二行目\n"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn 手で直した書式も読める() {
        let md = "\u{feff}# メモ\n\n説明の行\n- [1:02:03] 時間つき\n* [00:10]   アスタリスク\n- [xx] 時刻が壊れている\n- [00:75] 秒が不正\n";
        let notes = parse_notes(md.trim_start_matches('\u{feff}'));
        assert_eq!(notes, vec![n(10_000, "アスタリスク"), n(3_723_000, "時間つき")]);
    }

    #[test]
    fn 秒未満は切り捨てて_全部消すとファイルも消える() {
        let d = tmp("del");
        let saved = save_notes(&d, &[n(12_999, "a")]).unwrap();
        assert_eq!(saved[0].ms, 12_000);
        assert!(d.join("notes.md").is_file());
        assert!(save_notes(&d, &[]).unwrap().is_empty());
        assert!(!d.join("notes.md").exists());
        assert!(load_notes(&d).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }
}
