//! フォルダの索引（段階 4）。フォルダ（とその下）の全録音の本文を段落に分け、語の一致で段落を探す（BM25）。
//!
//! - 段落: 本文の行を、一定の文字数・時間でまとめたもの。各行は時刻・話者つき（`PromptLine`）。
//! - 検索: BM25。日本語は文字の 2-gram と 3-gram、英数字は単語をそのまま語にする（形態素解析も埋め込みモデルも使わない）。
//!   全角半角・かなカナ・大文字小文字は `search::normalize` で揃える。
//! - 保存: `<フォルダ>/.notate/index.json` に段落を保存する。録音の追加・編集・移動・削除は、録音ごとの中身の
//!   ハッシュ（題名・日時・本文の SHA-256。録音の id・★・メモは含めない）で見分け、変わった録音だけ作り直す。
//!   BM25 の表は保存せず、読み込むときにメモリ上で作る（数十万字でも一瞬）。
//! - 差し込み口: 埋め込みモデルが入ったときのために `Embedder` と順位の合成（`rrf`）だけ置いてある。今は使わない。

use crate::download::sha256_hex_bytes;
use crate::folders::{self, META_DIR};
use crate::library;
use crate::llm::prompts::{prompt_lines, render_lines, PromptLine};
use crate::search::normalize;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub const INDEX_FILE: &str = "index.json";
const VERSION: u32 = 1;

/// 段落の目安の大きさ（文字数）と時間
pub const PARA_MAX_CHARS: usize = 600;
pub const PARA_MAX_MS: u64 = 300_000;
/// この文字数を超えていて、行の間が `PARA_GAP_MS` 以上あいたら、そこで区切る
const PARA_MIN_CHARS: usize = 200;
const PARA_GAP_MS: u64 = 45_000;

/// 段落 1 つ
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Para {
    /// 最初の行の時刻
    pub start_ms: u64,
    /// 最後の行の時刻
    pub end_ms: u64,
    pub lines: Vec<PromptLine>,
}

impl Para {
    /// `[mm:ss] 話者: 本文` の行を並べた文字列（AI に渡す形）
    pub fn render(&self) -> String {
        render_lines(&self.lines)
    }
    /// 検索用の文字列（時刻・話者は含めない）
    pub fn plain(&self) -> String {
        self.lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join("\n")
    }
    pub fn chars(&self) -> usize {
        self.lines.iter().map(|l| l.render().chars().count() + 1).sum()
    }
}

/// 本文の行を段落に分ける。文字数 `max_chars` か時間 `max_ms` を超えそうなところ、または長い間（話の切れ目）のところで区切る。
/// 行の途中では切らない（1 行が長くてもその行だけで 1 段落）。
pub fn split_paragraphs(lines: &[PromptLine], max_chars: usize, max_ms: u64) -> Vec<Para> {
    let mut out: Vec<Para> = Vec::new();
    let mut cur: Vec<PromptLine> = Vec::new();
    let mut chars = 0usize;
    let flush = |cur: &mut Vec<PromptLine>, out: &mut Vec<Para>| {
        if !cur.is_empty() {
            let lines = std::mem::take(cur);
            out.push(Para { start_ms: lines[0].start_ms, end_ms: lines[lines.len() - 1].start_ms, lines });
        }
    };
    for l in lines {
        let c = l.render().chars().count() + 1;
        if let Some(first) = cur.first() {
            let last = cur.last().unwrap();
            let too_big = chars + c > max_chars;
            let too_long = l.start_ms.saturating_sub(first.start_ms) >= max_ms;
            let gap = chars >= PARA_MIN_CHARS && l.start_ms.saturating_sub(last.start_ms) >= PARA_GAP_MS;
            if too_big || too_long || gap {
                flush(&mut cur, &mut out);
                chars = 0;
            }
        }
        cur.push(l.clone());
        chars += c;
    }
    flush(&mut cur, &mut out);
    out
}

// ---------------------------------------------------------------- 索引の中身と保存

