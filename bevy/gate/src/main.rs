//! The L2 decision gate (`gobo-i2v.19`): Gobo, Luau (`mlua`, the `luau` feature) and Rhai on the
//! same gameplay-shaped work, with the same host (a Bevy world) and the same per-entity effect.
//!
//! Run: `CARGO_INCREMENTAL=0 cargo run --release -p gobo-gate` (markdown tables on stdout).
extern crate gobo as gobo_host_alias;
use bevy::prelude::*;
use bevy_gobo::*;
use gobo::GoboData;
use std::cell::Cell;
use std::time::{Duration, Instant};

const N: usize = 10_000;

// ---- measuring -----------------------------------------------------------------------------------

struct Stat {
    median: Duration,
    p99: Duration,
}

fn measure(warm: usize, iters: usize, mut f: impl FnMut()) -> Stat {
    for _ in 0..warm {
        f();
    }
    let mut v: Vec<Duration> = (0..iters)
        .map(|_| {
            let t = Instant::now();
            f();
            t.elapsed()
        })
        .collect();
    v.sort();
    Stat {
        median: v[v.len() / 2],
        p99: v[v.len() * 99 / 100],
    }
}
fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}
fn row(name: &str, s: &Stat, per: usize) {
    println!(
        "| {name} | {:.3} | {:.3} | {:.0} |",
        ms(s.median),
        ms(s.p99),
        s.median.as_secs_f64() * 1e9 / per as f64
    );
}
fn header(title: &str, cols: &str) {
    println!("\n### {title}\n");
    println!("| | {cols} |");
    println!(
        "|---|{}|",
        cols.split('|')
            .map(|_| "---:")
            .collect::<Vec<_>>()
            .join("|")
    );
}

// ---- the Bevy world the three languages share -----------------------------------------------------

#[derive(Component, GoboData, Default, Clone)]
#[gobo(component, name = "Hp")]
struct HpRs {
    cur: f32,
    max: f32,
}
#[derive(Component, GoboData, Default, Clone)]
#[gobo(component, name = "Regen")]
struct RegenRs {
    per_second: f32,
}

fn spawn_world(app: &mut App) -> Vec<Entity> {
    (0..N)
        .map(|i| {
            app.world_mut()
                .spawn((
                    Transform::from_xyz(i as f32, 0.0, 0.0),
                    HpRs {
                        cur: (i % 50) as f32,
                        max: 100.0,
                    },
                    RegenRs {
                        per_second: 1.0 + (i % 7) as f32,
                    },
                ))
                .id()
        })
        .collect()
}

fn base_app() -> App {
    let mut app = App::new();
    app.add_plugins(GoboPlugin);
    app.register_gobo_component::<HpRs>();
    app.register_gobo_component::<RegenRs>();
    app.world_mut().resource_mut::<GoboRuntime>().dt_override = Some(1.0 / 60.0);
    app
}

thread_local! {
    static WORLD: Cell<*mut World> = const { Cell::new(std::ptr::null_mut()) };
}
fn world<'a>() -> &'a mut World {
    // SAFETY: set for the duration of one script frame by the caller
    unsafe { &mut *WORLD.with(Cell::get) }
}
fn ent(e: i64) -> Entity {
    Entity::from_bits(e as u64)
}

// ---- Gobo ---------------------------------------------------------------------------------------

const GOBO_MOVE: &str = r#"
use ecs::{@behaviour, @on}
use math::Vec3
@behaviour(requires: [Transform])
struct Mover {
    export speed: float = 2.0
}

impl Mover {
    @on(update) fn update(var self, dt: float) { self.transform.translation = self.transform.translation + Vec3::new(self.speed * dt, 0.0, 0.0) }
}
"#;
const GOBO_HOSTCALLS: &str = r#"
use ecs::{@behaviour, @on}
@behaviour
struct HostMover {
    export speed: float = 2.0
}

impl HostMover {
    @on(update) fn update(var self, dt: float) { set_x(self.entity, get_x(self.entity) + self.speed * dt) }
}
"#;
const GOBO_PURE: &str = r#"
use ecs::{@behaviour, @on}
@behaviour
struct Ticker {
    export speed: float = 2.0
    var t: float = 0.0
    var hits: int = 0
}

impl Ticker {
    @on(update) fn update(var self, dt: float) {
        self.t += dt * self.speed
        if self.t > 1.0 { self.t -= 1.0
            self.hits += 1 }
    }
}
"#;
const GOBO_MOVE_SYSTEM: &str = r#"
use ecs::{query, @system}
use math::Vec3
@system fn move_all(dt: float) {
    for t in query<mut Transform>() { t.translation = t.translation + Vec3::new(2.0 * dt, 0.0, 0.0) }
}
"#;
const GOBO_REGEN: &str = r#"
use ecs::{query, @system}
@system fn regen(dt: float) {
    for (hp, r) in query<mut Hp, Regen>() { hp.cur = min(hp.max, hp.cur + r.per_second * dt) }
}
"#;

struct WorldApi;
#[gobo::module(name = "world", ctx = HostCtx)]
impl WorldApi {
    pub fn get_x(c: &mut HostCtx, e: gobo::EntityId) -> f64 {
        c.world()
            .get::<Transform>(ent(e.0 as i64))
            .unwrap()
            .translation
            .x as f64
    }
    pub fn set_x(c: &mut HostCtx, e: gobo::EntityId, x: f64) {
        c.world()
            .get_mut::<Transform>(ent(e.0 as i64))
            .unwrap()
            .translation
            .x = x as f32;
    }
}

