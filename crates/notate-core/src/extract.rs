//! 添付ファイルから文字を抜き出す。PDF・Word（docx）・PowerPoint（pptx）・テキスト・Markdown・画像（OCR）。
//! 画像の文字読み取りは Windows の部品なので、呼ぶ側から関数で渡してもらう（ここは OS に依存しない）。

use anyhow::{anyhow, bail, Context, Result};
use quick_xml::events::Event;
use quick_xml::Reader;
use std::io::Read;
use std::path::Path;

/// 文字が取れなかったときの表示
pub const NO_TEXT: &str = "文字を読めませんでした";

/// 画像として OCR にかける拡張子
pub const IMAGE_EXTS: [&str; 8] = ["png", "jpg", "jpeg", "bmp", "gif", "webp", "tif", "tiff"];
/// そのまま読むテキストの拡張子
pub const TEXT_EXTS: [&str; 6] = ["txt", "md", "markdown", "csv", "tsv", "log"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    Pdf,
    Docx,
    Pptx,
    Text,
    Image,
    Other,
}

impl FileKind {
    pub fn from_path(p: &Path) -> FileKind {
        let ext = p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        match ext.as_str() {
            "pdf" => FileKind::Pdf,
            "docx" => FileKind::Docx,
            "pptx" => FileKind::Pptx,
            e if TEXT_EXTS.contains(&e) => FileKind::Text,
            e if IMAGE_EXTS.contains(&e) => FileKind::Image,
            _ => FileKind::Other,
        }
    }

    /// 画面に出す種類の名前
    pub fn label(self) -> &'static str {
        match self {
            FileKind::Pdf => "PDF",
            FileKind::Docx => "Word",
            FileKind::Pptx => "PowerPoint",
            FileKind::Text => "テキスト",
            FileKind::Image => "画像",
            FileKind::Other => "ファイル",
        }
    }

    /// 文字を取り出せる形式か
    pub fn readable(self) -> bool {
        self != FileKind::Other
    }
}

/// ファイルから文字を取り出す。`ocr` は画像の文字読み取り（Windows.Media.Ocr）。
/// 文字が無ければ `NO_TEXT` のエラー。
pub fn extract_file(path: &Path, ocr: &dyn Fn(&Path) -> Result<String>) -> Result<String> {
    let kind = FileKind::from_path(path);
    let text = match kind {
        FileKind::Image => ocr(path)?,
        FileKind::Other => bail!("この形式（{}）からは文字を取り出せません", path.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_else(|| "拡張子なし".into())),
        _ => {
            let bytes = std::fs::read(path).with_context(|| format!("{} を読めません", path.display()))?;
            match kind {
                FileKind::Pdf => pdf_text(&bytes)?,
                FileKind::Docx => docx_text(&bytes)?,
                FileKind::Pptx => pptx_text(&bytes)?,
                _ => decode_text(&bytes).0,
            }
        }
    };
    let text = tidy(&text);
    if is_unreadable(&text) {
        bail!(NO_TEXT);
    }
    Ok(text)
}

/// 文字が無い・ほとんど文字化けのときは「読めなかった」とみなす
pub fn is_unreadable(text: &str) -> bool {
    let visible = text.chars().filter(|c| !c.is_whitespace()).count();
    if visible == 0 {
        return true;
    }
    let bad = text.chars().filter(|&c| c == '\u{fffd}' || (c.is_control() && !c.is_whitespace())).count();
    bad * 10 > visible * 3
}

/// 行末の空白を落とし、3 行以上の空行を 2 行にして、前後を整える
pub fn tidy(text: &str) -> String {
    let mut out = String::new();
    let mut blank = 0;
    for raw in text.replace("\r\n", "\n").replace('\r', "\n").lines() {
        let line = raw.trim_end();
        if line.trim().is_empty() {
            blank += 1;
            if blank <= 1 && !out.is_empty() {
                out.push('\n');
            }
            continue;
        }
        blank = 0;
        out.push_str(line);
        out.push('\n');
    }
    out.trim().to_string()
}

// ---------------------------------------------------------------- テキストの文字コード