/// 索引に入っている録音 1 つ
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IndexedRec {
    /// ルートからの相対パス（移動すると変わる）
    pub id: String,
    /// 録音の開始日時（`meta.json` の started_at）。移動・名前の付け替えで変わらない目印
    pub key: String,
    pub title: String,
    pub duration_ms: u64,
    /// 題名・日時・本文の SHA-256
    pub hash: String,
    pub paras: Vec<Para>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FolderIndex {
    #[serde(default)]
    pub version: u32,
    pub recs: Vec<IndexedRec>,
}

impl FolderIndex {
    pub fn para_count(&self) -> usize {
        self.recs.iter().map(|r| r.paras.len()).sum()
    }
}

/// 更新の内訳
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct UpdateStats {
    /// 中身が変わらず、そのまま使った録音
    pub reused: usize,
    /// 別のフォルダへ移された（中身は同じ）録音
    pub moved: usize,
    /// 新しい・編集された録音（段落を作り直した）
    pub rebuilt: usize,
    /// なくなった録音
    pub removed: usize,
}

pub fn index_path(folder_dir: &Path) -> PathBuf {
    folder_dir.join(META_DIR).join(INDEX_FILE)
}

/// 保存されている索引。無い・壊れている・古い版なら None。
pub fn load_index(folder_dir: &Path) -> Option<FolderIndex> {
    let s = std::fs::read_to_string(index_path(folder_dir)).ok()?;
    let idx: FolderIndex = serde_json::from_str(s.trim_start_matches('\u{feff}')).ok()?;
    (idx.version == VERSION).then_some(idx)
}

fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).with_context(|| format!("{} を作れません", d.display()))?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, data).with_context(|| format!("{} に書けません", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("{} に置き換えられません", path.display()))?;
    Ok(())
}

/// 録音の中身のハッシュ。id・★・メモは含めない（移動しても、★を付けても変わらない）。
pub fn content_hash(title: &str, started_at: &str, lines: &[PromptLine]) -> String {
    sha256_hex_bytes(format!("{}\n{}\n{}", title.trim(), started_at, render_lines(lines)).as_bytes())
}

/// フォルダ（とその下）の索引を、今の録音に合わせて作り直す。変わっていない録音の段落はそのまま使う。
/// 変わったとき（と、初めて）だけ `.notate/index.json` に書く。
pub fn update_index(root: &Path, folder: &str) -> Result<(FolderIndex, UpdateStats)> {
    let fdir = folders::rel_dir(root, folder)?;
    let old = load_index(&fdir).unwrap_or_default();
    let mut stats = UpdateStats::default();

    struct Cur {
        id: String,
        key: String,
        title: String,
        duration_ms: u64,
        hash: String,
        lines: Vec<PromptLine>,
    }
    let mut cur: Vec<Cur> = Vec::new();
    for s in library::list_in(root, folder) {
        let Ok(dir) = library::recording_dir(root, &s.id) else { continue };
        let Ok(meta) = library::load_meta(&dir) else { continue };
        let lines = prompt_lines(&meta);
        let title = meta.display_title();
        let hash = content_hash(&meta.title, &meta.started_at, &lines);
        cur.push(Cur { id: s.id, key: meta.started_at.clone(), title, duration_ms: meta.duration_ms, hash, lines });
    }

    let mut used = vec![false; old.recs.len()];
    let mut recs: Vec<Option<IndexedRec>> = (0..cur.len()).map(|_| None).collect();
    // 1 回目: 同じ id で中身も同じものはそのまま
    for (i, c) in cur.iter().enumerate() {
        if let Some(j) = old.recs.iter().enumerate().position(|(j, o)| !used[j] && o.id == c.id && o.hash == c.hash) {
            used[j] = true;
            let o = &old.recs[j];
            recs[i] = Some(IndexedRec { id: c.id.clone(), key: c.key.clone(), title: c.title.clone(), duration_ms: c.duration_ms, hash: c.hash.clone(), paras: o.paras.clone() });
            stats.reused += 1;
        }
    }
    // 2 回目: id が変わったが中身が同じもの（移動・フォルダの名前変更）
    for (i, c) in cur.iter().enumerate() {
        if recs[i].is_some() {
            continue;
        }
        if let Some(j) = old.recs.iter().enumerate().position(|(j, o)| !used[j] && o.hash == c.hash) {
            used[j] = true;
            recs[i] = Some(IndexedRec { id: c.id.clone(), key: c.key.clone(), title: c.title.clone(), duration_ms: c.duration_ms, hash: c.hash.clone(), paras: old.recs[j].paras.clone() });
            stats.moved += 1;
        }
    }
    // 残りは作り直す
    for (i, c) in cur.iter().enumerate() {
        if recs[i].is_none() {
            recs[i] = Some(IndexedRec {
                id: c.id.clone(),
                key: c.key.clone(),
                title: c.title.clone(),
                duration_ms: c.duration_ms,
                hash: c.hash.clone(),
                paras: split_paragraphs(&c.lines, PARA_MAX_CHARS, PARA_MAX_MS),
            });
            stats.rebuilt += 1;
        }
    }
    stats.removed = used.iter().filter(|u| !**u).count();

    let mut recs: Vec<IndexedRec> = recs.into_iter().flatten().collect();
    recs.sort_by(|a, b| a.key.cmp(&b.key).then(a.id.cmp(&b.id)));
    let idx = FolderIndex { version: VERSION, recs };
    let changed = stats.moved + stats.rebuilt + stats.removed > 0 || load_index(&fdir).as_ref() != Some(&idx);
    if changed && (!idx.recs.is_empty() || index_path(&fdir).is_file()) {
        write_atomic(&index_path(&fdir), serde_json::to_string(&idx)?.as_bytes())?;
    }
    Ok((idx, stats))
}