fn gobo_app(src: &str, behaviour: Option<&str>) -> App {
    let mut app = base_app();
    app.world_mut()
        .resource_mut::<GoboRuntime>()
        .add_module(WorldApi::module());
    let es = spawn_world(&mut app);
    let r = app.world_mut().gobo_load(src);
    assert!(r.rejected.is_none(), "{}", r.rejected.unwrap_or_default());
    if let Some(b) = behaviour {
        for e in &es {
            app.world_mut().add_behaviour(*e, b, None).unwrap();
        }
    }
    app.update();
    app
}

fn native_app() -> App {
    let mut app = App::new();
    spawn_world(&mut app);
    app.add_systems(Update, |mut q: Query<&mut Transform>| {
        for mut t in &mut q {
            t.translation.x += 2.0 * (1.0 / 60.0);
        }
    });
    app
}
fn native_regen_app() -> App {
    let mut app = App::new();
    spawn_world(&mut app);
    app.add_systems(Update, |mut q: Query<(&mut HpRs, &RegenRs)>| {
        for (mut hp, r) in &mut q {
            hp.cur = hp.max.min(hp.cur + r.per_second * (1.0 / 60.0));
        }
    });
    app
}

// ---- Luau (mlua) --------------------------------------------------------------------------------

fn luau_host(lua: &mlua::Lua) {
    let g = lua.globals();
    let f = |name: &str, f: mlua::Function| g.set(name, f).unwrap();
    f(
        "get_x",
        lua.create_function(|_, e: i64| {
            Ok(world().get::<Transform>(ent(e)).unwrap().translation.x as f64)
        })
        .unwrap(),
    );
    f(
        "set_x",
        lua.create_function(|_, (e, x): (i64, f64)| {
            world().get_mut::<Transform>(ent(e)).unwrap().translation.x = x as f32;
            Ok(())
        })
        .unwrap(),
    );
    f(
        "get_hp",
        lua.create_function(|_, e: i64| {
            let h = world().get::<HpRs>(ent(e)).unwrap();
            Ok((h.cur as f64, h.max as f64))
        })
        .unwrap(),
    );
    f(
        "set_hp",
        lua.create_function(|_, (e, v): (i64, f64)| {
            world().get_mut::<HpRs>(ent(e)).unwrap().cur = v as f32;
            Ok(())
        })
        .unwrap(),
    );
    f(
        "get_regen",
        lua.create_function(|_, e: i64| {
            Ok(world().get::<RegenRs>(ent(e)).unwrap().per_second as f64)
        })
        .unwrap(),
    );
}

const LUAU_SRC: &str = r#"
function move_update(e, speed, dt) set_x(e, get_x(e) + speed * dt) end
function regen_update(e, dt)
  local cur, max = get_hp(e)
  local r = get_regen(e)
  local v = cur + r * dt
  if v > max then v = max end
  set_hp(e, v)
end
"#;

// ---- Rhai ---------------------------------------------------------------------------------------

fn rhai_engine() -> rhai::Engine {
    let mut e = rhai::Engine::new();
    e.register_fn("get_x", |id: i64| {
        world().get::<Transform>(ent(id)).unwrap().translation.x as f64
    });
    e.register_fn("set_x", |id: i64, x: f64| {
        world().get_mut::<Transform>(ent(id)).unwrap().translation.x = x as f32
    });
    e.register_fn("get_cur", |id: i64| {
        world().get::<HpRs>(ent(id)).unwrap().cur as f64
    });
    e.register_fn("get_max", |id: i64| {
        world().get::<HpRs>(ent(id)).unwrap().max as f64
    });
    e.register_fn("set_hp", |id: i64, v: f64| {
        world().get_mut::<HpRs>(ent(id)).unwrap().cur = v as f32
    });
    e.register_fn("get_regen", |id: i64| {
        world().get::<RegenRs>(ent(id)).unwrap().per_second as f64
    });
    e
}
const RHAI_SRC: &str = r#"
fn move_update(e, speed, dt) { set_x(e, get_x(e) + speed * dt); }
fn regen_update(e, dt) {
  let v = get_cur(e) + get_regen(e) * dt;
  let m = get_max(e);
  if v > m { v = m; }
  set_hp(e, v);
}
"#;

// ---- compute benchmarks -------------------------------------------------------------------------

const FIB_GOBO: &str = "fn fib(n: int) -> int { if n < 2 { n } else { fib(n - 1) + fib(n - 2) } }";
const FIB_LUA: &str = "function fib(n) if n < 2 then return n end return fib(n-1) + fib(n-2) end";
const FIB_RHAI: &str = "fn fib(n) { if n < 2 { n } else { fib(n - 1) + fib(n - 2) } }";

const BT_GOBO: &str = r#"
struct Node { left: Node?, right: Node? }
fn bottom_up(depth: int) -> Node {
    if depth > 0 { Node { left: Some(bottom_up(depth - 1)), right: Some(bottom_up(depth - 1)) } }
    else { Node { left: none, right: none } }
}
fn check(t: Node) -> int { if let Some(l) = t.left { 1 + check(l) + check(t.right.unwrap()) } else { 1 } }
fn run(depth: int) -> int {
    var total = 0
    var i = 0
    while i < 20 { total += check(bottom_up(depth)); i += 1 }
    total
}
"#;
const BT_LUA: &str = r#"
local function bottom_up(d) if d > 0 then return {bottom_up(d-1), bottom_up(d-1)} else return {} end end
local function check(t) if t[1] then return 1 + check(t[1]) + check(t[2]) else return 1 end end
function run(depth) local total = 0 for i = 1, 20 do total = total + check(bottom_up(depth)) end return total end
"#;
const BT_RHAI: &str = r#"
fn bottom_up(d) { if d > 0 { [bottom_up(d - 1), bottom_up(d - 1)] } else { [] } }
fn check(t) { if t.len() > 0 { 1 + check(t[0]) + check(t[1]) } else { 1 } }
fn run(depth) { let total = 0; for i in 0..20 { total += check(bottom_up(depth)); } total }
"#;