/// バイト列を文字にする。BOM（UTF-8／UTF-16）→ 正しい UTF-8 → Shift_JIS（CP932）の順に判定する。
/// 返すのは（文字, 判定した文字コードの名前）。
pub fn decode_text(bytes: &[u8]) -> (String, &'static str) {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return (String::from_utf8_lossy(rest).into_owned(), "UTF-8");
    }
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let (s, _, _) = encoding_rs::UTF_16LE.decode(&bytes[2..]);
        return (s.into_owned(), "UTF-16LE");
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let (s, _, _) = encoding_rs::UTF_16BE.decode(&bytes[2..]);
        return (s.into_owned(), "UTF-16BE");
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        return (s.to_string(), "UTF-8");
    }
    let (s, _, had_errors) = encoding_rs::SHIFT_JIS.decode(bytes);
    if !had_errors {
        return (s.into_owned(), "Shift_JIS");
    }
    // どちらでもなければ、EUC-JP も試して、だめなら UTF-8 のまま読めない字を置き換える
    let (s, _, had_errors) = encoding_rs::EUC_JP.decode(bytes);
    if !had_errors {
        return (s.into_owned(), "EUC-JP");
    }
    (String::from_utf8_lossy(bytes).into_owned(), "UTF-8（一部読めない文字あり）")
}

// ---------------------------------------------------------------- OCR の文字の整え

/// 日本語の文字か（かな・漢字・全角記号など）
fn is_cjk(c: char) -> bool {
    matches!(c,
        '\u{3000}'..='\u{303F}' | '\u{3040}'..='\u{30FF}' | '\u{31F0}'..='\u{31FF}' | '\u{3400}'..='\u{4DBF}'
        | '\u{4E00}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}' | '\u{FF00}'..='\u{FFEF}')
}

/// Windows の OCR は日本語を 1 語ずつ空白で区切って返す。日本語の文字に隣り合う半角空白を取り除く
/// （英単語どうしの空白は 1 つにそろえて残す）。行ごとに処理する。
pub fn clean_ocr_text(text: &str) -> String {
    let mut out_lines: Vec<String> = Vec::new();
    for raw in text.replace("\r\n", "\n").replace('\r', "\n").lines() {
        let cs: Vec<char> = raw.trim().chars().collect();
        let mut s = String::new();
        let mut i = 0;
        while i < cs.len() {
            let c = cs[i];
            if c == ' ' || c == '\t' {
                // 空白の連なりをまとめて見る
                let mut j = i;
                while j < cs.len() && (cs[j] == ' ' || cs[j] == '\t') {
                    j += 1;
                }
                let prev = s.chars().last();
                let next = cs.get(j).copied();
                let near_cjk = prev.map_or(false, is_cjk) || next.map_or(false, is_cjk);
                if !near_cjk && prev.is_some() && next.is_some() {
                    s.push(' ');
                }
                i = j;
            } else {
                s.push(c);
                i += 1;
            }
        }
        if !s.is_empty() {
            out_lines.push(s);
        }
    }
    out_lines.join("\n")
}

// ---------------------------------------------------------------- docx / pptx（zip の中の XML）

const MAX_XML_BYTES: u64 = 200 * 1024 * 1024;

fn read_zip_entry(z: &mut zip::ZipArchive<std::io::Cursor<&[u8]>>, name: &str) -> Result<Vec<u8>> {
    let f = z.by_name(name).map_err(|_| anyhow!("ファイルの中に {name} がありません（壊れているか、形式が違います）"))?;
    let mut buf = Vec::new();
    f.take(MAX_XML_BYTES).read_to_end(&mut buf).with_context(|| format!("{name} を読めません"))?;
    Ok(buf)
}

fn open_zip(bytes: &[u8]) -> Result<zip::ZipArchive<std::io::Cursor<&[u8]>>> {
    zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| anyhow!("ファイルを開けません（壊れているか、形式が違います）: {e}"))
}

