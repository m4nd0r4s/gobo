//! L2: behaviours, components, systems and queries desugar into the language the checker has.
use gobo_core::compile_with_interface;
use gobo_core::ecs::{HookKind, QItemKind};
use gobo_core::vm::{Limits, Vm};
use std::sync::Arc;

const IFACE: &str = "\
@component struct Transform { translation: Vec3, rotation: Quat, scale: Vec3 }
";

const DOOR: &str = r#"use math
use ecs::{query, removed, @component, @event, @system, @behaviour, @on}
use ecs::Entity
use math::{Quat, Vec3}
use editor::@range
@component struct Health { max: float = 100.0, current: float = 100.0 }
@component struct Regen { per_second: float = 2.0 }
@component struct Dead { }
@event struct Interacted { by: Entity }
@event struct Damaged { amount: float }

/// A hinged door.
@behaviour(requires: [Transform], after: [Mover])
struct Door {
    export @range(0, 180) open_angle: float = 90.0
    export locked: bool = false
    var openness: float = 0.0
    var target: float = 0.0
}

impl Door {
    @on(update) fn update(var self, dt: float) {
        self.openness = math::approach(self.openness, self.target, 2.0 * dt)
        self.transform.rotation = Quat { x: 0.0, y: self.openness * self.open_angle, z: 0.0, w: 1.0 }
    }

    @on(event) fn event(var self, e: Interacted) {
        if self.locked { return }
        self.target = if self.target == 0.0 { 1.0 } else { 0.0 }
    }

    @on(start) fn start(var self) { self.openness = 0.25 }
}

@behaviour(requires: [Transform])
struct Mover {
    export speed: float = 2.0
}

impl Mover {
    @on(update) fn update(var self, dt: float) {
        self.transform.translation = self.transform.translation + Vec3::new(self.speed * dt, 0.0, 0.0)
    }
}

@system(Update) fn regenerate(dt: float) {
    for (health, regen) in query<mut Health, Regen>(without: Dead) {
        health.current = math::min(health.max, health.current + regen.per_second * dt)
    }
}


@system(Update, after: [regenerate]) fn reap() {
    for (e, health) in query<Entity, Health>(without: Dead, changed: Health) {
        if health.current <= 0.0 { let gone = e }
    }
    for e in removed<Dead>() { let back = e }
}
"#;

fn compile(src: &str) -> Result<gobo_core::bytecode::Program, Vec<(String, String)>> {
    compile_with_interface(src, IFACE, &[]).map_err(|d| {
        d.into_iter()
            .map(|d| (d.code.to_string(), d.message))
            .collect()
    })
}

fn errors(src: &str) -> Vec<(String, String)> {
    match compile(src) {
        Ok(_) => panic!("expected errors"),
        Err(e) => e,
    }
}

fn has_error(src: &str, code: &str, needle: &str) {
    let es = errors(src);
    assert!(
        es.iter().any(|(c, m)| c == code && m.contains(needle)),
        "wanted {code} containing `{needle}`, got {es:?}"
    );
}

#[test]
fn the_table_describes_behaviours_hooks_systems_and_queries() {
    let prog = compile(DOOR).unwrap_or_else(|e| panic!("{e:?}"));
    let ecs = &prog.ecs;
    let door = ecs.behaviour("Door").unwrap();
    assert_eq!(door.requires, ["Transform"]);
    assert_eq!(door.after, ["Mover"]);
    let kinds: Vec<_> = door.hooks.iter().map(|h| h.kind).collect();
    assert_eq!(
        kinds,
        [HookKind::Update, HookKind::Event, HookKind::Start],
        "hooks in source order"
    );
    let ev = &door.hooks[1];
    assert_eq!(ev.ty.as_deref(), Some("Interacted"));
    assert_eq!(ev.func, "Door::on_event$Interacted");
    assert!(prog.func_index(&ev.func).is_some(), "the hook is compiled");
    assert_eq!(ecs.systems.len(), 2);
    assert_eq!(ecs.systems[0].name, "regenerate");
    assert!(ecs.systems[0].dt && !ecs.systems[1].dt);
    assert_eq!(ecs.systems[1].after, ["regenerate"]);
    let q = &ecs.queries[0];
    assert_eq!(q.items.len(), 2);
    assert!(q.items[0].mutable && !q.items[1].mutable);
    assert_eq!(q.items[0].kind, QItemKind::Component("Health".into()));
    assert_eq!(
        q.filters,
        [("without".to_string(), vec!["Dead".to_string()])]
    );
    assert_eq!(ecs.queries[1].items[0].kind, QItemKind::Entity);
    assert_eq!(ecs.removed.len(), 1);
    // the row of a query is a flat struct of its items
    let row = prog.structs.iter().find(|s| s.name == q.row).unwrap();
    assert!(!row.heap);
    assert_eq!(row.fields.len(), 2);
}