struct Counter(i64);
struct Api;
#[gobo::module(name = "game", ctx = Counter)]
impl Api {
    pub fn bump(c: &mut Counter, n: i64) -> i64 {
        c.0 += n;
        c.0
    }
}
const HOSTCALL_GOBO: &str =
    "fn run(n: int) -> int { var i = 0\n var s = 0\n while i < n { s = bump(i)\n i += 1 }\n s }";
const HOSTCALL_LUA: &str =
    "function run(n) local s = 0 for i = 0, n - 1 do s = bump(i) end return s end";
const HOSTCALL_RHAI: &str = "fn run(n) { let s = 0; for i in 0..n { s = bump(i); } s }";

fn gobo_call(src: &str, name: &str, arg: i64) -> (Duration, i64) {
    let prog = gobo_core::compile_source(src, &[])
        .unwrap_or_else(|e| panic!("{}", gobo_core::render_diagnostics("g", src, &e)));
    let mut vm = gobo_core::vm::Vm::new(
        std::sync::Arc::new(prog),
        vec![],
        gobo_core::vm::Limits::default(),
    )
    .unwrap();
    vm.set_dispatch(gobo_core::vm::Dispatch::Threaded);
    let id = vm.program().func_index(name).unwrap();
    let mut ret = [0u64; 1];
    let t = Instant::now();
    unsafe {
        vm.call(std::ptr::null_mut(), id, &[arg as u64], &mut ret)
            .unwrap()
    };
    (t.elapsed(), ret[0] as i64)
}

/// A Luau state with native code generation on or off (with the `luau-jit` feature it is on by
/// default, and the L2 numbers were taken without the feature: interpreter only).
fn luau(jit: bool) -> mlua::Lua {
    let lua = mlua::Lua::new();
    lua.enable_jit(jit);
    lua
}

fn compute() {
    header(
        "Compute (one run, ms; lower is better)",
        "Gobo | Luau interpreter | Luau native | Rhai | Gobo/Luau interp. | Gobo/Luau native | Gobo/Rhai",
    );
    let line = |name: &str, g: Duration, li: Duration, ln: Duration, r: Duration| {
        println!(
            "| {name} | {:.1} | {:.1} | {:.1} | {:.1} | {:.2}x | {:.2}x | {:.2}x |",
            ms(g),
            ms(li),
            ms(ln),
            ms(r),
            g.as_secs_f64() / li.as_secs_f64(),
            g.as_secs_f64() / ln.as_secs_f64(),
            g.as_secs_f64() / r.as_secs_f64()
        );
    };
    let lua_run = |jit: bool, src: &str, name: &str, arg: i64| -> (Duration, i64) {
        let lua = luau(jit);
        lua.load(src).exec().unwrap();
        let f: mlua::Function = lua.globals().get(name).unwrap();
        let t = Instant::now();
        let r: i64 = f.call(arg).unwrap();
        (t.elapsed(), r)
    };
    // fib(30)
    let (g, gr) = gobo_call(FIB_GOBO, "fib", 30);
    let (li, lr) = lua_run(false, FIB_LUA, "fib", 30);
    let (ln, lr2) = lua_run(true, FIB_LUA, "fib", 30);
    let eng = rhai::Engine::new();
    let ast = eng.compile(FIB_RHAI).unwrap();
    let t = Instant::now();
    let rr: i64 = eng
        .call_fn(&mut rhai::Scope::new(), &ast, "fib", (30i64,))
        .unwrap();
    let r = t.elapsed();
    assert!(gr == lr && lr == lr2 && lr == rr && gr == 832040);
    line("fib(30)", g, li, ln, r);
    // binary-trees depth 12, 20 trees
    let (g, gr) = gobo_call(BT_GOBO, "run", 12);
    let (li, lr) = lua_run(false, BT_LUA, "run", 12);
    let (ln, lr2) = lua_run(true, BT_LUA, "run", 12);
    let ast = eng.compile(BT_RHAI).unwrap();
    let t = Instant::now();
    let rr: i64 = eng
        .call_fn(&mut rhai::Scope::new(), &ast, "run", (12i64,))
        .unwrap();
    let r = t.elapsed();
    assert!(gr == lr && lr == lr2 && lr == rr, "{gr} {lr} {rr}");
    line("binary-trees (depth 12, 20 trees)", g, li, ln, r);
    // host-call heavy: 1M calls of a host function
    let n = 1_000_000i64;
    let engine = gobo::Engine::<Counter>::new().module(Api::module());
    let mut rt = engine.load(HOSTCALL_GOBO).unwrap();
    let id = rt.vm().program().func_index("run").unwrap();
    let mut c = Counter(0);
    let t = Instant::now();
    let mut ret = [0u64; 1];
    unsafe {
        rt.vm_mut()
            .call(&mut c as *mut Counter as *mut (), id, &[n as u64], &mut ret)
            .unwrap()
    };
    let g = t.elapsed();
    let host_lua = |jit: bool| -> Duration {
        let lua = luau(jit);
        let acc = std::rc::Rc::new(Cell::new(0i64));
        let a2 = acc.clone();
        lua.globals()
            .set(
                "bump",
                lua.create_function(move |_, n: i64| {
                    a2.set(a2.get() + n);
                    Ok(a2.get())
                })
                .unwrap(),
            )
            .unwrap();
        lua.load(HOSTCALL_LUA).exec().unwrap();
        let f: mlua::Function = lua.globals().get("run").unwrap();
        let t = Instant::now();
        let _: i64 = f.call(n).unwrap();
        t.elapsed()
    };
    let (li, ln) = (host_lua(false), host_lua(true));
    let mut eng = rhai::Engine::new();
    let acc = std::rc::Rc::new(Cell::new(0i64));
    let a2 = acc.clone();
    eng.register_fn("bump", move |n: i64| {
        a2.set(a2.get() + n);
        a2.get()
    });
    let ast = eng.compile(HOSTCALL_RHAI).unwrap();
    let t = Instant::now();
    let _: i64 = eng
        .call_fn(&mut rhai::Scope::new(), &ast, "run", (n,))
        .unwrap();
    let r = t.elapsed();
    line("1M host calls", g, li, ln, r);
}

