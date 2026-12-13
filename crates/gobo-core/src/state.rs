//! The `state` host module (G1): game states declared in Gobo, run by the host.
//!
//! ```gobo
//! use state::@state
//! use ecs::{@system, @on}
//!
//! @state enum GameState { Menu, Playing, Paused, GameOver }
//!
//! @on(enter(GameState::Playing)) fn begin_round() { .. }      // the frame the state is entered
//! @on(exit(GameState::Playing)) fn end_round() { .. }
//! @system(Update, run_if: state::is(GameState::Playing)) fn tick(dt: float) { .. }
//! fn pause() { state::set(GameState::Paused) }                // takes effect next frame
//! ```
//!
//! An `@state enum` is an ordinary enum plus a **slot** in the host: the first variant is the
//! initial state. This pass (run with the coroutine sugar, before the ECS pass) writes the
//! functions each state enum gets as plain Gobo, parsed past the end of the user's text, and
//! rewrites the calls of the module's vocabulary:
//!
//! * `state::set(S::V)`, `state::is(S::V)` are `S::set(S::V)`, `S::is(S::V)` (the enum is the one
//!   the variant belongs to; `S::set(v)` and `S::is(v)` also take a value), `state::current()` is
//!   `S::current()` when the program has one state enum, `state::entered(S::V)` /
//!   `state::exited(S::V)` are what `@on(enter(..))` / `@on(exit(..))` come to (see `gobo-syntax`'s
//!   lowering);
//! * the host side is four functions of its own `state` module (`__set`, `__current`,
//!   `__entered`, `__exited`), which take the slot and the variant's number.
//!
//! The host (`bevy_gobo`) keeps each slot as a Bevy `States` value, so Rust systems can read
//! `State<..>` and `in_state(..)`, and a hot reload keeps the current state by the variant's name.
use gobo_syntax::ast::*;

/// One `@state enum`.
#[derive(Clone, Debug, PartialEq)]
pub struct StateInfo {
    /// The enum's name as declared (`GameState`, or `game::GameState` in a project).
    pub name: String,
    pub variants: Vec<String>,
}

/// The `@state enum`s of `module` (after the first `skip` items), in declaration order: the
/// index is the slot the host numbers them by.
pub fn collect(module: &Module, skip: usize) -> Vec<StateInfo> {
    module
        .items
        .iter()
        .skip(skip)
        .filter_map(|it| match it {
            Item::Enum(e) if e.attrs.iter().any(|a| a.name.name == "state") => Some(StateInfo {
                name: e.name.name.clone(),
                variants: e.variants.iter().map(|v| v.name.name.clone()).collect(),
            }),
            _ => None,
        })
        .collect()
}

/// The text of what a state enum gets.
fn impl_text(slot: usize, s: &StateInfo) -> String {
    let n = &s.name;
    let arms: Vec<String> = s
        .variants
        .iter()
        .enumerate()
        .map(|(i, v)| format!("{i} => {n}::{v}"))
        .collect();
    format!(
        "impl {n} {{\n\
         fn set(next: {n}) {{ state::__set({slot}, next as int) }}\n\
         fn current() -> {n} {{ match state::__current({slot}) {{ {arms}, _ => {n}::{first} }} }}\n\
         fn is(v: {n}) -> bool {{ state::__current({slot}) == v as int }}\n\
         fn entered(v: {n}) -> bool {{ state::__entered({slot}, v as int) }}\n\
         fn exited(v: {n}) -> bool {{ state::__exited({slot}, v as int) }}\n\
         }}\n",
        arms = arms.join(", "),
        first = s.variants.first().map_or("", |v| v.as_str()),
    )
}

/// The impl of every state enum, as items whose spans lie past `from` (the end of the user's
/// text and of the other generated text).
pub fn generate(states: &[StateInfo], from: u32) -> Vec<Item> {
    let mut items = Vec::new();
    let mut offset = from;
    for (slot, s) in states.iter().enumerate() {
        if s.variants.is_empty() {
            continue;
        }
        let text = impl_text(slot, s);
        let padded = format!("{}{}", " ".repeat(offset as usize), text);
        let parsed = gobo_syntax::parse_module(&padded);
        items.extend(parsed.module.items);
        offset += text.len() as u32 + 1;
    }
    items
}

/// Which state enum a variant path (`GameState::Playing`, `game::GameState::Playing`) belongs to.
fn of_path(states: &[StateInfo], p: &str) -> Option<usize> {
    let (owner, _) = p.rsplit_once("::")?;
    states
        .iter()
        .position(|s| s.name == owner || s.name.ends_with(&format!("::{owner}")))
}

/// The rewrite of one `state::name(args)` call: `None` when it is not one, `Some(Err(..))` with
/// a message when it cannot be resolved, else the path of the enum's function to call.
pub fn rewrite_call(
    states: &[StateInfo],
    callee: &str,
    args: &[Arg],
) -> Option<Result<String, String>> {
    let name = callee.strip_prefix("state::")?;
    if !matches!(name, "set" | "is" | "entered" | "exited" | "current") {
        return None;
    }
    let want = usize::from(name != "current");
    if args.len() != want {
        return Some(Err(if want == 0 {
            format!("`state::{name}` takes no arguments")
        } else {
            format!("`state::{name}` takes one state value: `state::{name}(GameState::Playing)`")
        }));
    }
    let by_arg = args.first().and_then(|a| match &a.expr.kind {
        ExprKind::Path(p) => of_path(states, p),
        _ => None,
    });
    let i = match (by_arg, states.len()) {
        (Some(i), _) => i,
        (None, 1) => 0,
        (None, 0) => {
            return Some(Err(
                "no `@state enum` is declared: `@state enum GameState { Menu, Playing }`".into(),
            ));
        }
        (None, _) => {
            return Some(Err(format!(
                "which state? write `{}::{name}(..)` with the enum's name, or give a variant: `state::{name}(GameState::Playing)`",
                states[0].name
            )));
        }
    };
    Some(Ok(format!("{}::{name}", states[i].name)))
}