#[test]
fn a_behaviour_hook_runs_in_bulk_on_a_flat_instance() {
    let src = r#"
use ecs::{@behaviour, @on}
@behaviour
struct Counter {
    export step: int = 2
    var n: int = 0
    var ticks: int = 0
}

impl Counter {
    @on(update) fn update(var self, dt: float) {
        self.n += self.step
        self.ticks += 1
        if self.n > 5 { self.n = 0 }
    }
}
"#;
    let prog = compile(src).unwrap_or_else(|e| panic!("{e:?}"));
    let sid = prog
        .structs
        .iter()
        .position(|s| s.name == "Counter")
        .unwrap();
    let info = prog.structs[sid].clone();
    let off = |n: &str| info.fields.iter().find(|f| f.name == n).unwrap().offset as usize;
    let stride = info.width as usize;
    assert_eq!(stride, 4, "entity, step, n, ticks");
    let f = prog.func_index("Counter::on_update").unwrap();
    let mut vm = Vm::new(Arc::new(prog), vec![], Limits::default()).unwrap();
    let mut data = vec![0u64; stride * 3];
    for (i, inst) in data.chunks_mut(stride).enumerate() {
        inst[off("step")] = (i as i64 + 1) as u64;
    }
    for _ in 0..4 {
        unsafe {
            vm.call_batch(
                std::ptr::null_mut(),
                f,
                &mut data,
                stride,
                &[(1.0f64 / 60.0).to_bits()],
            )
            .unwrap();
        }
    }
    let n: Vec<i64> = data.chunks(stride).map(|c| c[off("n")] as i64).collect();
    // step 1: 1,2,3,4; step 2: 2,4,6->0,2; step 3: 3,6->0,3,0
    assert_eq!(n, [4, 2, 0]);
    assert!(data.chunks(stride).all(|c| c[off("ticks")] == 4));
}

#[test]
fn self_entity_pos_needs_transform_and_says_how_to_fix_it() {
    let src = "use ecs::{@behaviour, @on}\nuse math::Vec3\n\n@behaviour\nstruct B { }\n\nimpl B { @on(update) fn update(var self, dt: float) { self.entity.pos = Vec3::new(0.0, 0.0, 0.0) }\n}";
    has_error(src, "E0221", "needs the entity's `Transform`");
    has_error(
        &src.replace("self.entity.pos", "self.transform.translation"),
        "E0221",
        "needs the entity's component",
    );
    // the sugar is gone even where Transform is required: `self.transform.translation` is the form
    has_error(
        &src.replace("@behaviour\n", "@behaviour(requires: [Transform])\n"),
        "E0266",
        "`self.entity.pos` is not a field",
    );
    let es = gobo_core::compile_with_interface(src, IFACE, &[]).unwrap_err();
    assert!(
        es[0]
            .help
            .as_deref()
            .unwrap_or("")
            .contains("requires: [Transform]")
    );
}

#[test]
fn hook_signatures_and_names_are_checked() {
    has_error(
        "use ecs::{@behaviour, @on}\n\n@behaviour\nstruct B { }\n\nimpl B { @on(update) fn update(var self) { }\n}",
        "E0225",
        "dt: float",
    );
    has_error(
        "use ecs::{@behaviour, @on}\n\n@behaviour\nstruct B { }\n\nimpl B { @on(jump) fn jump(var self) { }\n}",
        "E0225",
        "not a behaviour hook",
    );
    has_error(
        "use ecs::{@behaviour, @on}\n\n@behaviour\nstruct B { }\n\nimpl B { @on(event) fn event(var self, e: Nope) { }\n}",
        "E0225",
        "takes one event value",
    );
    has_error(
        "use ecs::{@behaviour, @on}\n\n@behaviour\nstruct B { }\n\nimpl B { @on(start) fn start(var self) { }\n @on(start) fn start(var self) { }\n}",
        "E0225",
        "declared twice",
    );
    has_error(
        "use ecs::@behaviour\n\n@behaviour(requires: [Nope])\nstruct B { }",
        "E0220",
        "not a component",
    );
}