// ---- frames -------------------------------------------------------------------------------------

fn frames() {
    header(
        "10,000 entities, per frame (ms)",
        "median | p99 | ns / entity",
    );
    let mut app = native_app();
    row(
        "native Rust system (`Query<&mut Transform>`)",
        &measure(30, 300, || app.update()),
        N,
    );
    let mut app = gobo_app(GOBO_PURE, Some("Ticker"));
    row(
        "Gobo behaviours, no world access (VM only)",
        &measure(30, 300, || app.update()),
        N,
    );
    let mut app = gobo_app(GOBO_MOVE, Some("Mover"));
    row(
        "**Gobo behaviours moving a Transform** (B1)",
        &measure(30, 300, || app.update()),
        N,
    );
    let mut app = gobo_app(GOBO_HOSTCALLS, Some("HostMover"));
    row(
        "Gobo behaviours with per-entity host calls (2 each; the L0 spike's design)",
        &measure(30, 300, || app.update()),
        N,
    );
    let mut app = gobo_app(GOBO_MOVE_SYSTEM, None);
    row(
        "Gobo system, bulk query `query<mut Transform>`",
        &measure(30, 300, || app.update()),
        N,
    );

    let mut app = base_app();
    let es: Vec<i64> = spawn_world(&mut app)
        .iter()
        .map(|e| e.to_bits() as i64)
        .collect();
    let lua = luau(false);
    luau_host(&lua);
    lua.load(LUAU_SRC).exec().unwrap();
    let f: mlua::Function = lua.globals().get("move_update").unwrap();
    let w = app.world_mut() as *mut World;
    row(
        "Luau (interpreter), one call per behaviour (2 host calls each)",
        &measure(30, 300, || {
            WORLD.with(|c| c.set(w));
            for &e in &es {
                f.call::<()>((e, 2.0f64, 1.0f64 / 60.0)).unwrap();
            }
        }),
        N,
    );
    let eng = rhai_engine();
    let ast = eng.compile(RHAI_SRC).unwrap();
    let mut scope = rhai::Scope::new();
    row(
        "Rhai, one call per behaviour (2 host calls each)",
        &measure(10, 60, || {
            WORLD.with(|c| c.set(w));
            for &e in &es {
                eng.call_fn::<()>(&mut scope, &ast, "move_update", (e, 2.0f64, 1.0f64 / 60.0))
                    .unwrap();
            }
        }),
        N,
    );

    header(
        "Query-heavy: regenerate Hp from Regen on 10,000 entities (ms)",
        "median | p99 | ns / entity",
    );
    let mut app = native_regen_app();
    row(
        "native Rust system (`Query<(&mut Hp, &Regen)>`)",
        &measure(30, 300, || app.update()),
        N,
    );
    let mut app = gobo_app(GOBO_REGEN, None);
    row(
        "**Gobo system, bulk query** (2 host calls per query)",
        &measure(30, 300, || app.update()),
        N,
    );
    let f: mlua::Function = lua.globals().get("regen_update").unwrap();
    row(
        "Luau (interpreter), per entity (3 host calls each)",
        &measure(30, 300, || {
            WORLD.with(|c| c.set(w));
            for &e in &es {
                f.call::<()>((e, 1.0f64 / 60.0)).unwrap();
            }
        }),
        N,
    );
    row(
        "Rhai, per entity (4 host calls each)",
        &measure(10, 60, || {
            WORLD.with(|c| c.set(w));
            for &e in &es {
                eng.call_fn::<()>(&mut scope, &ast, "regen_update", (e, 1.0f64 / 60.0))
                    .unwrap();
            }
        }),
        N,
    );
}

// ---- derive against reflection, cold and scattered --------------------------------------------------

#[derive(Component, GoboData, Default, Clone)]
#[gobo(component, name = "HpD")]
struct HpDerive {
    cur: f32,
    max: f32,
    regen: f32,
}
#[derive(Component, Reflect, Default, Clone)]
#[reflect(Component, Default)]
struct HpReflect {
    cur: f32,
    max: f32,
    regen: f32,
}
#[derive(Component)]
struct M0;
#[derive(Component)]
struct M1;
#[derive(Component)]
struct M2;
#[derive(Component)]
struct M3;

