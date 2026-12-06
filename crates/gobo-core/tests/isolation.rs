//! The core stays free of Bevy and Prism: runs `scripts/check-core-deps.sh` (R12, proposal §12).
use std::process::Command;

#[test]
fn core_crates_do_not_depend_on_bevy_or_prism() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let out = Command::new("bash")
        .arg("scripts/check-core-deps.sh")
        .current_dir(root)
        .output()
        .expect("bash is available");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.status.success(),
        "dependency isolation check failed:\n{text}"
    );
}