#[test]
fn state_must_be_plain_data() {
    // a behaviour may hold strings and lists (the host keeps them, `.44`); a payload enum or a
    // struct with a heap field is still not flat
    assert!(compile("use ecs::@behaviour\n\n@behaviour\nstruct B { export name: string = \"x\"\n var xs: [int] = [] }").is_ok());
    has_error(
        "use ecs::@behaviour\nuse ecs::Entity\n\nenum Mood { Idle, Chasing(target: Entity) }\n@behaviour\nstruct B { var m: Mood = Mood::Idle }",
        "E0226",
        "must be plain data",
    );
    has_error(
        "use ecs::@component\n\n@component struct C { names: [string] }",
        "E0226",
        "component `C` must be plain data",
    );
}

#[test]
fn query_diagnostics() {
    let head = "use ecs::{@component, @system, query, res, insert_res, spawn, send}\n\n@component struct A { x: float = 0.0 }\n@component struct B { y: float = 0.0 }\n";
    has_error(
        &format!("{head}@system fn s() {{ for (a, b) in query<A>() {{ }} }}"),
        "E0224",
        "2 variables",
    );
    has_error(
        &format!("{head}@system fn s() {{ for var a in query<mut A>() {{ }} }}"),
        "E0261",
        "`var` is not written",
    );
    has_error(
        &format!("{head}@system fn s() {{ for var a in query<A>() {{ }} }}"),
        "E0224",
        "not `mut`",
    );
    has_error(
        &format!("{head}@system fn s() {{ for a in query<A>(near: A) {{ }} }}"),
        "E0222",
        "not a query filter",
    );
    // a query is valid anywhere (L4i); a `mut` query cannot wait inside its loop
    has_error(
        &format!("use time::wait\n{head}coro fn f() {{ for a in query<mut A>() {{ wait(1.0) }} }}"),
        "E0269",
        "held across a suspension",
    );
}

#[test]
fn queries_run_in_plain_functions_hooks_and_coroutines() {
    let src = r#"
use ecs::{@component, @behaviour, @on, query}
use time::wait

@component struct A { x: float = 0.0 }
@component struct B { y: float = 0.0 }

fn total() -> float {
    var s = 0.0
    for a in query<A>() { s += a.x }
    s
}

@behaviour
struct Scanner {
    var seen: float = 0.0
}
impl Scanner {
    @on(update) fn update(var self, dt: float) {
        for b in query<B>(with: A) { self.seen += b.y }
    }
    @on(run) coro run(var self) {
        loop {
            wait(1.0)
            for (a, b) in query<A, mut B>() { b.y += a.x }
            self.seen = total()
        }
    }
}
"#;
    let prog = compile(src).unwrap_or_else(|e| panic!("{e:?}"));
    // three queries, none of them in a system
    assert_eq!(prog.ecs.queries.len(), 3);
    assert!(prog.ecs.queries.iter().all(|q| q.system.is_empty()));
}

#[test]
fn bare_fields_are_shadowed_by_locals_and_parameters() {
    let src = r#"
use ecs::{@behaviour, @on}
@behaviour
struct B {
    var x: int = 1
    var total: int = 0
}

impl B {
    @on(update) fn update(var self, dt: float) {
        let x = 10          // a local named like a field wins
        self.total += x
        for x in 0..3 { self.total += x }
        let f = |x: int| x + 1
        self.total += f(1)
    }
}
"#;
    let prog = compile(src).unwrap_or_else(|e| panic!("{e:?}"));
    let info = prog.structs[prog.structs.iter().position(|s| s.name == "B").unwrap()].clone();
    let off = info
        .fields
        .iter()
        .find(|f| f.name == "total")
        .unwrap()
        .offset as usize;
    let f = prog.func_index("B::on_update").unwrap();
    let stride = info.width as usize;
    let mut vm = Vm::new(Arc::new(prog), vec![], Limits::default()).unwrap();
    let mut data = vec![0u64; stride];
    unsafe {
        vm.call_batch(
            std::ptr::null_mut(),
            f,
            &mut data,
            stride,
            &[0f64.to_bits()],
        )
        .unwrap();
    }
    assert_eq!(data[off] as i64, 10 + 1 + 2 + 2);
}