fn reflection() {
    header(
        "The reflection bridge: 10,000 entities in 16 archetypes, spawned in shuffled order (ms per frame)",
        "median | p99 | ns / entity",
    );
    for (label, scattered) in [
        ("sequential, one archetype", false),
        ("scattered, 16 archetypes", true),
    ] {
        for reflect in [false, true] {
            let mut app = App::new();
            app.add_plugins(GoboPlugin);
            app.register_gobo_component::<HpDerive>();
            app.register_gobo_reflected::<HpReflect>();
            app.world_mut().resource_mut::<GoboRuntime>().dt_override = Some(1.0 / 60.0);
            let mut order: Vec<usize> = (0..N).collect();
            if scattered {
                let mut x = 0x2545_F491_4F6C_DD1Du64;
                for i in (1..order.len()).rev() {
                    x ^= x << 13;
                    x ^= x >> 7;
                    x ^= x << 17;
                    order.swap(i, (x % (i as u64 + 1)) as usize);
                }
            }
            for &i in &order {
                let mut e = app.world_mut().spawn_empty();
                if reflect {
                    e.insert(HpReflect {
                        cur: 1.0,
                        max: 100.0,
                        regen: 2.0,
                    });
                } else {
                    e.insert(HpDerive {
                        cur: 1.0,
                        max: 100.0,
                        regen: 2.0,
                    });
                }
                if scattered {
                    if i & 1 != 0 {
                        e.insert(M0);
                    }
                    if i & 2 != 0 {
                        e.insert(M1);
                    }
                    if i & 4 != 0 {
                        e.insert(M2);
                    }
                    if i & 8 != 0 {
                        e.insert(M3);
                    }
                }
            }
            let ty = if reflect { "HpReflect" } else { "HpD" };
            let src = format!(
                "system s(dt: float) {{ for var h in query<mut {ty}>() {{ h.cur = min(h.max, h.cur + h.regen * dt) }} }}"
            );
            let r = app.world_mut().gobo_load(&src);
            assert!(r.rejected.is_none(), "{:?}", r.rejected);
            row(
                &format!(
                    "{} codec, {label}",
                    if reflect { "reflection" } else { "derive" }
                ),
                &measure(20, 200, || app.update()),
                N,
            );
        }
    }
}

// ---- hot reload -----------------------------------------------------------------------------------

fn project(types: usize, extra_field: bool) -> String {
    let mut s = String::new();
    for t in 0..types {
        s.push_str(&format!(
            "behaviour B{t} {{\n    export speed: float = {}.0\n    export limit: int = {}\n    var phase: float = 0.0\n    var hits: int = 0\n{}",
            1 + t % 5, 10 + t,
            if extra_field { "    var added: float = 1.5\n" } else { "" }
        ));
        s.push_str(&format!(
            "    on update(dt: float) {{\n        phase += dt * speed\n        if phase > 1.0 {{\n            phase -= 1.0\n            hits += 1\n            if hits > limit {{ hits = 0 }}\n        }}\n    }}\n    fn helper{t}(self, a: float) -> float {{\n        let b = a * speed\n        if b > 3.0 {{ b - 3.0 }} else {{ b + {t}.0 }}\n    }}\n}}\n"
        ));
    }
    s
}

fn reload() {
    header("Hot reload (ms)", "time | what is kept");
    // 60 types is 1,080 lines; 280 types is B3's 5,000 lines
    for types in [60usize, 280] {
        reload_of(types);
    }
}

fn reload_of(types: usize) {
    let (v1, v2) = (project(types, false), project(types, true));
    let lines = v1.lines().count();
    let mut app = base_app();
    let r = app.world_mut().gobo_load(&v1);
    assert!(r.rejected.is_none(), "{:?}", r.rejected);
    for i in 0..1000 {
        let e = app.world_mut().spawn_empty().id();
        app.world_mut()
            .add_behaviour(e, &format!("B{}", i % types), None)
            .unwrap();
    }
    app.update();
    let mut times = Vec::new();
    for k in 0..7 {
        let src = if k % 2 == 0 { &v2 } else { &v1 };
        let r = app.world_mut().gobo_load(src);
        assert!(r.rejected.is_none());
        times.push(r.ms);
    }
    times.sort_by(f64::total_cmp);
    println!(
        "| Gobo: compile, verify and migrate {lines} lines, {types} behaviour types, 1,000 live instances | {:.1} | every `var`, every export; new fields get defaults; typed report |",
        times[times.len() / 2]
    );
    let lua = mlua::Lua::new();
    let lsrc = (0..types)
        .map(|t| format!("function update{t}(e, speed, limit, dt)\n  local phase = 0\n  phase = phase + dt * speed\n  if phase > 1.0 then phase = phase - 1.0 end\n  return phase\nend\nfunction helper{t}(a, speed) local b = a * speed if b > 3.0 then return b - 3.0 else return b + {t} end end\n"))
        .collect::<String>();
    let lstat = measure(3, 31, || lua.load(&lsrc).exec().unwrap());
    println!(
        "| Luau: `load` + run the chunk ({} lines, no instance state) | {:.1} | nothing: the host must save and restore state itself |",
        lsrc.lines().count(),
        ms(lstat.median)
    );
    let eng = rhai::Engine::new();
    let rsrc = (0..types)
        .map(|t| format!("fn update{t}(e, speed, limit, dt) {{\n  let phase = 0.0;\n  phase += dt * speed;\n  if phase > 1.0 {{ phase -= 1.0; }}\n  phase\n}}\nfn helper{t}(a, speed) {{ let b = a * speed; if b > 3.0 {{ b - 3.0 }} else {{ b + {t}.0 }} }}\n"))
        .collect::<String>();
    let rstat = measure(3, 31, || {
        eng.compile(&rsrc).unwrap();
    });
    println!(
        "| Rhai: `compile` ({} lines, no instance state) | {:.1} | nothing: the host must save and restore state itself |",
        rsrc.lines().count(),
        ms(rstat.median)
    );
}

// ---- what each language says at load -------------------------------------------------------------