/// OOXML（Word の `w:`・PowerPoint の `a:`）の段落ごとの文字を取り出す。名前空間の接頭辞は見ない。
/// `t` の中の文字だけを拾い、段落（`p`）の終わりで改行する。タブ・改行も反映する。
pub fn ooxml_text(xml: &[u8]) -> Result<String> {
    let mut reader = Reader::from_reader(xml);
    let mut buf = Vec::new();
    let mut out = String::new();
    let (mut in_t, mut in_run) = (false, false);
    loop {
        match reader.read_event_into(&mut buf).map_err(|e| anyhow!("XML を読めません: {e}"))? {
            Event::Start(e) => match e.local_name().as_ref() {
                "t" => in_t = true,
                "r" => in_run = true,
                "br" | "cr" => out.push('\n'),
                "tab" if in_run => out.push('\t'),
                _ => {}
            },
            Event::Empty(e) => match e.local_name().as_ref() {
                "p" => out.push('\n'), // 空の段落は空行
                "br" | "cr" => out.push('\n'),
                "tab" if in_run => out.push('\t'),
                _ => {}
            },
            Event::End(e) => match e.local_name().as_ref() {
                "t" => in_t = false,
                "r" => in_run = false,
                "p" => {
                    if !out.ends_with('\n') {
                        out.push('\n');
                    }
                }
                _ => {}
            },
            Event::Text(t) if in_t => out.push_str(&t.xml10_content()),
            Event::CData(t) if in_t => out.push_str(&t.into_inner()),
            Event::GeneralRef(g) if in_t => {
                if let Ok(Some(c)) = g.resolve_char_ref() {
                    out.push(c);
                } else {
                    let name = g.xml10_content();
                    match name.as_ref() {
                        "amp" => out.push('&'),
                        "lt" => out.push('<'),
                        "gt" => out.push('>'),
                        "quot" => out.push('"'),
                        "apos" => out.push('\''),
                        _ => {}
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }
    Ok(out)
}

/// Word（docx）の本文
pub fn docx_text(bytes: &[u8]) -> Result<String> {
    let mut z = open_zip(bytes)?;
    let xml = read_zip_entry(&mut z, "word/document.xml")?;
    ooxml_text(&xml)
}

/// `ppt/slides/slideN.xml` の N（数字順に並べるため）
fn slide_number(name: &str) -> Option<u32> {
    let rest = name.strip_prefix("ppt/slides/slide")?.strip_suffix(".xml")?;
    rest.parse().ok()
}

/// PowerPoint（pptx）の文字。スライドごとに「## スライド N」の見出しを付ける。
pub fn pptx_text(bytes: &[u8]) -> Result<String> {
    let mut z = open_zip(bytes)?;
    let mut slides: Vec<(u32, String)> = z.file_names().filter_map(|n| n.ok()).filter_map(|n| slide_number(&n).map(|k| (k, n.to_string()))).collect();
    if slides.is_empty() {
        bail!("スライドが見つかりません（壊れているか、形式が違います）");
    }
    slides.sort();
    let mut out = String::new();
    for (k, name) in slides {
        let xml = read_zip_entry(&mut z, &name)?;
        let t = tidy(&ooxml_text(&xml)?);
        out.push_str(&format!("## スライド {k}\n{}\n\n", if t.is_empty() { "（文字なし）" } else { t.as_str() }));
    }
    Ok(out)
}

// ---------------------------------------------------------------- PDF

/// PDF の文字には、見た目が同じ「康熙部首」（⽤ など）が混ざることがある。普通の漢字（用）に直す。
/// 全角英数などは変えない（康熙部首・CJK 部首補助の範囲だけ NFKC にかける）。
pub fn fix_radicals(text: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    text.chars()
        .flat_map(|c| {
            if matches!(c, '\u{2E80}'..='\u{2FDF}') {
                c.to_string().nfkc().collect::<Vec<char>>()
            } else {
                vec![c]
            }
        })
        .collect()
}

/// PDF の文字（純 Rust の pdf-extract）。画像だけの PDF や、文字の対応表が無い PDF は文字が取れない。
pub fn pdf_text(bytes: &[u8]) -> Result<String> {
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| pdf_extract::extract_text_from_mem(bytes)));
    match r {
        Ok(Ok(t)) => Ok(fix_radicals(&t)),
        Ok(Err(e)) => bail!("PDF を開けませんでした（パスワード付きや壊れたファイルかもしれません）: {e}"),
        Err(_) => bail!("PDF から文字を取り出せませんでした（特殊な形式です）"),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Write;

    /// 名前と中身の組から zip を組み立てる（docx・pptx のテスト用）
    pub(crate) fn make_zip(files: &[(&str, &str)]) -> Vec<u8> {
        let mut buf = Vec::new();
        {
            let mut w = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
            let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
            for (name, body) in files {
                w.start_file(*name, opts).unwrap();
                w.write_all(body.as_bytes()).unwrap();
            }
            w.finish().unwrap();
        }
        buf
    }

    const W: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;
    const A: &str = r#"xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main""#;

    #[test]
    fn docx_は段落ごとに文字を取り出す() {
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><w:document {W}><w:body>
<w:p><w:pPr><w:tabs><w:tab w:val="left" w:pos="720"/></w:tabs></w:pPr><w:r><w:t>第1章</w:t></w:r><w:r><w:t xml:space="preserve"> はじめに</w:t></w:r></w:p>
<w:p><w:r><w:t>A</w:t><w:tab/><w:t>B &amp; C &lt;D&gt; &#x3042;</w:t></w:r></w:p>
<w:p/>
<w:tbl><w:tr><w:tc><w:p><w:r><w:t>表1</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>表2</w:t></w:r><w:r><w:br/><w:t>改行後</w:t></w:r></w:p></w:tc></w:tr></w:tbl>
</w:body></w:document>"#
        );
        let zip = make_zip(&[("word/document.xml", &xml)]);
        let t = tidy(&docx_text(&zip).unwrap());
        assert_eq!(t, "第1章 はじめに\nA\tB & C <D> あ\n\n表1\n表2\n改行後");
    }

    #[test]
    fn pptx_はスライドごとに数字順で取り出す() {
        let slide = |t: &str| format!(r#"<p:sld {A}><p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>{t}</a:t></a:r></a:p><a:p><a:r><a:t>二段落目</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#);
        let zip = make_zip(&[
            ("ppt/slides/slide10.xml", &slide("十枚目")),
            ("ppt/slides/slide2.xml", &slide("二枚目")),
            ("ppt/slides/slide1.xml", &slide("一枚目")),
            ("ppt/slides/_rels/slide1.xml.rels", "<x/>"),
            ("ppt/slideLayouts/slideLayout1.xml", &slide("無関係")),
        ]);
        let t = pptx_text(&zip).unwrap();
        let pos = |s: &str| t.find(s).unwrap_or_else(|| panic!("{s} が無い: {t}"));
        assert!(pos("## スライド 1\n一枚目") < pos("## スライド 2\n二枚目"));
        assert!(pos("## スライド 2") < pos("## スライド 10\n十枚目"));
        assert!(!t.contains("無関係"));
        assert!(t.contains("二段落目"));
    }

    #[test]
    fn 壊れた_zip_や_スライドの無い_pptx_は分かるエラー() {
        assert!(docx_text(b"not a zip").unwrap_err().to_string().contains("開けません"));
        let zip = make_zip(&[("x.txt", "a")]);
        assert!(pptx_text(&zip).unwrap_err().to_string().contains("スライドが見つかりません"));
        assert!(docx_text(&zip).unwrap_err().to_string().contains("word/document.xml"));
    }

    #[test]
    fn 文字コードは_utf8_と_shift_jis_を判定する() {
        let jp = "日本語のテキスト。第3回";
        assert_eq!(decode_text(jp.as_bytes()), (jp.to_string(), "UTF-8"));
        let (sj, _, _) = encoding_rs::SHIFT_JIS.encode(jp);
        assert_eq!(decode_text(&sj), (jp.to_string(), "Shift_JIS"));
        // BOM 付き UTF-8
        let mut bom = vec![0xEF, 0xBB, 0xBF];
        bom.extend_from_slice(jp.as_bytes());
        assert_eq!(decode_text(&bom), (jp.to_string(), "UTF-8"));
        // UTF-16LE（BOM 付き）
        let mut u16 = vec![0xFF, 0xFE];
        for u in jp.encode_utf16() {
            u16.extend_from_slice(&u.to_le_bytes());
        }
        assert_eq!(decode_text(&u16), (jp.to_string(), "UTF-16LE"));
        assert_eq!(decode_text(b"plain ascii").1, "UTF-8");
    }

    #[test]
    fn ocr_の文字は日本語の間の空白を取り除く() {
        assert_eq!(clean_ocr_text("第 3 回 人類 進化 と 地域 環境"), "第3回人類進化と地域環境");
        assert_eq!(clean_ocr_text("キーワード ： ピグミー 、 熱帯 雨林"), "キーワード：ピグミー、熱帯雨林");
        // 英単語どうしの空白は 1 つ残す。日本語に接する空白は取る
        assert_eq!(clean_ocr_text("Hello   World です"), "Hello Worldです");
        assert_eq!(clean_ocr_text("version 2.0 released"), "version 2.0 released");
        // 行は保ち、空の行は落とす
        assert_eq!(clean_ocr_text("狩猟 採集\r\n\r\n 食物 分配 "), "狩猟採集\n食物分配");
        assert_eq!(clean_ocr_text(""), "");
    }

    #[test]
    fn 種類は拡張子で決まる() {
        let k = |s: &str| FileKind::from_path(Path::new(s));
        assert_eq!(k("a.PDF"), FileKind::Pdf);
        assert_eq!(k("a.docx"), FileKind::Docx);
        assert_eq!(k("C:\\x\\a.pptx"), FileKind::Pptx);
        assert_eq!(k("a.md"), FileKind::Text);
        assert_eq!(k("a.JPG"), FileKind::Image);
        assert_eq!(k("a.webp"), FileKind::Image);
        assert_eq!(k("a.xlsx"), FileKind::Other);
        assert_eq!(k("noext"), FileKind::Other);
    }

    #[test]
    fn 部首の文字は普通の漢字に直す() {
        assert_eq!(fix_radicals("限界効\u{2F64}逓減"), "限界効用逓減");
        assert_eq!(fix_radicals("ＡＢＣ１２３ カナ"), "ＡＢＣ１２３ カナ");
    }

    #[test]
    fn 読めない判定() {
        assert!(is_unreadable(""));
        assert!(is_unreadable(" \n\t "));
        assert!(is_unreadable("\u{fffd}\u{fffd}\u{fffd}a"));
        assert!(!is_unreadable("普通の文章"));
    }

    #[test]
    fn 整形は空行をまとめて前後を落とす() {
        assert_eq!(tidy("\n\n a  \r\n\r\n\r\n\r\nb\t\n\n"), "a\n\nb");
    }

    fn tmp(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("notate-extract-{}-{}", std::process::id(), name))
    }

    #[test]
    fn ファイルの種類ごとの入口() {
        let no_ocr = |_: &Path| -> Result<String> { bail!("OCR は使えません") };
        // テキスト（Shift_JIS）
        let p = tmp("sj.txt");
        let (sj, _, _) = encoding_rs::SHIFT_JIS.encode("授業のメモ\r\n二行目");
        std::fs::write(&p, &*sj).unwrap();
        assert_eq!(extract_file(&p, &no_ocr).unwrap(), "授業のメモ\n二行目");
        std::fs::write(&p, "   \n").unwrap();
        assert_eq!(extract_file(&p, &no_ocr).unwrap_err().to_string(), NO_TEXT);
        let _ = std::fs::remove_file(&p);
        // docx
        let p = tmp("a.docx");
        std::fs::write(&p, make_zip(&[("word/document.xml", &format!(r#"<w:document {W}><w:p><w:r><w:t>本文</w:t></w:r></w:p></w:document>"#))])).unwrap();
        assert_eq!(extract_file(&p, &no_ocr).unwrap(), "本文");
        let _ = std::fs::remove_file(&p);
        // 画像は OCR 関数に任せる
        let p = tmp("a.png");
        std::fs::write(&p, b"x").unwrap();
        assert_eq!(extract_file(&p, &|_| Ok("画像の文字".into())).unwrap(), "画像の文字");
        assert_eq!(extract_file(&p, &|_| Ok("  ".into())).unwrap_err().to_string(), NO_TEXT);
        let _ = std::fs::remove_file(&p);
        // 対応しない形式
        let p = tmp("a.xlsx");
        std::fs::write(&p, b"x").unwrap();
        assert!(extract_file(&p, &no_ocr).unwrap_err().to_string().contains("取り出せません"));
        let _ = std::fs::remove_file(&p);
    }

    /// 文字の位置を数えて組み立てた、最小の PDF（Helvetica の英数字だけ）
    pub(crate) fn tiny_pdf(text: &str) -> Vec<u8> {
        let content = format!("BT /F1 18 Tf 72 720 Td ({text}) Tj ET");
        let objs = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_string(),
            format!("<< /Length {} >>\nstream\n{}\nendstream", content.len(), content),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        ];
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut offs = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offs.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{}\nendobj\n", i + 1, o).as_bytes());
        }
        let xref = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
        for o in offs {
            out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n", objs.len() + 1, xref).as_bytes());
        out
    }

    #[test]
    fn pdf_の文字を取り出す_壊れたファイルは分かるエラー() {
        let t = pdf_text(&tiny_pdf("Hello Notate 123")).unwrap();
        assert!(t.contains("Hello Notate 123"), "{t:?}");
        assert!(pdf_text(b"%PDF-1.4 broken").is_err());
        // 文字の無い PDF（空のページ）は読めなかったことになる
        let p = tmp("empty.pdf");
        std::fs::write(&p, tiny_pdf("")).unwrap();
        let no_ocr = |_: &Path| -> Result<String> { bail!("x") };
        assert_eq!(extract_file(&p, &no_ocr).unwrap_err().to_string(), NO_TEXT);
        let _ = std::fs::remove_file(&p);
    }
}