#[test]
fn assign_if_different() {
    let src = r#"
fn f(x: int) -> int {
    var a = 5
    a ?= x
    a
}
"#;
    let prog = compile(src).unwrap();
    let mut vm = Vm::new(Arc::new(prog), vec![], Limits::default()).unwrap();
    let id = vm.program().func_index("f").unwrap();
    let mut r = [0u64; 1];
    unsafe { vm.call(std::ptr::null_mut(), id, &[9], &mut r).unwrap() };
    assert_eq!(r[0], 9);
}

#[test]
fn the_type_table_lists_behaviours_and_writes_their_exports_sparsely() {
    use gobo_core::schema::{TypeTable, Value};
    let hir = gobo_core::check_source_with(DOOR, Some(IFACE), &[], false)
        .unwrap_or_else(|e| panic!("{e:?}"));
    let table = TypeTable::from_hir("door", &hir);
    let door = table.find("Door").unwrap();
    assert_eq!(door.role, "behaviour");
    assert_eq!(door.requires, ["Transform"]);
    assert_eq!(door.hooks, ["update", "event(Interacted)", "start"]);
    assert_eq!(table.find("Health").unwrap().role, "component");
    assert_eq!(table.find("Damaged").unwrap().role, "event");
    // only the exports are stored, and only those that differ from their defaults
    let mut fields = vec![];
    for f in &door.fields {
        fields.push((f.name.clone(), f.default.clone().unwrap_or(Value::Int(0))));
    }
    let set = |fs: &mut Vec<(String, Value)>, n: &str, v: Value| {
        fs.iter_mut().find(|(k, _)| k == n).unwrap().1 = v;
    };
    set(&mut fields, "open_angle", Value::Float(110.0));
    set(&mut fields, "openness", Value::Float(0.7)); // a `var`: never written
    let text = table
        .write_instance("Door", &Value::Struct(fields))
        .unwrap();
    assert_eq!(text, "(open_angle: 110.0)");
    let back = table.read_instance("Door", &text).unwrap();
    assert_eq!(back.field("open_angle"), Some(&Value::Float(110.0)));
    assert_eq!(
        back.field("locked"),
        Some(&Value::Bool(false)),
        "defaults fill in"
    );
    assert!(table.to_ron().contains("Behaviour("));
    assert!(table.to_json().contains("\"kind\":\"behaviour\""));
}

#[test]
fn timer_follows_bevys_semantics() {
    let src = r#"
use ecs::{@behaviour, @on}
use time::Timer
@behaviour
struct Pulse {
    var cooldown: Timer = Timer { duration: 0.5, repeating: true }
    var once: Timer = Timer { duration: 1.0 }
    var laps: int = 0
    var once_done: int = 0
}

impl Pulse {
    @on(update) fn update(var self, dt: float) {
        self.cooldown.tick(dt)
        self.once.tick(dt)
        if self.cooldown.just_finished() { self.laps += self.cooldown.times_finished_this_tick }
        if self.once.just_finished() { self.once_done += 1 }
    }
}
"#;
    let prog = compile(src).unwrap_or_else(|e| panic!("{e:?}"));
    let info = prog.structs[prog.structs.iter().position(|s| s.name == "Pulse").unwrap()].clone();
    let off = |n: &str| info.fields.iter().find(|f| f.name == n).unwrap().offset as usize;
    let stride = info.width as usize;
    let f = prog.func_index("Pulse::on_update").unwrap();
    let mut vm = Vm::new(Arc::new(prog), vec![], Limits::default()).unwrap();
    let mut data = vec![0u64; stride];
    // durations are defaults the host writes at instantiation: do it by hand here
    data[off("cooldown")] = 0.5f64.to_bits();
    data[off("cooldown") + 2] = 1; // repeating
    data[off("once")] = 1.0f64.to_bits();
    for _ in 0..30 {
        unsafe {
            vm.call_batch(
                std::ptr::null_mut(),
                f,
                &mut data,
                stride,
                &[0.1f64.to_bits()],
            )
            .unwrap();
        }
    }
    // 3.0 s: the repeating 0.5 s timer lapped 6 times, the one-shot finished exactly once
    assert_eq!(data[off("laps")] as i64, 6);
    assert_eq!(data[off("once_done")] as i64, 1);
}

