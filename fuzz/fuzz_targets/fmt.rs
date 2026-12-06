//! The formatter on any text: it never panics, and when it accepts a source its output is a
//! fixed point that parses to the same tokens (the library also checks the tokens itself).
#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let src = String::from_utf8_lossy(data);
    if let Ok(once) = gobo_syntax::fmt::format(&src) {
        let twice = gobo_syntax::fmt::format(&once).expect("formatted output parses");
        assert_eq!(once, twice, "gobo fmt is not idempotent");
    }
});
