//! A `.goboi` interface and a script, both any text: compiling them together never panics.
#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    let (iface, src) = text.split_once("\n---\n").unwrap_or((&text, "fn go() -> int { 1 }"));
    if let Ok(p) = gobo_core::compile_with_interface(src, iface, &[]) {
        assert!(gobo_core::verify::verify(&p).is_ok());
    }
});
