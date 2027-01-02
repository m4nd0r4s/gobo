//! A host interface the engine only half implements: the rest is stubbed with zero values.
extern crate gobo_host as gobo;
use gobo_host::{Engine, Value};

struct Game {
    log: Vec<f64>,
}

struct GameApi;

#[gobo_host::module(name = "game", ctx = Game)]
impl GameApi {
    pub fn record(ctx: &mut Game, v: f64) {
        ctx.log.push(v);
    }
}

// What the full game declares: `game::record` is implemented here, everything else is not.
const FULL: &str = r#"
@module("ui") struct Pair { a: int, b: float }
@module("ui") enum Shade { Dark, Light }
@module("game") enum Mode { Idle, Busy }
module game
fn record(v: float)
/// Is the window open?
fn window_open() -> bool
fn width() -> int
fn scale() -> float
fn title() -> string
fn names() -> [string]
fn maybe() -> int?
fn pair() -> Pair
fn shade() -> Shade
fn mode() -> Mode
fn shout(text: string, times: int)
module ui
fn is_drawn() -> bool
fn label(text: string) -> string
"#;

#[test]
fn what_the_engine_has_not_got_gives_zero_and_does_nothing() {
    let engine = Engine::<Game>::new()
        .interface("@module(\"game\") enum Mode { Idle, Busy }\n")
        .module(GameApi::module())
        .stub_rest(FULL);
    let stubbed = engine.stubbed();
    assert!(stubbed.contains(&("game", 10)), "{stubbed:?}");
    assert!(stubbed.contains(&("ui", 2)), "{stubbed:?}");
    let mut rt = engine
        .load(
            "use ui\nuse ui::Shade\nuse game::Mode\n\
             fn run() -> int {\n\
                 record(1.5)\n\
                 shout(\"hello\", 3)\n\
                 var n = 0\n\
                 if window_open() { n += 100 }\n\
                 if is_drawn() { n += 100 }\n\
                 n += width()\n\
                 if scale() == 0.0 { n += 1 }\n\
                 if title() == \"\" { n += 2 }\n\
                 if names().len() == 0 { n += 4 }\n\
                 match maybe() { Some(_) => { n += 100 }, None => { n += 8 } }\n\
                 let p = pair()\n\
                 if p.a == 0 and p.b == 0.0 { n += 16 }\n\
                 match shade() { Shade::Dark => { n += 32 }, Shade::Light => { n += 100 } }\n\
                 match mode() { Mode::Idle => { n += 64 }, Mode::Busy => { n += 1000 } }\n\
                 if label(\"x\") == \"\" { n += 128 }\n\
                 n\n\
             }",
        )
        .unwrap_or_else(|e| panic!("{e}"));
    let mut game = Game { log: vec![] };
    let f = rt.func::<(), i64>("run").unwrap();
    assert_eq!(rt.call(&mut game, f, ()).unwrap(), 1 + 2 + 4 + 8 + 16 + 32 + 64 + 128);
    assert_eq!(game.log, vec![1.5]);
}

#[test]
fn a_function_the_engine_has_is_not_replaced() {
    let engine = Engine::<Game>::new().module(GameApi::module()).stub_rest(FULL);
    let mut rt = engine.load("fn run() { record(2.5) }").unwrap();
    let mut game = Game { log: vec![] };
    let f = rt.func::<(), ()>("run").unwrap();
    rt.call(&mut game, f, ()).unwrap();
    assert_eq!(game.log, vec![2.5]);
    let _ = Value::None;
}
