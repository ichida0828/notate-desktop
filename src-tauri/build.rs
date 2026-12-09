use std::path::{Path, PathBuf};

fn main() {
    tauri_build::build();
    copy_crispasr_dlls();
}

/// 出力フォルダ（target/debug など）に crispasr.dll などをコピーする（置き場は環境変数 CRISPASR_SYS_LIB_DIR の bin\）
fn copy_crispasr_dlls() {
    println!("cargo:rerun-if-env-changed=CRISPASR_SYS_LIB_DIR");
    let Ok(dir) = std::env::var("CRISPASR_SYS_LIB_DIR") else {
        println!("cargo:warning=CRISPASR_SYS_LIB_DIR が未設定です。README の「CrispASR の用意」を見てください");
        return;
    };
    let bin = Path::new(&dir).join("bin");
    let Some(target) = profile_dir() else { return };
    let Ok(rd) = std::fs::read_dir(&bin) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().map_or(false, |x| x.eq_ignore_ascii_case("dll")) {
            println!("cargo:rerun-if-changed={}", p.display());
            let dest = target.join(p.file_name().unwrap());
            let same = std::fs::metadata(&dest).ok().zip(std::fs::metadata(&p).ok()).map_or(false, |(a, b)| a.len() == b.len());
            if !same {
                if let Err(err) = std::fs::copy(&p, &dest) {
                    println!("cargo:warning={} をコピーできません: {err}", p.display());
                }
            }
        }
    }
}

fn profile_dir() -> Option<PathBuf> {
    let out = PathBuf::from(std::env::var("OUT_DIR").ok()?);
    let profile = std::env::var("PROFILE").unwrap_or_else(|_| "debug".into());
    out.ancestors().find(|a| a.file_name().map_or(false, |n| n == profile.as_str())).map(|p| p.to_path_buf())
}
