//! The analysis the language server runs on any text: tolerant check, name index, semantic
//! tokens, completion at a position derived from the input, never a panic.
#![no_main]
use gobo_lsp::Workspace;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let (pos, text) = match data.split_first() {
        Some((p, rest)) => (*p as usize, String::from_utf8_lossy(rest).into_owned()),
        None => return,
    };
    let mut ws = Workspace::new();
    ws.open("file:///fuzz.gobo", Some("gobo"), text.clone(), 1);
    let mut off = (pos * text.len() / 256).min(text.len());
    while !text.is_char_boundary(off) {
        off -= 1;
    }
    let doc = ws.doc("file:///fuzz.gobo").unwrap();
    let _ = gobo_lsp::diag::diagnostics(&ws, doc);
    let _ = gobo_lsp::complete::complete(&ws, doc, off as u32);
    if let Some(a) = ws.analysis("file:///fuzz.gobo") {
        let _ = gobo_lsp::tokens::encode(doc, &a);
        let _ = gobo_lsp::nav::hover(doc, &a, off as u32);
        let _ = gobo_lsp::hints::signature_help(&ws, doc, &a, off as u32);
        let _ = gobo_lsp::nav::references(&ws, doc, &a, off as u32, true);
    }
});
