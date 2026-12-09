// 出力フォルダ（target/debug など）に crispasr.dll などをコピーする。
// 場所は環境変数 CRISPASR_SYS_LIB_DIR（CrispASR の cmake ビルドフォルダ）の bin\ 。
use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=CRISPASR_SYS_LIB_DIR");
    let Ok(dir) = std::env::var("CRISPASR_SYS_LIB_DIR") else {
        println!("cargo:warning=CRISPASR_SYS_LIB_DIR が未設定です。README の「CrispASR の用意」を見てください");
        return;
    };
    let bin = Path::new(&dir).join("bin");
    let Some(target) = profile_dir() else { return };
    let Ok(rd) = std::fs::read_dir(&bin) else {
        println!("cargo:warning={} を読めません", bin.display());
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().map_or(false, |x| x.eq_ignore_ascii_case("dll")) {
            println!("cargo:rerun-if-changed={}", p.display());
            let dest = target.join(p.file_name().unwrap());
            // 同じ内容ならコピーしない（実行中の DLL は上書きできないため）
            let same = std::fs::metadata(&dest).ok().zip(std::fs::metadata(&p).ok()).map_or(false, |(a, b)| a.len() == b.len());
            if !same {
                if let Err(err) = std::fs::copy(&p, &dest) {
                    println!("cargo:warning={} をコピーできません: {err}", p.display());
                }
            }
        }
    }
}

/// OUT_DIR をさかのぼって `debug` / `release` のフォルダを探す
fn profile_dir() -> Option<PathBuf> {
    let out = PathBuf::from(std::env::var("OUT_DIR").ok()?);
    let profile = std::env::var("PROFILE").unwrap_or_else(|_| "debug".into());
    out.ancestors().find(|a| a.file_name().map_or(false, |n| n == profile.as_str())).map(|p| p.to_path_buf())
}
