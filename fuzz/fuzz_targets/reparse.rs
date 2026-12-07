//! The incremental re-parse must give exactly what a full parse gives: the input is a text, a
//! cut position and an inserted piece (split by the first NUL bytes); parse the text, apply the
//! edit with `reparse`, and compare the tree dump, the AST and the diagnostics with `parse_module`.
#![no_main]
use gobo_syntax::incremental::reparse;
use gobo_syntax::{parse_module, Parsed};
use libfuzzer_sys::fuzz_target;

fn norm(p: &Parsed) -> Vec<String> {
    let mut v: Vec<String> = p
        .diagnostics
        .iter()
        .map(|d| format!("{}@{}..{} {}", d.code, d.span.start, d.span.end, d.message))
        .collect();
    v.sort();
    v
}

fuzz_target!(|data: &[u8]| {
    let mut parts = data.splitn(3, |b| *b == 0);
    let base = String::from_utf8_lossy(parts.next().unwrap_or(&[])).into_owned();
    let cut = parts.next().unwrap_or(&[]);
    let ins = String::from_utf8_lossy(parts.next().unwrap_or(&[])).into_owned();
    let at = cut.first().copied().unwrap_or(0) as usize * base.len() / 256;
    let len = cut.get(1).copied().unwrap_or(0) as usize % 40;
    let mut a = at.min(base.len());
    while !base.is_char_boundary(a) {
        a -= 1;
    }
    let mut b = (a + len).min(base.len());
    while !base.is_char_boundary(b) {
        b -= 1;
    }
    let new = format!("{}{}{}", &base[..a], ins, &base[b..]);
    let old = parse_module(&base);
    let (inc, _) = reparse(&old, &new, false);
    let full = parse_module(&new);
    assert_eq!(inc.tree.debug_dump(), full.tree.debug_dump());
    assert_eq!(norm(&inc), norm(&full));
    assert_eq!(format!("{:?}", inc.module), format!("{:?}", full.module));
});