// ---------------------------------------------------------------- 語の一致による検索（BM25）

/// 検索用の語に分ける。英数字は連続を 1 語に、日本語など（英数字以外の文字の連続）は文字の 2-gram と 3-gram
/// （1 文字だけの連続はその 1 文字）。句読点・空白は区切り。
pub fn tokenize(text: &str) -> Vec<String> {
    let n = normalize(text);
    let mut out = Vec::new();
    let mut run: Vec<char> = Vec::new();
    let mut ascii = false;
    let flush = |run: &mut Vec<char>, ascii: bool, out: &mut Vec<String>| {
        if run.is_empty() {
            return;
        }
        if ascii {
            out.push(run.iter().collect());
        } else if run.len() == 1 {
            out.push(run.iter().collect());
        } else {
            for w in run.windows(2) {
                out.push(w.iter().collect());
            }
            for w in run.windows(3) {
                out.push(w.iter().collect());
            }
        }
        run.clear();
    };
    for c in n.chars {
        let word = c.is_alphanumeric() || c == 'ー';
        if !word {
            flush(&mut run, ascii, &mut out);
            continue;
        }
        let a = c.is_ascii_alphanumeric();
        if !run.is_empty() && a != ascii {
            flush(&mut run, ascii, &mut out);
        }
        ascii = a;
        run.push(c);
    }
    flush(&mut run, ascii, &mut out);
    out
}

const K1: f64 = 1.2;
const B: f64 = 0.75;

/// 文書（段落）の集まりの BM25 表
pub struct Bm25 {
    lens: Vec<f64>,
    avg: f64,
    postings: HashMap<String, Vec<(u32, u32)>>,
}