fn ergonomics() {
    println!("\n### Errors at load (a script with `let n: int = \"no\"` and a misspelled field)\n");
    let gobo_src = "use ecs::{@behaviour, @on}\n\n@behaviour\nstruct B { var hp: int = 0 }\n\nimpl B {\n @on(update) fn update(var self, dt: float) { let n: int = \"no\"\n hpp += 1 }\n}";
    let mut app = base_app();
    let r = app.world_mut().gobo_load(gobo_src);
    let n_errors = r
        .rejected
        .as_deref()
        .map_or(0, |m| m.matches("error[").count());
    println!(
        "- **Gobo**: the load is refused with {n_errors} errors, each with a line, a column and a help text; the old version keeps running."
    );
    println!(
        "```\n{}\n```",
        r.rejected
            .unwrap_or_default()
            .lines()
            .take(9)
            .collect::<Vec<_>>()
            .join("\n")
    );
    let lua = mlua::Lua::new();
    let ok = lua
        .load("function update(self, dt) local n = 'no' + 1\n self.hpp = self.hpp + 1 end")
        .exec()
        .is_ok();
    let f: mlua::Function = lua.globals().get("update").unwrap();
    let err = f
        .call::<()>((lua.create_table().unwrap(), 0.1f64))
        .unwrap_err()
        .to_string();
    println!(
        "- **Luau** (`mlua`): the chunk loads ({ok}); the error appears only when the function runs: `{}`",
        err.lines().next().unwrap_or("")
    );
    let eng = rhai::Engine::new();
    let ast = eng.compile("fn update(s, dt) { let n = \"no\" + 1; s.hpp += 1; }");
    let run = eng.call_fn::<()>(
        &mut rhai::Scope::new(),
        &ast.clone().unwrap(),
        "update",
        (rhai::Map::new(), 0.1f64),
    );
    println!(
        "- **Rhai**: the script compiles ({}); the error appears only when the function runs: `{}`",
        ast.is_ok(),
        run.unwrap_err().to_string().lines().next().unwrap_or("")
    );
    println!("\n### Details-panel introspection without running code\n");
    let mut app = base_app();
    app.world_mut().gobo_load("use ecs::@behaviour\nuse editor::{@group, @range, @unit}\n\n@behaviour\nstruct Door {\n  export @group(\"Motion\") @range(0, 180) @unit(\"deg\") @tooltip(\"How far the leaf swings\") open_angle: float = 90.0\n  export locked: bool = false\n  var openness: float = 0.0\n}");
    let t = app
        .world()
        .resource::<GoboRuntime>()
        .table()
        .unwrap()
        .to_ron();
    let door = t.split("Behaviour(").nth(1).unwrap_or("");
    println!(
        "- **Gobo**: the compiler's type table lists every field with type, default, range, unit, group and tooltip, and which are exports:\n```\n{}\n```",
        door.lines().take(12).collect::<Vec<_>>().join("\n")
    );
    println!(
        "- **Luau / Rhai**: no declared fields exist to read; an editor would need attribute comments parsed by hand, or to run the script and inspect a table."
    );
}

// ---- Luau native code generation and a bulk integration (bead .51) -----------------------------

const LUAU_BULK: &str = r#"
function move_bulk(buf, n, speed, dt)
  local step = speed * dt
  for i = 0, n - 1 do
    local o = i * 4
    buffer.writef32(buf, o, buffer.readf32(buf, o) + step)
  end
end
function regen_bulk(buf, n, dt)
  for i = 0, n - 1 do
    local o = i * 12
    local v = buffer.readf32(buf, o) + buffer.readf32(buf, o + 8) * dt
    local mx = buffer.readf32(buf, o + 4)
    if v > mx then v = mx end
    buffer.writef32(buf, o, v)
  end
end
"#;

fn luau_columns() {
    header(
        "Luau with native code generation and with a bulk integration (10,000 entities, per frame)",
        "median | p99 | ns / entity",
    );
    let mut app = base_app();
    let es: Vec<i64> = spawn_world(&mut app)
        .iter()
        .map(|e| e.to_bits() as i64)
        .collect();
    // is native code generation really on? a numeric function tells at once
    for jit in [false, true] {
        let lua = mlua::Lua::new();
        // with the `luau-jit` feature code generation is on by default: set it either way
        lua.enable_jit(jit);
        lua.load(FIB_LUA).exec().unwrap();
        let fib: mlua::Function = lua.globals().get("fib").unwrap();
        let t = Instant::now();
        let r: i64 = fib.call(30).unwrap();
        println!(
            "<!-- Luau fib(30) = {r}, {} : {:.1} ms -->",
            if jit { "native" } else { "interpreter" },
            ms(t.elapsed())
        );
    }
    let w = app.world_mut() as *mut World;
    let mut move_q = app.world_mut().query::<&mut Transform>();
    let mut regen_q = app.world_mut().query::<(&mut HpRs, &RegenRs)>();
    for jit in [false, true] {
        let lua = mlua::Lua::new();
        // with the `luau-jit` feature code generation is on by default: set it either way
        lua.enable_jit(jit);
        luau_host(&lua);
        lua.load(LUAU_SRC).exec().unwrap();
        lua.load(LUAU_BULK).exec().unwrap();
        let kind = if jit { "native" } else { "interpreter" };
        let f: mlua::Function = lua.globals().get("move_update").unwrap();
        row(
            &format!("Luau {kind}, per entity: move (2 host calls each)"),
            &measure(30, 300, || {
                WORLD.with(|c| c.set(w));
                for &e in &es {
                    f.call::<()>((e, 2.0f64, 1.0f64 / 60.0)).unwrap();
                }
            }),
            N,
        );
        let f: mlua::Function = lua.globals().get("move_bulk").unwrap();
        row(
            &format!("**Luau {kind}, bulk rows: move** (one call, a `buffer` of x)"),
            &measure(30, 300, || {
                // SAFETY: the world outlives the closure
                let world = unsafe { &mut *w };
                let mut bytes = Vec::with_capacity(N * 4);
                for t in move_q.iter_mut(world) {
                    bytes.extend_from_slice(&t.translation.x.to_ne_bytes());
                }
                let buf = lua.create_buffer(&bytes).unwrap();
                f.call::<()>((buf.clone(), N as i64, 2.0f64, 1.0f64 / 60.0))
                    .unwrap();
                let out = buf.to_vec();
                let (rows, _) = out.as_chunks::<4>();
                for (mut t, c) in move_q.iter_mut(world).zip(rows) {
                    t.translation.x = f32::from_ne_bytes(*c);
                }
            }),
            N,
        );
        let f: mlua::Function = lua.globals().get("regen_update").unwrap();
        row(
            &format!("Luau {kind}, per entity: regenerate (3 host calls each)"),
            &measure(30, 300, || {
                WORLD.with(|c| c.set(w));
                for &e in &es {
                    f.call::<()>((e, 1.0f64 / 60.0)).unwrap();
                }
            }),
            N,
        );
        let f: mlua::Function = lua.globals().get("regen_bulk").unwrap();
        row(
            &format!("**Luau {kind}, bulk rows: regenerate** (a `buffer` of cur, max, rate)"),
            &measure(30, 300, || {
                // SAFETY: as above
                let world = unsafe { &mut *w };
                let mut bytes = Vec::with_capacity(N * 12);
                for (hp, r) in regen_q.iter_mut(world) {
                    bytes.extend_from_slice(&hp.cur.to_ne_bytes());
                    bytes.extend_from_slice(&hp.max.to_ne_bytes());
                    bytes.extend_from_slice(&r.per_second.to_ne_bytes());
                }
                let buf = lua.create_buffer(&bytes).unwrap();
                f.call::<()>((buf.clone(), N as i64, 1.0f64 / 60.0))
                    .unwrap();
                let out = buf.to_vec();
                let (rows, _) = out.as_chunks::<12>();
                for ((mut hp, _), c) in regen_q.iter_mut(world).zip(rows) {
                    hp.cur = f32::from_ne_bytes([c[0], c[1], c[2], c[3]]);
                }
            }),
            N,
        );
    }
}

