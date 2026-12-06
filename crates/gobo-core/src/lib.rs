//! Gobo core (L0 spike): checker, bytecode, compiler, verifier and the split-slot VM.
//!
//! `unsafe` is confined to [`vm`]; everything else is `deny(unsafe_code)`.
#![deny(unsafe_code)]

pub mod bytecode;
pub mod check;
pub mod compile;
pub mod disasm;
pub mod hir;
pub mod ty;
pub mod verify;
pub mod vm;

pub use gobo_syntax as syntax;
use gobo_syntax::{Diagnostic, Severity};
use ty::HostSig;

/// The whole front end: parse, check, compile. Returns every diagnostic on failure.
pub fn compile_source(src: &str, host: &[HostSig]) -> Result<bytecode::Program, Vec<Diagnostic>> {
    compile_source_with(src, host, compile::Options::default())
}

/// As [`compile_source`], with compiler options (for the ablation benchmarks).
pub fn compile_source_with(
    src: &str,
    host: &[HostSig],
    opts: compile::Options,
) -> Result<bytecode::Program, Vec<Diagnostic>> {
    let parsed = gobo_syntax::parse_module(src);
    if parsed
        .diagnostics
        .iter()
        .any(|d| d.severity == Severity::Error)
    {
        return Err(parsed.diagnostics);
    }
    let hir = check::check(&parsed.module, host)?;
    compile::compile_with(&hir, opts)
}

/// Render all diagnostics of a failed compile.
pub fn render_diagnostics(file: &str, src: &str, diags: &[Diagnostic]) -> String {
    diags
        .iter()
        .map(|d| d.render(file, src))
        .collect::<Vec<_>>()
        .join("\n")
}
