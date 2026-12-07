//! L1b host binding: functions that take and return strings, lists, options, structs, `data` and
//! enums; module namespaces and `use`; error messages from the host; the `.goboi` interface.
extern crate gobo_host as gobo;
use gobo_host::{Engine, Trap, Value};

struct Game {
    log: Vec<String>,
    score: i64,
}

struct GameApi;

#[gobo_host::module(name = "game", ctx = Game)]
impl GameApi {
    // raw: numbers only (the fast path)
    pub fn add_score(ctx: &mut Game, n: i64) -> i64 {
        ctx.score += n;
        ctx.score
    }
    // values: a string in, nothing out
    pub fn log(ctx: &mut Game, message: String) {
        ctx.log.push(message);
    }
    // a string out, a list in
    pub fn join(_ctx: &Game, parts: Vec<String>, sep: String) -> String {
        parts.join(&sep)
    }
    // options both ways
    pub fn find(_ctx: &Game, names: Vec<String>, needle: String) -> Option<i64> {
        names.iter().position(|n| *n == needle).map(|i| i as i64)
    }
    // a struct and an enum through `Value`, with the Gobo signature given explicitly
    #[gobo(sig = "(at: Vec3, team: Team) -> Hit")]
    pub fn spawn(ctx: &mut Game, at: gobo_host::Vec3, team: Value) -> Value {
        ctx.log
            .push(format!("spawn {} {}", at.x, team.variant().unwrap()));
        Value::strukt(&[
            ("entity", Value::Int(7)),
            (
                "label",
                Value::Str(format!("{}@{}", team.variant().unwrap(), at.x)),
            ),
        ])
    }
    #[gobo(sig = "(h: Hit) -> Team")]
    pub fn team_of(_ctx: &Game, h: Value) -> Value {
        if h.field("label")
            .and_then(Value::as_str)
            .is_some_and(|s| s.starts_with("Red"))
        {
            Value::unit_variant("Red")
        } else {
            Value::unit_variant("Blue")
        }
    }
    // an error with a message
    pub fn load(_ctx: &Game, path: String) -> Result<String, String> {
        if path.ends_with(".txt") {
            Ok(format!("contents of {path}"))
        } else {
            Err(format!("cannot open `{path}`"))
        }
    }
}

struct AudioApi;

#[gobo_host::module(name = "audio", ctx = Game)]
impl AudioApi {
    pub fn log(ctx: &mut Game, message: String) {
        ctx.log.push(format!("audio: {message}"));
    }
    pub fn volume(_ctx: &Game) -> f64 {
        0.5
    }
}

const TYPES: &str = "
enum Team { Red, Blue }
struct Hit { entity: int, label: string }
";

fn engine() -> Engine<Game> {
    Engine::<Game>::new()
        .interface(TYPES)
        .module(GameApi::module())
        .module(AudioApi::module())
}

fn game() -> Game {
    Game {
        log: vec![],
        score: 0,
    }
}

#[test]
fn strings_lists_and_options_cross_both_ways() {
    let mut rt = engine()
        .load(
            r#"
fn go() -> int {
    game::log("hello")
    let s = game::join(["a", "b", "c"], "-")
    game::log(s)
    let at = game::find(["x", "y", "z"], "y") ?? -1
    let none = game::find(["x"], "q") ?? -1
    at * 10 + none + s.len() * 100
}
"#,
        )
        .unwrap();
    let mut g = game();
    let f = rt.func::<(), i64>("go").unwrap();
    // at = 1 -> 10, none = -1, "a-b-c" has 5 -> 500
    assert_eq!(rt.call(&mut g, f, ()).unwrap(), 509);
    assert_eq!(g.log, ["hello", "a-b-c"]);
}

