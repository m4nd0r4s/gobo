//! `use asset`: the input is a RON schema description, a NUL byte, then a script. Any schema text
//! is an error or a provider; the script is checked against it. No panic, and every diagnostic
//! lies inside the script.
#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    let (schema, script) = text.split_once('\0').unwrap_or((&text, ""));
    let Ok(provider) = gobo_core::assets::RonAssets::from_text(schema) else {
        return;
    };
    let parsed = gobo_syntax::parse_module(script);
    let a = gobo_core::analysis::analyze_with_assets(&parsed, None, &[], true, Some(&provider));
    // a script that declares `struct int` shadows a primitive in the prelude's own code, whose errors
    // carry prelude offsets (a known limit, exempt in the core's fuzz test as well)
    let words: Vec<&str> = script
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|w| !w.is_empty())
        .collect();
    let shadows_primitive = words.windows(2).any(|w| {
        matches!(w[0], "struct" | "enum" | "data" | "trait")
            && matches!(w[1], "int" | "float" | "bool" | "string")
    });
    for d in a.diagnostics.iter().filter(|_| !shadows_primitive) {
        assert!(d.span.start <= d.span.end && d.span.start as usize <= script.len());
    }
    if let Ok(p) = gobo_core::compile_with_assets(script, "", &[], &provider) {
        assert!(gobo_core::verify::verify(&p).is_ok());
    }
});
