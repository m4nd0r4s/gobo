//! The facade crate: `use gobo::*` gives an embedder the compiler, the VM and the host API
//! (`#[gobo::module]`, `#[derive(GoboData)]`, `Engine`, `Runtime`).
extern crate self as gobo;

pub use gobo_core as core;
pub use gobo_host::*;