#[test]
fn structs_and_enums_cross_through_values() {
    let mut rt = engine()
        .load(
            r#"
use math::Vec3

fn go() -> int {
    let hit = game::spawn(Vec3::new(3, 0, 0), Team::Red)
    let team = game::team_of(hit)
    let blue = game::team_of(game::spawn(Vec3::new(1, 0, 0), Team::Blue))
    let t = match team { Team::Red => 1, Team::Blue => 2 }
    let b = match blue { Team::Red => 10, Team::Blue => 20 }
    hit.entity * 100 + t + b + hit.label.len() * 1000
}
"#,
        )
        .unwrap();
    let mut g = game();
    let f = rt.func::<(), i64>("go").unwrap();
    // entity 7 -> 700, label "Red@3" has 5 -> 5000, red -> 1, blue -> 20
    assert_eq!(rt.call(&mut g, f, ()).unwrap(), 700 + 5000 + 1 + 20);
    assert_eq!(g.log, ["spawn 3 Red", "spawn 1 Blue"]);
}

#[test]
fn host_errors_carry_their_message() {
    let mut rt = engine()
        .load("fn go(p: string) -> string { game::load(p) }")
        .unwrap();
    let mut g = game();
    let id = rt.vm().program().func_index("go").unwrap();
    let ok = rt
        .call_values(&mut g, id, &[Value::Str("a.txt".into())])
        .unwrap();
    assert_eq!(ok, Value::Str("contents of a.txt".into()));
    let e = rt
        .call_values(&mut g, id, &[Value::Str("a.png".into())])
        .unwrap_err();
    assert_eq!(e.trap(), Some(Trap::Host));
    assert_eq!(e.message.as_deref(), Some("cannot open `a.png`"));
    assert!(e.to_string().contains("cannot open `a.png`"), "{e}");
}

#[test]
fn modules_are_namespaces_and_use_picks_between_them() {
    // `log` exists in two modules: a bare call is ambiguous, a qualified or imported one is fine
    let src = r#"
use audio::log
fn go() -> int {
    log("imported")
    game::log("qualified")
    audio::volume() as int + game::add_score(5)
}
"#;
    let mut rt = engine().load(src).unwrap();
    let mut g = game();
    let f = rt.func::<(), i64>("go").unwrap();
    assert_eq!(rt.call(&mut g, f, ()).unwrap(), 5);
    assert_eq!(g.log, ["audio: imported", "qualified"]);

    let err = engine()
        .load("fn go() { log(\"x\") }")
        .err()
        .expect("`log` is in two modules");
    let text = err.render("t.gobo", "fn go() { log(\"x\") }");
    assert!(text.contains("log"), "{text}");
    // a name only one module has needs no qualification
    assert!(engine().load("fn go() -> float { volume() }").is_ok());
}

#[test]
fn the_goboi_interface_describes_the_host_api() {
    let e = engine();
    let text = e.goboi();
    assert!(text.contains("module game\n"), "{text}");
    assert!(text.contains("fn add_score(n: int) -> int\n"), "{text}");
    assert!(
        text.contains("fn join(parts: [string], sep: string) -> string\n"),
        "{text}"
    );
    assert!(
        text.contains("fn find(names: [string], needle: string) -> int?\n"),
        "{text}"
    );
    assert!(
        text.contains("fn spawn(at: Vec3, team: Team) -> Hit\n"),
        "{text}"
    );
    assert!(
        text.contains("module audio\nfn log(message: string)\n"),
        "{text}"
    );
    assert!(GameApi::module().goboi().starts_with("module game\n"));
    // the generated text is itself valid input: an editor loads it to complete host calls
    let parsed = gobo_host::gobo_core::syntax::parse_interface(&text);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
}

#[test]
fn a_missing_host_function_is_a_load_error() {
    let e = Engine::<Game>::new()
        .interface("module game\nfn nowhere(x: int) -> int\n")
        .load("fn go() -> int { nowhere(1) }")
        .err()
        .unwrap();
    assert!(e.to_string().contains("nowhere"), "{e}");
}
