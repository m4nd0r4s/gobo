//! `gobo-lsp`: the Gobo language server over stdio.
fn main() {
    std::process::exit(gobo_lsp::server::run_stdio());
}