#[test]
fn write_access_is_spelled_mut_and_a_copy_is_never_silently_dropped() {
    let head = "use ecs::{@component, @resource, @system, query, res, insert_res, Entity}\nuse time::wait\n\n@component struct A { x: float = 0.0 }\n@resource struct G { n: int = 0 }\n";
    // ok: a mut resource binding, a mut query item without `var`, a mut get
    compile(&format!(
        "{head}@system fn s() {{ var g = res<mut G>()\n g.n += 1\n for a in query<mut A>() {{ a.x += 1.0 }}\n for e in query<Entity>() {{ if let Some(a) = e.get<mut A>() {{ a.x = 2.0 }} }} }}"
    ))
    .unwrap_or_else(|e| panic!("{e:?}"));
    // a read-only copy
    has_error(
        &format!("{head}@system fn s() {{ var g = res<G>()\n g.n += 1 }}"),
        "E0264",
        "read-only copy",
    );
    has_error(
        &format!("{head}@system fn s() {{ let g = res<mut G>() }}"),
        "E0264",
        "bound with `var`",
    );
    has_error(
        &format!("{head}@system fn s() {{ for a in query<A>() {{ a.x = 1.0 }} }}"),
        "E0265",
        "read-only",
    );
    has_error(
        &format!(
            "{head}@system fn s() {{ for e in query<Entity>() {{ if let Some(a) = e.get<A>() {{ a.x = 1.0 }} }} }}"
        ),
        "E0110",
        "var",
    );
    // held across a wait
    has_error(
        &format!("{head}coro fn c() {{ var g = res<mut G>()\n wait(1.0)\n g.n += 1 }}"),
        "E0263",
        "held across a suspension",
    );
}

#[test]
fn inside_a_behaviour_only_self_names_a_field() {
    let src = "use ecs::{@behaviour, @on}\n\n@behaviour\nstruct B { var n: int = 0 }\n\nimpl B {\n    @on(update) fn update(var self, dt: float) { n += 1\n tick() }\n    fn tick(var self) { }\n}";
    let es = errors(src);
    let msgs: Vec<_> = es.iter().map(|(c, m)| (c.as_str(), m.as_str())).collect();
    assert!(
        msgs.iter()
            .any(|(c, m)| *c == "E0266" && m.contains("field `n`")),
        "{msgs:?}"
    );
    assert!(
        msgs.iter()
            .any(|(c, m)| *c == "E0266" && m.contains("method `tick`")),
        "{msgs:?}"
    );
    // a local of the same name is the local, and the migration writes `self.`
    let fixed = gobo_core::migrate::migrate(src);
    assert!(fixed.contains("self.n += 1"), "{fixed}");
    assert!(fixed.contains("self.tick()"), "{fixed}");
    compile(&fixed).unwrap_or_else(|e| panic!("{e:?}"));
}

#[test]
fn queries_are_iterator_values() {
    // G1 (gobo-3gk): a read-only query is an iterator (adapters, consumers, a `let`), a `mut` one is the
    // iterable of a `for` that takes filter/take_while/skip/take
    let src = r#"
use ecs::{@component, query, Entity}
use ecs::@system

@component struct Hp { v: int = 10 }
@component struct Tag { }

fn hurt() -> [Entity] {
    query<Entity, Hp>().filter(|(_, hp)| hp.v < 5).map(|(e, _)| e).collect()
}
fn total() -> int { query<Hp>().map(|hp| hp.v).sum() }
fn weakest() -> int? {
    let weak = query<Hp>(with: Tag).min_by(|hp| hp.v)
    weak.map(|hp| hp.v)
}
@system fn heal() {
    let n = 2
    for (var hp, e) in query<mut Hp, Entity>().filter(|(hp, _)| hp.v < 3).skip(1).take(n) { hp.v += 1 }
    for (i, row) in query<Entity, Hp>().enumerate() { let k = i }
    for (e, hp) in query<Entity, Hp>().filter(|(_, hp)| hp.v > 0) { let k = hp.v }
}
"#;
    let prog = compile(src).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(prog.ecs.queries.len(), 6);
    has_error(
        "use ecs::{@component, query}\n@component struct Hp { v: int = 10 }\nfn f() -> int { query<mut Hp>().count() }",
        "E0271",
        "written back by a `for`",
    );
    has_error(
        "use ecs::{@component, query}\n@component struct Hp { v: int = 10 }\nfn f() { for hp in query<mut Hp>().map(|h| h) { } }",
        "E0271",
        "`map` cannot follow",
    );
}
