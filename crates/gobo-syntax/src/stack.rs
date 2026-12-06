//! Segmented stacks for the recursive stages of the front end (parser, lowering, checker,
//! compiler).
//!
//! These stages walk nested syntax recursively. A fixed nesting limit used to keep them inside a
//! small native stack (it was 64, and it had to hold on a 1 MiB stack in release and 8 MiB in
//! debug builds). [`segmented`] removes that reason: every [`SEGMENT`] levels of nesting the walk
//! continues on a **fresh stack segment** (a scoped thread with its own stack, joined when the
//! sub-walk returns), so the native stack used by any one segment is bounded however deep the
//! input is. The nesting limit that remains (`parser::MAX_DEPTH`) is a limit on how much a script
//! may ask of the compiler, not a stack-safety device.
//!
//! The price is one thread spawn per `SEGMENT` levels, paid only by inputs nested that deep.

/// Levels of nesting per stack segment.
pub const SEGMENT: u32 = 24;

/// The size of a segment's stack. Address space is reserved, pages are touched lazily.
const SEGMENT_BYTES: usize = 32 << 20;

/// Run `f(state)`, on a new stack segment when `depth` is a multiple of [`SEGMENT`] (and not 0).
/// `state` is the walker (`&mut self` of the stage): it moves to the new segment and back.
pub fn segmented<S: Send, R: Send>(
    depth: u32,
    state: &mut S,
    f: impl FnOnce(&mut S) -> R + Send,
) -> R {
    if depth == 0 || !depth.is_multiple_of(SEGMENT) {
        return f(state);
    }
    std::thread::scope(|scope| {
        let handle = std::thread::Builder::new()
            .stack_size(SEGMENT_BYTES)
            .spawn_scoped(scope, move || f(state))
            .expect("cannot allocate a stack segment");
        match handle.join() {
            Ok(r) => r,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    })
}
