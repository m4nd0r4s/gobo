//! G1: `@state enum`, `state::set/current/is`, `@on(enter(..))`, `@on(exit(..))`, `@in_state(..)` and
//! `run_if: state::is(..)` lower to plain Gobo over the four host functions of the `state` module.
use gobo_core::check_source_with;

const IFACE: &str = "module state\nfn __set(slot: int, tag: int, ints: [int], strs: [string])\nfn __tag(slot: int, which: int) -> int\nfn __int(slot: int, which: int, k: int) -> int\nfn __str(slot: int, which: int, k: int) -> string\n";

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

const DATA: &str = "use state::{@state, @substate, @computed, @in_state}\nuse ecs::{@system, @on, @behaviour}\n@state enum GameState { Menu, Level(n: int), Victory, GameOver }\n@state enum MenuScreen { Main, Options }\n@substate(GameState::Level(_)) enum Play { Running, Paused }\n@computed(from: GameState::Level(_) or Play::Paused) enum Busy { Yes }\n";

#[test]
fn data_variants_substates_and_computed_states_compile() {
    let src = format!(
        "{DATA}fn go() {{ state::set(GameState::Level(2)); state::set(Play::Paused); state::set(MenuScreen::Options) }}\n\
         fn lv() -> int {{ match GameState::current() {{ GameState::Level(n) => n, _ => 0 }} }}\n\
         fn now() -> GameState {{ state::current() }}\n\
         fn typed() -> bool {{ let s: MenuScreen = state::current(); s == MenuScreen::Main }}\n\
         fn cmp() -> bool {{ state::current() == Play::Running }}\n\
         fn busy() -> bool {{ state::is(Busy::Yes) and state::is(GameState::Level(_)) and state::is(GameState::Level(1) or GameState::Victory) }}\n\
         @on(enter(GameState::Level(n))) fn begin() {{ let m = n + 1 }}\n\
         @on(exit(GameState::Level(_))) fn leave() {{ }}\n\
         @on(enter(Play::Paused)) fn paused() {{ }}\n\
         @in_state(GameState::Level(_)) @system(Update) fn tick(dt: float) {{ }}\n"
    );
    let hir = compile(&src).unwrap_or_else(|e| panic!("{e:?}"));
    let st = &hir.ecs.states;
    assert_eq!(st.len(), 4);
    assert_eq!(st[0].fields[1], [gobo_core::state::FieldKind::Int]);
    assert!(
        matches!(st[2].kind, gobo_core::state::StateKind::Sub { ref parent, .. } if parent == "GameState")
    );
    assert_eq!(st[3].kind, gobo_core::state::StateKind::Computed);
    assert_eq!(st[3].conds[0].len(), 2);
}

#[test]
fn bare_current_with_several_roots_needs_a_type() {
    let src = format!("{DATA}fn now() {{ let s = state::current() }}\n");
    let e = compile(&src).unwrap_err();
    assert!(e.iter().any(|(_, m)| m.contains("which state")), "{e:?}");
}

#[test]
fn state_errors_are_clear() {
    let cases = [
        ("@state enum S { A, B(x: float) }", "E0291", "cannot hold"),
        ("@state enum S { A, B { x: int } }", "E0291", "positional"),
        (
            "@substate(Nope::A) enum P { X }",
            "E0292",
            "not a state enum",
        ),
        (
            "@state enum S { A, B(n: int) }\n@substate(S::B) enum P { X }",
            "E0293",
            "carries 1 value",
        ),
        (
            "@state enum S { A, B(n: int) }\n@substate(S::C(_)) enum P { X }",
            "E0293",
            "no variant",
        ),
        (
            "@state enum S { A, B(n: int) }\n@computed(from: S::A) enum C { Y }\n@computed(from: C::Y) enum D { Y }",
            "E0292",
            "cannot be used",
        ),
        (
            "@state enum S { A }\n@computed enum C { Y }",
            "E0294",
            "no rule",
        ),
        (
            "@state enum S { A, B(n: int) }\nfn f() { state::set(S::B(1, 2)) }",
            "",
            "",
        ),
        (
            "@state enum S { A, B(n: int) }\nfn f() -> bool { state::is(S::B) }",
            "E0293",
            "carries 1 value",
        ),
        (
            "@state enum S { A, B(n: int) }\n@on(enter(S::B(a, b))) fn f() {}",
            "E0293",
            "carries 1 value",
        ),
        (
            "@state enum S { A }\n@computed(from: S::A) enum C { Y }\nfn f() { state::set(C::Y) }",
            "E0290",
            "computed state",
        ),
    ];
    for (body, code, msg) in cases {
        let src = format!(
            "use state::{{@state, @substate, @computed}}\nuse ecs::{{@system, @on}}\n{body}\n"
        );
        let e = compile(&src).unwrap_err();
        assert!(
            e.iter()
                .any(|(c, m)| (code.is_empty() || c == code) && m.contains(msg)),
            "{body}: {e:?}"
        );
    }
}
