//! G4: multiple `@state` enums, data variants, `@substate` and `@computed` in the editor: completion
//! and hover for the variants and their data, the attributes from the host registry, and clear errors
//! (a pattern of the wrong arity, a substate whose parent does not exist).
mod common;
use common::*;
use gobo_lsp::json::Json;

const IFACE: &str = "module state\nfn __set(slot: int, tag: int, ints: [int], strs: [string])\nfn __tag(slot: int, which: int) -> int\nfn __int(slot: int, which: int, k: int) -> int\nfn __str(slot: int, which: int, k: int) -> string\n";
const URI: &str = "file:///p/flow.gobo";

const SRC: &str = "use state::{@state, @substate, @computed, @in_state}
use ecs::{@system, @on}

/// Where the game is.
@state enum GameState { Menu, Level(n: int), Victory }
@state enum MenuScreen { Main, Options }
@substate(GameState::Level(_)) enum Play { Running, Paused }
@computed(from: GameState::Level(_) or Play::Paused) enum Busy { Yes }

@on(enter(GameState::Level(n))) fn begin() { let m = n + 1 }
@in_state(GameState::Level(_)) @system(Update) fn tick(dt: float) { }
fn next() { state::set(GameState::Level(2)) }
fn now() -> GameState { state::current() }
fn menu() -> MenuScreen { MenuScreen::current() }
";

fn client() -> Client {
    let mut c = Client::new();
    c.server.ws.set_interface("file:///p/state.goboi", IFACE);
    c
}

fn errors(ds: &[Json]) -> Vec<&Json> {
    ds.iter()
        .filter(|d| d.path("severity").and_then(Json::as_i64) == Some(1))
        .collect()
}

fn msgs(ds: &[Json]) -> String {
    errors(ds)
        .iter()
        .map(|d| d.path("message").and_then(Json::as_str).unwrap_or(""))
        .collect::<Vec<_>>()
        .join(" | ")
}

#[test]
fn a_program_with_several_states_data_substates_and_computed_states_is_clean() {
    let mut c = client();
    let ds = c.open(URI, SRC);
    assert!(errors(&ds).is_empty(), "{}", msgs(&ds));
}

#[test]
fn completion_and_hover_know_the_variants_and_their_data() {
    let mut c = client();
    let src = format!("{SRC}fn probe() {{\n    let a = GameState::\n    let b = state::\n}}\n");
    c.open(URI, &src);
    let (l, ch) = find(&src, "GameState::\n", 11);
    let v = labels(&c.at("textDocument/completion", URI, l, ch));
    for want in ["Menu", "Level", "Victory", "current", "active", "set"] {
        assert!(v.contains(&want.to_string()), "{want} in {v:?}");
    }
    let (l, ch) = find(&src, "state::\n", 7);
    let v = labels(&c.at("textDocument/completion", URI, l, ch));
    for want in ["set", "current", "is"] {
        assert!(v.contains(&want.to_string()), "{want} in {v:?}");
    }
    // hover: the variant shows its data, the attributes show the host's usage
    let (l, ch) = find(&src, "GameState::Level(n)", 12);
    let h = c.at("textDocument/hover", URI, l, ch);
    let v = h
        .path("contents.value")
        .and_then(Json::as_str)
        .unwrap_or("");
    assert!(v.contains("Level") && v.contains("n: int"), "{v}");
    let (l, ch) = find(&src, "@substate(", 2);
    let h = c.at("textDocument/hover", URI, l, ch);
    let v = h
        .path("contents.value")
        .and_then(Json::as_str)
        .unwrap_or("");
    assert!(v.contains("SubStates") && v.contains("`state`"), "{v}");
    let (l, ch) = find(&src, "@computed(", 2);
    let h = c.at("textDocument/hover", URI, l, ch);
    let v = h
        .path("contents.value")
        .and_then(Json::as_str)
        .unwrap_or("");
    assert!(v.contains("ComputedStates"), "{v}");
}

#[test]
fn state_errors_are_clear_in_the_editor() {
    let mut c = client();
    let head = "use state::{@state, @substate, @computed}\nuse ecs::{@system, @on}\n@state enum G { Menu, Level(n: int) }\n";
    for (tail, want) in [
        (
            "@on(enter(G::Level(a, b))) fn f() { }\n",
            "`G::Level` carries 1 value, but the pattern gives 2",
        ),
        (
            "fn f() -> bool { state::is(G::Level) }\n",
            "carries 1 value",
        ),
        (
            "@substate(Nope::Level(_)) enum P { A, B }\n",
            "`Nope` is not a state enum",
        ),
        (
            "@state enum S { A, B(x: float) }\n",
            "which a state cannot hold",
        ),
    ] {
        let src = format!("{head}{tail}");
        let ds = c.open(URI, &src);
        assert!(msgs(&ds).contains(want), "{tail}: {}", msgs(&ds));
    }
}
