//! The recovering parser: any text yields a tree that covers every byte, never a panic.
#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let src = String::from_utf8_lossy(data);
    let p = gobo_syntax::parse_module(&src);
    assert_eq!(p.tree.text_from_tokens(), src, "the tree must be lossless");
});
