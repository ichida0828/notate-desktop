//! 画像の小さな道具（RGBA の切り出しと PNG への書き出し）。スクショの範囲を切り取って保存するのに使う。

use anyhow::{anyhow, bail, Result};

/// 8 ビット RGBA の画像（左上から行ごと）
#[derive(Debug, Clone, PartialEq)]
pub struct Rgba {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl Rgba {
    pub fn new(width: u32, height: u32, data: Vec<u8>) -> Result<Rgba> {
        if data.len() != width as usize * height as usize * 4 {
            bail!("画像のデータの大きさが合いません");
        }
        Ok(Rgba { width, height, data })
    }
}

/// 範囲 (x, y, w, h)（画像の画素）を切り出す。画像の外にはみ出した分は削る。空になるなら失敗。
pub fn crop(img: &Rgba, x: i64, y: i64, w: i64, h: i64) -> Result<Rgba> {
    let x0 = x.clamp(0, img.width as i64);
    let y0 = y.clamp(0, img.height as i64);
    let x1 = (x + w).clamp(0, img.width as i64);
    let y1 = (y + h).clamp(0, img.height as i64);
    if x1 <= x0 || y1 <= y0 {
        bail!("切り出す範囲が空です");
    }
    let (cw, ch) = ((x1 - x0) as usize, (y1 - y0) as usize);
    let stride = img.width as usize * 4;
    let mut data = Vec::with_capacity(cw * ch * 4);
    for row in y0 as usize..y1 as usize {
        let s = row * stride + x0 as usize * 4;
        data.extend_from_slice(&img.data[s..s + cw * 4]);
    }
    Ok(Rgba { width: cw as u32, height: ch as u32, data })
}

/// PNG にする。`fast` なら圧縮を軽くする（全画面を一時的に渡すとき用）
pub fn encode_png(img: &Rgba, fast: bool) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, img.width, img.height);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        if fast {
            enc.set_compression(png::Compression::Fast);
        }
        let mut w = enc.write_header().map_err(|e| anyhow!("PNG を書けません: {e}"))?;
        w.write_image_data(&img.data).map_err(|e| anyhow!("PNG を書けません: {e}"))?;
    }
    Ok(out)
}

/// PNG を読む（確認・テスト用。RGBA 8 ビットにそろえる）
pub fn decode_png(bytes: &[u8]) -> Result<Rgba> {
    let mut dec = png::Decoder::new(std::io::Cursor::new(bytes));
    dec.set_transformations(png::Transformations::EXPAND);
    let mut r = dec.read_info().map_err(|e| anyhow!("PNG を読めません: {e}"))?;
    let mut buf = vec![0u8; r.output_buffer_size().ok_or_else(|| anyhow!("PNG が大きすぎます"))?];
    let info = r.next_frame(&mut buf).map_err(|e| anyhow!("PNG を読めません: {e}"))?;
    buf.truncate(info.buffer_size());
    let data = match info.color_type {
        png::ColorType::Rgba => buf,
        png::ColorType::Rgb => buf.chunks(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
        png::ColorType::GrayscaleAlpha => buf.chunks(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect(),
        png::ColorType::Grayscale => buf.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::Indexed => bail!("PNG の形式に対応していません"),
    };
    Rgba::new(info.width, info.height, data)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gradient(w: u32, h: u32) -> Rgba {
        let mut d = Vec::new();
        for y in 0..h {
            for x in 0..w {
                d.extend_from_slice(&[x as u8, y as u8, 7, 255]);
            }
        }
        Rgba::new(w, h, d).unwrap()
    }

    #[test]
    fn 切り出しは範囲の画素だけを返す() {
        let img = gradient(10, 8);
        let c = crop(&img, 2, 3, 4, 2).unwrap();
        assert_eq!((c.width, c.height), (4, 2));
        assert_eq!(&c.data[0..4], &[2, 3, 7, 255]);
        assert_eq!(&c.data[(4 + 3) * 4..(4 + 3) * 4 + 4], &[5, 4, 7, 255]);
    }

    #[test]
    fn はみ出しは削り_空なら断る() {
        let img = gradient(10, 8);
        let c = crop(&img, -5, -5, 8, 8).unwrap();
        assert_eq!((c.width, c.height), (3, 3));
        let c = crop(&img, 8, 6, 100, 100).unwrap();
        assert_eq!((c.width, c.height), (2, 2));
        assert!(crop(&img, 20, 0, 5, 5).is_err());
        assert!(crop(&img, 0, 0, 0, 5).is_err());
    }

    #[test]
    fn png_に書いて読み直すと同じ() {
        let img = gradient(16, 9);
        for fast in [false, true] {
            let png = encode_png(&img, fast).unwrap();
            assert_eq!(&png[1..4], b"PNG");
            assert_eq!(decode_png(&png).unwrap(), img);
        }
    }

    #[test]
    fn データの大きさが合わなければ断る() {
        assert!(Rgba::new(2, 2, vec![0; 15]).is_err());
    }
}