impl Bm25 {
    pub fn new<'a>(docs: impl Iterator<Item = &'a str>) -> Bm25 {
        let mut lens = Vec::new();
        let mut postings: HashMap<String, Vec<(u32, u32)>> = HashMap::new();
        for (i, d) in docs.enumerate() {
            let toks = tokenize(d);
            lens.push(toks.len() as f64);
            let mut tf: HashMap<String, u32> = HashMap::new();
            for t in toks {
                *tf.entry(t).or_insert(0) += 1;
            }
            for (t, n) in tf {
                postings.entry(t).or_default().push((i as u32, n));
            }
        }
        let avg = if lens.is_empty() { 1.0 } else { (lens.iter().sum::<f64>() / lens.len() as f64).max(1.0) };
        Bm25 { lens, avg, postings }
    }

    pub fn len(&self) -> usize {
        self.lens.len()
    }

    /// 得点の高い順に (文書の番号, 得点)。得点が 0 のものは含めない。同点は番号の小さい順。
    pub fn search(&self, query: &str, k: usize) -> Vec<(usize, f64)> {
        let n = self.lens.len() as f64;
        let mut uniq: Vec<String> = tokenize(query);
        uniq.sort();
        uniq.dedup();
        let mut score: HashMap<u32, f64> = HashMap::new();
        for t in uniq {
            let Some(p) = self.postings.get(&t) else { continue };
            let df = p.len() as f64;
            let idf = (1.0 + (n - df + 0.5) / (df + 0.5)).ln();
            for &(d, tf) in p {
                let tf = tf as f64;
                let norm = K1 * (1.0 - B + B * self.lens[d as usize] / self.avg);
                *score.entry(d).or_insert(0.0) += idf * tf * (K1 + 1.0) / (tf + norm);
            }
        }
        let mut v: Vec<(usize, f64)> = score.into_iter().filter(|(_, s)| *s > 0.0).map(|(d, s)| (d as usize, s)).collect();
        v.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal).then(a.0.cmp(&b.0)));
        v.truncate(k);
        v
    }
}

/// 索引の段落を検索する入れ物
pub struct Searcher<'a> {
    pub index: &'a FolderIndex,
    bm25: Bm25,
    /// 文書の番号 → (録音の番号, 段落の番号)
    map: Vec<(usize, usize)>,
}

/// 当たった段落
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Found {
    pub rec: usize,
    pub para: usize,
    pub score: f64,
}