// ---- B2: coroutines -----------------------------------------------------------------------------

const B2_HOPPER: &str = r#"
use ecs::{@behaviour, @on}
use time::next_frame
use time::next_frame
@behaviour
struct Hopper { var n: int = 0 }

impl Hopper {
    @on(run) coro run(var self) { loop { next_frame(); self.n += 1 } }
}
"#;
const B2_SLEEPER: &str = r#"
use ecs::{@behaviour, @on}
use time::wait
@behaviour
struct Sleeper { var n: int = 0 }

impl Sleeper {
    @on(run) coro run(var self) { loop { wait(0.3); self.n += 1 } }
}
"#;
/// Seven tasks per actor: the root, a race of (an all of (a race of two waits, a wait), a wait).
const B2_ACTOR: &str = r#"
use ecs::{@behaviour, @on}
use time::wait
@behaviour
struct Actor { var n: int = 0
}

impl Actor {
    @on(run) coro run(var self) {
        loop {
            race {
                all {
                    { race { wait(0.4); wait(0.9) } }
                    { wait(0.3) }
                }
                wait(5.0)
            }
            self.n += 1
        }
    }
}
"#;

/// Spawn `count` instances of `b` in batches over frames (so their waits are out of phase), run
/// until steady state and measure `frames` frames.
fn b2_app(src: &str, b: &str, count: usize, batch: usize) -> App {
    let mut app = base_app();
    let r = app.world_mut().gobo_load(src);
    assert!(r.rejected.is_none(), "{:?}", r.rejected);
    let mut left = count;
    while left > 0 {
        let n = batch.min(left);
        for _ in 0..n {
            let e = app.world_mut().spawn_empty().id();
            app.world_mut().add_behaviour(e, b, None).unwrap();
        }
        left -= n;
        app.update();
    }
    for _ in 0..120 {
        app.update();
    }
    app
}

