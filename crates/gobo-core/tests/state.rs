//! G1: `@state enum`, `state::set/current/is`, `@on(enter(..))`, `@on(exit(..))`, `@in_state(..)` and
//! `run_if: state::is(..)` lower to plain Gobo over the four host functions of the `state` module.
use gobo_core::check_source_with;

const IFACE: &str = "module state\nfn __set(slot: int, tag: int)\nfn __current(slot: int) -> int\nfn __entered(slot: int, tag: int) -> bool\nfn __exited(slot: int, tag: int) -> bool\n";

fn compile(src: &str) -> Result<gobo_core::hir::Hir, Vec<(String, String)>> {
    check_source_with(src, Some(IFACE), &[], true).map_err(|d| {
        d.into_iter()
            .map(|d| (d.code.to_string(), d.message))
            .collect()
    })
}

const HEAD: &str = "use state::{@state, @in_state}\nuse ecs::{@system, @on, @behaviour}\n@state enum GameState { Menu, Playing, Paused }\n";

#[test]
fn a_state_enum_gets_its_functions_and_the_host_sees_the_slot() {
    let src = format!(
        "{HEAD}fn go() {{ state::set(GameState::Playing) }}\nfn now() -> GameState {{ state::current() }}\nfn playing() -> bool {{ state::is(GameState::Playing) }}\nfn typed() -> bool {{ GameState::current() == GameState::Menu }}\n"
    );
    let hir = compile(&src).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(hir.ecs.states.len(), 1);
    assert_eq!(hir.ecs.states[0].name, "GameState");
    assert_eq!(hir.ecs.states[0].variants, ["Menu", "Playing", "Paused"]);
}

#[test]
fn hooks_and_conditions_are_systems_over_the_state_functions() {
    let src = format!(
        "{HEAD}@on(enter(GameState::Playing)) fn begin() {{ }}\n@on(exit(GameState::Playing)) fn end() {{ }}\n@in_state(GameState::Playing) @system(Update) fn tick(dt: float) {{ }}\n@system(Update, run_if: state::is(GameState::Paused)) fn frozen(dt: float) {{ }}\n"
    );
    let hir = compile(&src).unwrap_or_else(|e| panic!("{e:?}"));
    let names: Vec<_> = hir.ecs.systems.iter().map(|s| s.name.as_str()).collect();
    for n in ["begin", "end", "tick", "frozen"] {
        assert!(names.contains(&n), "{n} in {names:?}");
    }
}

#[test]
fn a_behaviour_runs_its_frame_hooks_only_in_its_state() {
    let src = format!(
        "{HEAD}@in_state(GameState::Playing)\n@behaviour struct Mover {{ var t: float = 0.0 }}\nimpl Mover {{\n    @on(update) fn update(var self, dt: float) {{ self.t += dt }}\n    @on(start) fn start(var self) {{ self.t = 0.0 }}\n}}\n"
    );
    compile(&src).unwrap_or_else(|e| panic!("{e:?}"));
}

#[test]
fn a_misspelt_variant_and_a_missing_enum_are_errors() {
    let bad = format!("{HEAD}fn go() {{ state::set(GameState::Plaiyng) }}\n");
    let e = compile(&bad).unwrap_err();
    assert!(e.iter().any(|(_, m)| m.contains("Plaiyng")), "{e:?}");
    let none = "fn go() { state::set(Mode::A) }\n";
    let e = compile(none).unwrap_err();
    assert!(e.iter().any(|(c, _)| c == "E0290"), "{e:?}");
    let two =
        format!("{HEAD}@state enum Mode {{ A, B }}\nfn now() {{ let s = state::current() }}\n");
    let e = compile(&two).unwrap_err();
    assert!(e.iter().any(|(_, m)| m.contains("which state")), "{e:?}");
}

#[test]
fn several_states_resolve_by_the_variant() {
    let src = format!(
        "{HEAD}@state enum Mode {{ Easy, Hard }}\nfn go() {{ state::set(Mode::Hard); state::set(GameState::Paused) }}\nfn m() -> Mode {{ Mode::current() }}\n"
    );
    let hir = compile(&src).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(hir.ecs.states.len(), 2);
}
