//! The pack (`gobo_core::vfs`): a web or Android export sets `GOBO_PACK` to the game's packed text files
//! (scripts, UI documents, scenes, the input map, fonts); a wasm build embeds it. Otherwise the
//! embedded pack is empty and the files are read from the disk.
fn main() {
    println!("cargo:rerun-if-env-changed=GOBO_PACK");
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("gobo.pack");
    let is = |var: &str, value: &str| std::env::var(var).is_ok_and(|v| v == value);
    // no files on the web, and none an Android app can open by a path: its assets are in the APK
    let packed = is("CARGO_CFG_TARGET_ARCH", "wasm32") || is("CARGO_CFG_TARGET_OS", "android");
    let bytes = match std::env::var_os("GOBO_PACK") {
        Some(p) if packed => {
            println!(
                "cargo:rerun-if-changed={}",
                std::path::Path::new(&p).display()
            );
            std::fs::read(&p).unwrap_or_else(|e| panic!("GOBO_PACK {}: {e}", p.to_string_lossy()))
        }
        _ => Vec::new(),
    };
    if std::fs::read(&out).ok().as_deref() != Some(&bytes[..]) {
        std::fs::write(&out, bytes).unwrap();
    }
}
