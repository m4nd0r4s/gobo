//! Parse, check, compile and verify any text: no panic, and compiled code always verifies.
#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let src = String::from_utf8_lossy(data);
    let _ = gobo_core::schema::type_table("fuzz", &src, &[]);
    if let Ok(p) = gobo_core::compile_source(&src, &[]) {
        assert!(gobo_core::verify::verify(&p).is_ok());
    }
});
