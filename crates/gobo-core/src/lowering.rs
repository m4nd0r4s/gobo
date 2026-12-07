//! The seam between the language and the host's vocabulary (L4i, bead `.117`).
//!
//! The core compiles a module in a fixed order: the sugar pass, **the host's lowering** (a
//! `behaviour`, a `system`, `query<..>` and `res<R>()` become structs, impls and typed host calls),
//! the checker, the host's checks on the typed code, and `may_yield`. Everything the core needs to
//! know about the second and fourth step goes through these two traits; nothing in the pipeline
//! names the ECS any more. The ECS is the one provider so far ([`crate::ecs::EcsLowering`]).
//!
//! What the traits do **not** cover yet (and what [`crate::ecs`] still is): the *syntax* the parser
//! reads by shape (`query<..>`, `res<..>`, `get<..>`, `behaviour` items are AST nodes), the typed
//! table `Hir::ecs` / `Program::ecs` that `bevy_gobo` and the language server read by field, and the
//! migration rules. See `docs/language-l4i.md` section 5 for the plan of record.
use crate::hir::Hir;
use gobo_syntax::Diagnostic;
use gobo_syntax::ast::Module;
use std::any::Any;

/// What a lowering tells the core about the program it lowered.
pub trait HostInfo: Any + std::fmt::Debug + Send + Sync {
    fn as_any(&self) -> &dyn Any;
    /// A function the host runs to completion in one VM entry (a hook, a system): what to call
    /// it in the "cannot wait" message (`on update`, `the system `move``), or `None` if it may wait.
    fn run_to_completion(&self, func: &str) -> Option<String>;
    /// The role the host gives a declared type (`behaviour`, `component`, `event`, `message`,
    /// `resource`), or `""` for plain data.
    fn type_role(&self, name: &str) -> &'static str;
    /// A struct the lowering made up (not a type the author wrote): left out of the type table.
    fn hidden_struct(&self, name: &str) -> bool;
}

/// The result of a lowering.
pub struct Lowered {
    pub module: Module,
    pub info: Box<dyn HostInfo>,
    pub diags: Vec<Diagnostic>,
    /// How many host-function declarations the lowering appended at the end of `module`: they
    /// belong with the interface items.
    pub host_items: usize,
}

/// A host vocabulary that is lowered into the language before type checking.
pub trait Lowering: Sync {
    /// Rewrite every item of `module` after the first `skip` (the prelude).
    fn lower(&self, module: Module, skip: usize) -> Lowered;
    /// The checks that need types (state is plain data, ..), after the checker.
    fn validate(&self, hir: &Hir, info: &dyn HostInfo) -> Vec<Diagnostic>;
}

/// The lowering every compile uses: the ECS vocabulary.
pub fn default_lowering() -> &'static dyn Lowering {
    &crate::ecs::EcsLowering
}