impl<'a> Searcher<'a> {
    pub fn new(index: &'a FolderIndex) -> Searcher<'a> {
        let mut map = Vec::new();
        let mut texts = Vec::new();
        for (ri, r) in index.recs.iter().enumerate() {
            for (pi, p) in r.paras.iter().enumerate() {
                map.push((ri, pi));
                texts.push(p.plain());
            }
        }
        Searcher { index, bm25: Bm25::new(texts.iter().map(|s| s.as_str())), map }
    }

    pub fn search(&self, query: &str, k: usize) -> Vec<Found> {
        self.bm25.search(query, k).into_iter().map(|(d, score)| Found { rec: self.map[d].0, para: self.map[d].1, score }).collect()
    }

    pub fn para(&self, f: &Found) -> &Para {
        &self.index.recs[f.rec].paras[f.para]
    }
}

// ---------------------------------------------------------------- 埋め込みの差し込み口（今は使わない）

/// 段落の埋め込みを作るもの。手元に埋め込みモデルが入ったら、これを実装して `rrf` で BM25 の順位と合わせる。
pub trait Embedder {
    fn embed(&mut self, texts: &[String]) -> Result<Vec<Vec<f32>>>;
}

/// 順位表（文書の番号を良い順に並べたもの）を、逆順位の和（Reciprocal Rank Fusion）で 1 つにまとめる。
pub fn rrf(rank_lists: &[Vec<usize>], k: f64) -> Vec<(usize, f64)> {
    let mut score: HashMap<usize, f64> = HashMap::new();
    for l in rank_lists {
        for (r, d) in l.iter().enumerate() {
            *score.entry(*d).or_insert(0.0) += 1.0 / (k + r as f64 + 1.0);
        }
    }
    let mut v: Vec<(usize, f64)> = score.into_iter().collect();
    v.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal).then(a.0.cmp(&b.0)));
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::{Line, RecordingMeta, Speaker};

    fn pl(ms: u64, text: &str) -> PromptLine {
        PromptLine { start_ms: ms, who: "相手".into(), text: text.into() }
    }

    #[test]
    fn 語に分ける_日本語は2gramと3gram_英数字は単語() {
        let t = tokenize("経済学とGDP、2026年");
        // 経済学と → 2-gram 3 つ + 3-gram 2 つ
        for w in ["経済", "済学", "学と", "経済学", "済学と"] {
            assert!(t.contains(&w.to_string()), "{w}: {t:?}");
        }
        assert!(t.contains(&"gdp".to_string()));
        assert!(t.contains(&"2026".to_string()));
        assert!(t.contains(&"年".to_string())); // 1 文字だけの連続はそのまま
        // 句読点・空白で区切る（またがない）
        assert!(!tokenize("あい、うえ").contains(&"い、".to_string()));
        assert!(!tokenize("あい うえ").contains(&"いう".to_string()));
        // 全角半角・かなカナ・大文字小文字を揃える
        assert_eq!(tokenize("ＧＤＰ"), tokenize("gdp"));
        assert_eq!(tokenize("カタカナ"), tokenize("かたかな"));
        assert!(tokenize("").is_empty());
    }

    fn docs() -> Vec<&'static str> {
        vec![
            "今日は需要と供給の話をします。需要曲線は右下がりです。",
            "ブータンの首都ティンプーでは地方の言語を調査しました。",
            "昼ごはんは何にしましょうか。カレーがいいですね。",
            "ティンプーの天気は山の上なので涼しいです。",
            "供給曲線は右上がりになります。均衡価格を求めましょう。",
        ]
    }

    #[test]
    fn bm25_は語の一致が多い順に並べる() {
        let b = Bm25::new(docs().into_iter());
        let r = b.search("ティンプーでは何を調査した？", 5);
        assert_eq!(r[0].0, 1, "{r:?}"); // 「ティンプー」「調査」の両方を含む段落が先頭
        assert!(r.iter().any(|x| x.0 == 3)); // ティンプーだけの段落も出る
        assert!(r.iter().position(|x| x.0 == 3) > Some(0));
        let r = b.search("需要曲線", 5);
        assert_eq!(r[0].0, 0);
        assert!(r.iter().any(|x| x.0 == 4)); // 「曲線」だけの段落は下位に出る
        let r = b.search("供給曲線", 5);
        assert_eq!(r[0].0, 4); // 「供給曲線」を丸ごと含む段落が、「供給」「曲線」を別々に含む段落（0）より上
        assert_eq!(r[1].0, 0);
        // 一致が無ければ空
        assert!(b.search("ぬるぽぬるぽ", 5).is_empty());
        assert!(b.search("", 5).is_empty());
        // 件数の上限
        assert_eq!(b.search("曲線", 1).len(), 1);
    }

    #[test]
    fn bm25_は短い段落を優先し_同じ語の繰り返しで頭打ちになる() {
        let long = format!("需要の話。{}", "関係のない話が続きます。".repeat(30));
        let docs = vec![long.as_str(), "需要の話。"];
        let r = Bm25::new(docs.into_iter()).search("需要", 2);
        assert_eq!(r[0].0, 1);
        let rep = vec!["需要 需要 需要 需要 需要 需要 需要 需要 需要 需要", "需要と供給"];
        let r = Bm25::new(rep.into_iter()).search("需要", 2);
        assert!(r[0].1 / r[1].1 < 3.0, "{r:?}"); // 10 回出ても 10 倍にはならない
    }

    #[test]
    fn 段落分けは文字数_時間_間で区切り_行の途中では切らない() {
        let lines: Vec<_> = (0..40).map(|i| pl(i * 10_000, "あいうえおかきくけこ")).collect();
        let ps = split_paragraphs(&lines, 200, 300_000);
        assert!(ps.len() > 3);
        // 全部つなぐと元の行に戻る
        let all: Vec<_> = ps.iter().flat_map(|p| p.lines.clone()).collect();
        assert_eq!(all, lines);
        for p in &ps {
            assert!(p.chars() <= 200 + 30, "{}", p.chars());
            assert_eq!(p.start_ms, p.lines[0].start_ms);
            assert_eq!(p.end_ms, p.lines.last().unwrap().start_ms);
        }
        // 時間で区切る（文字は少ない）
        let slow: Vec<_> = (0..8).map(|i| pl(i * 100_000, "あ")).collect();
        let ps = split_paragraphs(&slow, 600, 300_000);
        assert_eq!(ps.len(), 3); // 0-200s / 300-500s / 600-700s
        assert!(ps.iter().all(|p| p.end_ms - p.start_ms < 300_000));
        // 長い間（話の切れ目）で区切る
        let mut gap: Vec<_> = (0..12).map(|i| pl(i * 5_000, "あいうえおかきくけこさしすせそ")).collect();
        gap.extend((0..3).map(|i| pl(600_000 + i * 5_000, "たちつてと")));
        let ps = split_paragraphs(&gap, 600, 3_600_000);
        assert_eq!(ps.len(), 2);
        assert_eq!(ps[1].start_ms, 600_000);
        // 長い 1 行はそれだけで 1 段落。空の入力は空
        let big = vec![pl(0, &"あ".repeat(1000)), pl(5_000, "い")];
        assert_eq!(split_paragraphs(&big, 600, 300_000).len(), 2);
        assert!(split_paragraphs(&[], 600, 300_000).is_empty());
    }

    // ---- 索引の作成と更新判定

    fn root(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("notate-index-{}-{}", std::process::id(), name));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn put(root: &Path, id: &str, started: &str, title: &str, texts: &[&str]) {
        let dir = folders::rel_dir(root, id).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        let m = RecordingMeta {
            version: 1,
            title: title.into(),
            id: id.into(),
            started_at: started.into(),
            duration_ms: 600_000,
            model: "2b".into(),
            refine: "done".into(),
            stars_ms: vec![],
            other_names: vec![],
            lines: texts
                .iter()
                .enumerate()
                .map(|(i, t)| Line { start_ms: i as u64 * 20_000, end_ms: i as u64 * 20_000 + 5_000, speaker: Speaker::Other, text: (*t).into(), star: false, edited: false, other_no: None })
                .collect(),
        };
        library::save_meta(&dir, &m).unwrap();
    }

    #[test]
    fn 索引は作り_変わった録音だけ作り直す() {
        let r = root("update");
        put(&r, "2026-12-01_1000", "2026-12-01 10:00:00", "第1回", &["需要と供給の話をします。", "均衡価格を求めます。"]);
        put(&r, "授業/2026-12-08_1000", "2026-12-08 10:00:00", "第2回", &["ブータンの言語調査について。"]);
        let (i, s) = update_index(&r, "").unwrap();
        assert_eq!((s.rebuilt, s.reused, s.moved, s.removed), (2, 0, 0, 0));
        assert_eq!(i.recs.len(), 2);
        assert_eq!(i.recs[0].title, "第1回"); // 開始日時の順
        assert!(index_path(&r).is_file());
        // 何も変えなければ全部使い回し。ファイルも書き換えない
        let before = std::fs::read(index_path(&r)).unwrap();
        let (_, s) = update_index(&r, "").unwrap();
        assert_eq!((s.rebuilt, s.reused, s.moved, s.removed), (0, 2, 0, 0));
        assert_eq!(std::fs::read(index_path(&r)).unwrap(), before);
        // ★や id だけの違いでは作り直さない
        library::set_line_star(&r, "2026-12-01_1000", 0, true).unwrap();
        let (_, s) = update_index(&r, "").unwrap();
        assert_eq!((s.rebuilt, s.reused), (0, 2));
        // 本文を直すと、その録音だけ作り直す
        library::update_line(&r, "2026-12-01_1000", 1, "均衡価格を求めましょう。", Speaker::Other).unwrap();
        let (i, s) = update_index(&r, "").unwrap();
        assert_eq!((s.rebuilt, s.reused), (1, 1));
        assert!(i.recs[0].paras[0].render().contains("求めましょう"));
        // 題名を変えても作り直す（索引に題名を入れているため）
        library::set_title(&r, "2026-12-01_1000", "第1回 需要").unwrap();
        let (i, s) = update_index(&r, "").unwrap();
        assert_eq!(s.rebuilt, 1);
        assert_eq!(i.recs[0].title, "第1回 需要");
        // 録音を足す
        put(&r, "2026-12-15_1000", "2026-12-15 10:00:00", "", &["新しい回です。"]);
        let (i, s) = update_index(&r, "").unwrap();
        assert_eq!((s.rebuilt, s.reused, i.recs.len()), (1, 2, 3));
        // 移動: 中身は同じなので段落を使い回し、id だけ新しくなる
        folders::create_folder(&r, "", "新").unwrap();
        let new_id = folders::move_recording(&r, "2026-12-15_1000", "新").unwrap();
        let (i, s) = update_index(&r, "").unwrap();
        assert_eq!((s.moved, s.rebuilt, s.removed, s.reused), (1, 0, 0, 2));
        assert!(i.recs.iter().any(|x| x.id == new_id));
        // 消す
        std::fs::remove_dir_all(folders::rel_dir(&r, &new_id).unwrap()).unwrap();
        let (i, s) = update_index(&r, "").unwrap();
        assert_eq!((s.removed, s.rebuilt, i.recs.len()), (1, 0, 2));
        // 保存した索引は読み直せる
        assert_eq!(load_index(&r).unwrap(), i);
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn 索引はフォルダごとで_その下の録音だけを含む() {
        let r = root("scoped");
        put(&r, "2026-12-01_1000", "2026-12-01 10:00:00", "ルート", &["あいうえお"]);
        put(&r, "授業/2026-12-08_1000", "2026-12-08 10:00:00", "授業1", &["かきくけこ"]);
        put(&r, "授業/経済/2026-12-09_1000", "2026-12-09 10:00:00", "経済1", &["さしすせそ"]);
        let (i, _) = update_index(&r, "授業").unwrap();
        assert_eq!(i.recs.iter().map(|x| x.title.as_str()).collect::<Vec<_>>(), vec!["授業1", "経済1"]);
        assert!(index_path(&r.join("授業")).is_file());
        assert!(!index_path(&r).is_file()); // 上のフォルダの索引は作らない
        // 録音が 1 つも無いフォルダは索引を作らない
        folders::create_folder(&r, "", "空").unwrap();
        let (i, _) = update_index(&r, "空").unwrap();
        assert!(i.recs.is_empty());
        assert!(!index_path(&r.join("空")).exists());
        // フォルダの名前を変えると、中の録音は「移動」として使い回す
        let n = folders::rename_folder(&r, "授業", "講義").unwrap();
        let (i, s) = update_index(&r, &n).unwrap();
        assert_eq!((s.moved, s.rebuilt, i.recs.len()), (2, 0, 2)); // 索引ごと移ったが、録音の id が変わったので「移動」として使い回す
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn 壊れた索引は作り直す() {
        let r = root("broken");
        put(&r, "2026-12-01_1000", "2026-12-01 10:00:00", "a", &["あいうえお"]);
        std::fs::create_dir_all(r.join(META_DIR)).unwrap();
        std::fs::write(index_path(&r), "{壊れ").unwrap();
        assert!(load_index(&r).is_none());
        let (i, s) = update_index(&r, "").unwrap();
        assert_eq!((s.rebuilt, i.recs.len()), (1, 1));
        assert!(load_index(&r).is_some());
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn 検索の入れ物は録音をまたいで段落を返す() {
        let r = root("searcher");
        put(&r, "2026-12-01_1000", "2026-12-01 10:00:00", "第1回", &["需要と供給の話をします。"]);
        put(&r, "2026-12-08_1000", "2026-12-08 10:00:00", "第2回", &["ブータンの言語調査について話します。"]);
        let (i, _) = update_index(&r, "").unwrap();
        let s = Searcher::new(&i);
        let f = s.search("ブータンでの調査", 3);
        assert_eq!(f[0].rec, 1);
        assert!(s.para(&f[0]).render().contains("[00:00] 相手: ブータン"));
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn 順位の合成() {
        let v = rrf(&[vec![5, 3, 1], vec![3, 5, 9]], 60.0);
        assert_eq!(v[0].0, 3); // 3 と 5 は同点。小さい番号が先
        let ids: Vec<_> = v.iter().map(|x| x.0).collect();
        assert_eq!(ids[..2].iter().copied().collect::<std::collections::HashSet<_>>(), [3, 5].into_iter().collect());
        assert!(ids.contains(&9) && ids.contains(&1));
    }
}