fn coroutines() {
    header(
        "B2: coroutine-heavy scenes, in a Bevy world, 60 fps (ms per frame)",
        "median | p99 | tasks | resumes / frame | ns / resume | bytes / task",
    );
    let line = |name: &str, s: &Stat, tasks: usize, bytes: usize, per_frame: f64| {
        println!(
            "| {name} | {:.3} | {:.3} | {tasks} | {per_frame:.0} | {:.0} | {} |",
            ms(s.median),
            ms(s.p99),
            s.median.as_secs_f64() * 1e9 / per_frame.max(1.0),
            bytes.checked_div(tasks).unwrap_or(0)
        );
    };
    // 1. every task due every frame: the resume cost
    let mut app = b2_app(B2_HOPPER, "Hopper", 2_000, 2_000);
    let (tasks, bytes) = app.world().resource::<GoboRuntime>().task_stats();
    let r0 = app.world().resource::<GoboRuntime>().tasks_resumed();
    let s = measure(30, 300, || app.update());
    let per = (app.world().resource::<GoboRuntime>().tasks_resumed() - r0) as f64 / 330.0;
    line(
        "2,000 tasks, all resumed every frame (`yield_frame`)",
        &s,
        tasks,
        bytes,
        per,
    );
    // 2. 5,000 tasks, each resuming a few times a second
    let mut app = b2_app(B2_SLEEPER, "Sleeper", 5_000, 100);
    let (tasks, bytes) = app.world().resource::<GoboRuntime>().task_stats();
    let r0 = app.world().resource::<GoboRuntime>().tasks_resumed();
    let s = measure(30, 300, || app.update());
    let per = (app.world().resource::<GoboRuntime>().tasks_resumed() - r0) as f64 / 330.0;
    line(
        "5,000 tasks, `wait(0.3)` loops, out of phase",
        &s,
        tasks,
        bytes,
        per,
    );
    // 3. nesting three deep: 1,000 actors of seven tasks each
    let mut app = b2_app(B2_ACTOR, "Actor", 1_000, 50);
    let (tasks, bytes) = app.world().resource::<GoboRuntime>().task_stats();
    let r0 = app.world().resource::<GoboRuntime>().tasks_resumed();
    let s = measure(30, 300, || app.update());
    let per = (app.world().resource::<GoboRuntime>().tasks_resumed() - r0) as f64 / 330.0;
    line(
        "1,000 actors: `race { all { race { .. } .. } .. }`",
        &s,
        tasks,
        bytes,
        per,
    );

    // the VM alone: resume cost without the world, tasks that yield every frame
    use gobo_core::vm::{Dispatch, HostFn, Limits, ScriptError, TaskHost, Vm};
    struct NoInstance;
    impl TaskHost for NoInstance {
        fn enter(&mut self, _: u64) -> Option<(*mut u64, usize)> {
            Some((std::ptr::null_mut(), 0))
        }
        fn leave(&mut self, _: u64, _: bool) {}
        fn trapped(&mut self, _: u64, _: ScriptError) {}
    }
    println!();
    println!("| the VM alone (no world, no instance) | median (ms) | tasks | ns / resume |");
    println!("|---|---:|---:|---:|");
    for (what, src, count) in [
        (
            "2,000 tasks yielding every frame",
            "use time::next_frame\n\ncoro fn t() { var n = 0\n loop { next_frame()\n n += 1 } }",
            2_000usize,
        ),
        (
            "5,000 tasks yielding every frame",
            "use time::next_frame\n\ncoro fn t() { var n = 0\n loop { next_frame()\n n += 1 } }",
            5_000,
        ),
    ] {
        let prog = gobo_core::compile_source(src, &[]).unwrap();
        let mut vm = Vm::new(
            std::sync::Arc::new(prog),
            Vec::<HostFn>::new(),
            Limits::default(),
        )
        .unwrap();
        vm.set_dispatch(Dispatch::Threaded);
        let f = vm.program().func_index("t").unwrap();
        for _ in 0..count {
            vm.spawn_task(f, 1).unwrap();
        }
        let mut host = NoInstance;
        let mut step = || {
            vm.begin_task_frame(1.0 / 60.0);
            // SAFETY: no host function runs
            unsafe { vm.run_tasks(std::ptr::null_mut(), &mut host) };
        };
        let s = measure(30, 300, &mut step);
        println!(
            "| {what} | {:.3} | {count} | {:.0} |",
            ms(s.median),
            s.median.as_secs_f64() * 1e9 / count as f64
        );
    }

    // Luau's own coroutines, scheduled by the host: the natural design (`coroutine.yield(secs)`)
    println!();
    println!(
        "| Luau coroutines (host scheduler) | median (ms) | p99 (ms) | tasks | ns / resume | bytes / task |"
    );
    println!("|---|---:|---:|---:|---:|---:|");
    for (what, secs, count, resumes_per_frame) in [
        (
            "2,000 coroutines yielding every frame",
            0.0f64,
            2_000usize,
            2_000.0,
        ),
        (
            "5,000 coroutines, wait 0.3 s, out of phase",
            0.3,
            5_000,
            5_000.0 / (0.3 * 60.0),
        ),
    ] {
        let lua = mlua::Lua::new();
        lua.load(
            "function body(secs) local n = 0 while true do coroutine.yield(secs) n = n + 1 end end",
        )
        .exec()
        .unwrap();
        let body: mlua::Function = lua.globals().get("body").unwrap();
        let before = lua.used_memory();
        let mut threads: Vec<(mlua::Thread, f64)> = (0..count)
            .map(|i| {
                // out of phase: start at different times
                (
                    lua.create_thread(body.clone()).unwrap(),
                    (i % 18) as f64 / 60.0,
                )
            })
            .collect();
        let mut now = 0.0f64;
        let mut frame = || {
            now += 1.0 / 60.0;
            for (t, wake) in threads.iter_mut() {
                if *wake <= now {
                    let s: f64 = t.resume(secs).unwrap_or(0.0);
                    *wake = now + s;
                }
            }
        };
        for _ in 0..120 {
            frame();
        }
        let bytes = (lua.used_memory() - before) / count;
        let s = measure(30, 300, &mut frame);
        println!(
            "| {what} | {:.3} | {:.3} | {count} | {:.0} | {bytes} |",
            ms(s.median),
            ms(s.p99),
            s.median.as_secs_f64() * 1e9 / resumes_per_frame
        );
    }
    println!(
        "\nOne task record is {} bytes (before its saved registers and frames); the pool scans every live task each frame to find the due ones.",
        gobo_core::vm::TaskPool::record_bytes()
    );
}

/// `gobo-gate spin <b1|query>`: run one scenario for a while, for a sampling profiler.
fn spin(which: &str) {
    let mut app = match which {
        "query" => gobo_app(GOBO_REGEN, None),
        _ => gobo_app(GOBO_MOVE, Some("Mover")),
    };
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(12) {
        app.update();
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("spin") {
        spin(args.get(2).map_or("b1", String::as_str));
        return;
    }
    let only = args.get(1).map(String::as_str);
    println!("# Gobo L3 gate: raw output\n");
    println!(
        "Machine: {} logical cores; release build, thin LTO. N = {N} entities.",
        std::thread::available_parallelism().map_or(0, |n| n.get())
    );
    match only {
        Some("luau") => return luau_columns(),
        Some("b2") => return coroutines(),
        Some("reload") => return reload(),
        _ => {}
    }
    compute();
    frames();
    luau_columns();
    coroutines();
    reflection();
    reload();
    ergonomics();
}
