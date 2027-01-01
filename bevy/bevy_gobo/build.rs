//! The web pack (`gobo_core::vfs`): a web export sets `GOBO_PACK` to the game's packed text files
//! (scripts, UI documents, scenes, the input map, fonts); a wasm build embeds it. Otherwise the
//! embedded pack is empty and the files are read from the disk.
fn main() {
    println!("cargo:rerun-if-env-changed=GOBO_PACK");
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("gobo.pack");
    let wasm = std::env::var("CARGO_CFG_TARGET_ARCH").is_ok_and(|a| a == "wasm32");
    let bytes = match std::env::var_os("GOBO_PACK") {
        Some(p) if wasm => {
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
