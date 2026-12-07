//! Parse, check, compile and verify any text: no panic, and compiled code always verifies.
#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let src = String::from_utf8_lossy(data);
    let _ = gobo_core::schema::type_table("fuzz", &src, &[]);
    // `use asset` with a provider: the diagnostics stay inside the file
    let parsed = gobo_syntax::parse_module(&src);
    let demo = gobo_core::assets::TestAssets::demo();
    let a = gobo_core::analysis::analyze_with_assets(&parsed, None, &[], true, Some(&demo));
    if src.contains("use asset") && !src.contains("struct float") {
        for d in &a.diagnostics {
            assert!(d.span.start <= d.span.end && d.span.start as usize <= src.len());
        }
    }
    if let Ok(p) = gobo_core::compile_source(&src, &[]) {
        assert!(gobo_core::verify::verify(&p).is_ok());
    }
});
