//! The Gobo language server, and the same analysis for in-process use.
//!
//! The Studio links this crate and calls [`Workspace`] and the feature modules directly (no
//! JSON-RPC, no second process); `gobo-lsp` (the binary) speaks the Language Server Protocol over
//! stdio for VS Code and other editors, through [`server::Server`]. Nothing here depends on Bevy.
//!
//! * [`workspace`]: open documents (incremental re-parse), the project's `.goboi` interfaces, the
//!   analysis cache, the asset provider;
//! * [`semantic`] and [`resolve`]: the type trace and the name index of a file;
//! * [`diag`]: diagnostics with related locations, lints and quick fixes;
//! * [`nav`], [`complete`], [`hints`], [`tokens`]: hover, definition, references, rename, outline,
//!   completion, signature help, inlay hints, code lenses, semantic tokens;
//! * [`taskview`]: the coroutine view shared with the debugger.
#![forbid(unsafe_code)]

pub mod complete;
pub mod diag;
pub mod hints;
pub mod json;
pub mod nav;
pub mod resolve;
pub mod semantic;
pub mod server;
pub mod taskview;
pub mod text;
pub mod tokens;
pub mod workspace;

pub use server::Server;
pub use workspace::Workspace;
