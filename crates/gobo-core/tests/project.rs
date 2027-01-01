//! L4d: file = module, with `use`: several files linked into one program.
use gobo_core::project::ProjectSource;
use gobo_core::vm::{Limits, Vm};
use gobo_core::{check_project, compile_project};
use std::sync::Arc;

fn src(files: &[(&str, &str)]) -> Vec<ProjectSource> {
    files
        .iter()
        .map(|(m, t)| ProjectSource {
            path: format!("scripts/{}.gobo", m.replace("::", "/")),
            module: m.to_string(),
            text: t.to_string(),
        })
        .collect()
}

fn errors(files: &[(&str, &str)]) -> String {
    match check_project(&src(files), None, &[], true, None) {
        Ok(_) => panic!("expected errors"),
        Err(e) => e.render(),
    }
}

fn run_int(files: &[(&str, &str)], func: &str) -> i64 {
    let (prog, _) = match compile_project(&src(files), None, &[], None) {
        Ok(p) => p,
        Err(e) => panic!("{}", e.render()),
    };
    let mut vm = Vm::new(Arc::new(prog), vec![], Limits::default()).unwrap();
    let id = vm.program().func_index(func).expect("function");
    let mut ret = [0u64; 1];
    unsafe { vm.call(std::ptr::null_mut(), id, &[], &mut ret).unwrap() };
    ret[0] as i64
}

const UTIL: &str = r#"
struct Pt { x: int, y: int }
enum Kind { Small, Big(n: int) }
trait Area { fn area(self) -> int }
impl Area for Pt { fn area(self) -> int { self.x * self.y } }
impl Pt { fn new(x: int, y: int) -> Pt { Pt { x: x, y: y } } fn sum(self) -> int { self.x + self.y } }
fn double(x: int) -> int { x * 2 }
fn weight(k: Kind) -> int { match k { Kind::Small => 1, Kind::Big(n) => n } }
fn clampi<T: Num>(a: T) -> T { a }
"#;

#[test]
fn imports_by_name_list_glob_and_path() {
    let main = r#"
use util::{double, Pt}
use util::Kind
fn main() -> int {
    let p = Pt { x: 3, y: 4 }
    let q = util::Pt::new(1, 2)
    let k = Kind::Big(10)
    double(p.x) + p.sum() + q.sum() + util::weight(k) + util::weight(Kind::Small)
}
"#;
    // 6 + 7 + 3 + 10 + 1
    assert_eq!(run_int(&[("util", UTIL), ("main", main)], "main::main"), 27);
    let glob =
        "use util::*\nfn main() -> int { double(Pt::new(2, 5).sum()) + weight(Kind::Big(4)) }";
    assert_eq!(run_int(&[("util", UTIL), ("main", glob)], "main::main"), 18);
}

#[test]
fn traits_generics_and_module_aliases() {
    let main = r#"
use util::Area
use enemies::formation
fn main() -> int {
    let p = util::Pt { x: 3, y: 5 }
    p.area() + formation::count() + util::clampi(4)
}
"#;
    let form = "fn count() -> int { 100 }";
    assert_eq!(
        run_int(
            &[("util", UTIL), ("enemies::formation", form), ("main", main)],
            "main::main"
        ),
        15 + 100 + 4
    );
}

#[test]
fn use_as_renames_a_module_or_an_item() {
    // two packages that both ship `lib.gobo`
    let sprites = "fn frames() -> int { 8 }";
    let fx = "fn frames() -> int { 30 }\nfn shake() -> int { 2 }";
    let m = r#"
use sprites::lib as sp
use effects::lib as fx
use effects::lib::{shake as jolt}
use util::double as twice
fn main() -> int { sp::frames() + fx::frames() + jolt() + twice(1) }
"#;
    assert_eq!(
        run_int(
            &[
                ("sprites::lib", sprites),
                ("effects::lib", fx),
                ("util", UTIL),
                ("m", m)
            ],
            "m::main"
        ),
        8 + 30 + 2 + 2
    );
    // the original name is not imported by an `as`
    let bad = "use util::double as twice\nfn main() -> int { double(1) }";
    assert!(errors(&[("util", UTIL), ("m", bad)]).contains("double"));
}

#[test]
fn the_same_name_in_two_modules_is_two_items() {
    let a = "struct Config { n: int }\nfn make() -> Config { Config { n: 1 } }\nfn get() -> int { make().n }";
    let b = "struct Config { n: int, m: int }\nfn make() -> Config { Config { n: 20, m: 3 } }\nfn get() -> int { let c = make()\n c.n + c.m }";
    let m = "use a\nuse b\nfn main() -> int { a::get() + b::get() }";
    assert_eq!(run_int(&[("a", a), ("b", b), ("m", m)], "m::main"), 24);
}

#[test]
fn cycles_between_files_are_fine() {
    let a = "use b::Leaf\nstruct Tree { v: int, kids: [Leaf] }\nfn total(t: Tree) -> int { t.v + b::leaves(t.kids) }";
    let b = "use a::Tree\nstruct Leaf { n: int }\nfn leaves(xs: [Leaf]) -> int { var s = 0\n for x in xs { s += x.n }\n s }\nfn back(t: Tree) -> int { t.v }";
    let m = "use a::*\nuse b::Leaf\nfn main() -> int { total(Tree { v: 1, kids: [Leaf { n: 2 }, Leaf { n: 3 }] }) + b::back(Tree { v: 10, kids: [] }) }";
    assert_eq!(run_int(&[("a", a), ("b", b), ("m", m)], "m::main"), 16);
}

#[test]
fn a_local_variable_shadows_an_import() {
    let m = "use util::double\nfn main() -> int { let double = 5\n double + util::double(1) }";
    assert_eq!(run_int(&[("util", UTIL), ("m", m)], "m::main"), 7);
}

#[test]
fn unknown_type_hints_the_import() {
    let a = "use ecs::@component\n\n@component struct Bullet { vx: float }";
    let b = "use ecs::{query, @system}\n\n@system fn s() { for (b) in query<mut Bullet>() { b.vx = 1.0 } }";
    let e = errors(&[("bullets", a), ("player", b)]);
    assert!(e.contains("declared in module `bullets`"), "{e}");
    assert!(e.contains("use bullets::Bullet"), "{e}");
    assert!(!e.contains("a query item is"), "{e}");
}

#[test]
fn import_errors() {
    let e = errors(&[("util", UTIL), ("m", "use util::Pt2\nfn f() {}")]);
    assert!(e.contains("module `util` has no item `Pt2`"), "{e}");
    assert!(e.contains("`Pt`"), "{e}");
    let e = errors(&[("util", UTIL), ("m", "use util::Pt\nstruct Pt { z: int }")]);
    assert!(e.contains("also declares it"), "{e}");
    assert!(e.contains("declared here"), "{e}");
    let other = "struct Pt { q: int }";
    let e = errors(&[
        ("util", UTIL),
        ("other", other),
        ("m", "use util::Pt\nuse other::Pt"),
    ]);
    assert!(e.contains("imported twice"), "{e}");
    let e = errors(&[
        ("util", UTIL),
        ("other", other),
        ("m", "use util::*\nuse other::*\nfn f(p: Pt) {}"),
    ]);
    assert!(e.contains("ambiguous"), "{e}");
}

#[test]
fn diagnostics_carry_their_file() {
    let e = errors(&[
        ("util", UTIL),
        ("m", "fn main() -> int {\n    let x: int = \"s\"\n    x\n}"),
    ]);
    assert!(e.contains("scripts/m.gobo:2:"), "{e}");
}

const IFACE: &str = "\
@component struct Transform { translation: Vec3, rotation: Quat, scale: Vec3 }
module math
fn lerp2(a: float, b: float) -> float
";

#[test]
fn ecs_names_are_module_qualified_and_resolve_across_files() {
    let bullets = r#"
use ecs::{@component, @resource, @event}
@component struct Bullet { vx: float = 1.0 }
@event struct Hit { damage: float }
@resource struct Score { points: int = 0 }
fn speed() -> float { 3.0 }
"#;
    let player = r#"
use bullets::{Bullet, Hit, Score}
use math::lerp2
use ecs::{query, removed, res, @system, @behaviour, @on}
use math::Vec3


@system(Update, after: [bullets_move]) fn bullets_move(dt: float) {
    for (b, t) in query<mut Bullet, mut Transform>() {
        t.translation = Vec3::new(t.translation.x + b.vx * dt, 0.0, 0.0)
        b.vx = lerp2(b.vx, bullets::speed())
    }
}

@behaviour(requires: [Transform])
struct Shooter {
    export rate: float = 2.0
}

impl Shooter {
    @on(update) fn update(var self, dt: float) {
        let s = res<Score>()
    }
    @on(event) fn event(var self, e: Hit) { self.rate = e.damage }
}


@system(Update, after: [bullets_move]) fn count() {
    for e in removed<Bullet>() { let gone = e }
}
"#;
    let (hir, _) = check_project(
        &src(&[("bullets", bullets), ("player", player)]),
        Some(IFACE),
        &[],
        true,
        None,
    )
    .unwrap_or_else(|e| panic!("{}", e.render()));
    let names =
        |v: &[gobo_core::ecs::TypeInfo]| v.iter().map(|t| t.name.clone()).collect::<Vec<_>>();
    assert!(names(&hir.ecs.components).contains(&"bullets::Bullet".to_string()));
    assert!(names(&hir.ecs.events).contains(&"bullets::Hit".to_string()));
    assert!(names(&hir.ecs.resources).contains(&"bullets::Score".to_string()));
    assert!(
        hir.ecs
            .behaviours
            .iter()
            .any(|b| b.name == "player::Shooter")
    );
    assert!(
        hir.ecs
            .systems
            .iter()
            .any(|s| s.name == "player::bullets_move")
    );
    // the host's own component keeps its name
    assert!(names(&hir.ecs.components).contains(&"Transform".to_string()));
}

#[test]
fn behaviours_with_coroutines_across_files() {
    let a = "use ecs::@component\n\n@component struct Mood { n: int = 0 }\nenum State { Idle, Run }\nfn pick(n: int) -> State { if n > 1 { State::Run } else { State::Idle } }";
    let b = r#"
use a::{Mood, State, pick}
use ecs::{@behaviour, @on}
use time::wait
@behaviour(requires: [Transform])
struct Walker {
    var st: State = State::Idle
}

impl Walker {
    coro fn sneak(var self) {
        wait(0.5)
        self.st = pick(2)
        match self.st { State::Run => { let m = self.entity.get<Mood>() }, State::Idle => {} }
    }
    @on(update) fn update(var self, dt: float) { if self.st == State::Run { self.st = State::Idle } }
    fn helper(self) -> int { 3 }
}
"#;
    let (hir, _) = check_project(&src(&[("a", a), ("b", b)]), Some(IFACE), &[], true, None)
        .unwrap_or_else(|e| panic!("{}", e.render()));
    let beh = hir
        .ecs
        .behaviours
        .iter()
        .find(|x| x.name == "b::Walker")
        .expect("behaviour");
    assert!(
        beh.hooks.iter().any(|h| h.func.starts_with("b::Walker")),
        "{:?}",
        beh.hooks
    );
}

#[test]
fn project_tests_run_and_failures_name_their_file() {
    use gobo_core::testing::{TestOptions, run_project_tests};
    let a = "use editor::@test\n\nfn two() -> int { 2 }\n@test(\"two\") fn two_2() { assert_eq(two(), 2) }";
    let b = "use a::two\nuse editor::@test\n@test(\"broken\") fn broken() {\n    assert_eq(two(), 3)\n}";
    let rs = run_project_tests(
        &src(&[("a", a), ("b", b)]),
        None,
        &TestOptions::default(),
        &mut |_| {},
    )
    .unwrap_or_else(|e| panic!("{}", e.render()));
    assert_eq!(rs.len(), 2);
    assert!(rs.iter().any(|r| r.name == "a::two" && r.passed));
    let bad = rs.iter().find(|r| r.name == "b::broken").unwrap();
    assert!(!bad.passed);
    assert_eq!(bad.location, Some((4, 5)));
    assert_eq!(bad.location_file.as_deref(), Some("scripts/b.gobo"));
}

#[test]
fn a_bare_function_name_finds_the_one_module_that_has_it() {
    let (p, _) = compile_project(
        &src(&[
            ("a", "fn go() -> int { 1 }"),
            ("b", "fn run() -> int { 2 }"),
        ]),
        None,
        &[],
        None,
    )
    .unwrap();
    assert!(p.resolve_fn("go").is_some());
    assert_eq!(p.func_index("go"), None);
    assert!(p.resolve_fn("b::run").is_some());
    let (p, _) = compile_project(
        &src(&[("a", "fn go() -> int { 1 }"), ("b", "fn go() -> int { 2 }")]),
        None,
        &[],
        None,
    )
    .unwrap();
    assert!(p.resolve_fn("go").is_none(), "ambiguous");
}

/// A component a behaviour requires may live in another file: the field has the component's own name.
#[test]
fn a_required_component_of_another_file_is_a_field_by_its_own_name() {
    let files = src(&[
        (
            "body",
            "use ecs::@component\n@component struct Pose { head: float = 0.0 }\n",
        ),
        (
            "boar",
            "use ecs::{@behaviour, @on}\nuse body::Pose\n@behaviour(requires: [Pose])\nstruct Boar { var calm: bool = true }\n\
             impl Boar {\n    @on(start) fn begin(var self) { self.pose.head = 1.0 }\n\
                 @on(update) fn go(var self, dt: float, var pose: Pose) { pose.head += dt }\n}\n",
        ),
    ]);
    if let Err(e) = check_project(&files, None, &[], true, None) {
        panic!("{}", e.render());
    }
}

#[test]
fn a_default_can_be_the_literal_of_a_struct_in_a_later_file() {
    // `Holder` is declared before `Pt`, and in another file: its default `Pt {}` needs the defaults of `Pt`
    let files = [
        (
            "a",
            "use z::Pt\nstruct Holder { p: Pt = Pt {}, n: int = 1 }\nfn sum() -> int { let h = Holder {}\n h.p.x + h.p.y + h.n }",
        ),
        ("z", "struct Pt { x: int = 3, y: int = 4 }"),
    ];
    assert_eq!(run_int(&files, "a::sum"), 8);
}

#[test]
fn two_host_modules_with_a_type_of_the_same_name_are_both_named() {
    let host = "@module(\"motion\") enum Layer { Full, UpperBody }\n@module(\"rapier\") enum Layer { Default, Solid }\n";
    let sources = [gobo_core::project::ProjectSource {
        module: "m".into(),
        path: "m.gobo".into(),
        text: "fn main() -> int { 1 }".into(),
    }];
    let e = match gobo_core::check_project(&sources, Some(host), &[], false, None) {
        Ok(_) => panic!("two `Layer`s"),
        Err(e) => e,
    };
    assert_eq!(e.diagnostics.len(), 1, "{}", e.render());
    let text = e.render();
    assert!(
        text.contains("`Layer` twice") && text.contains("`motion`") && text.contains("`rapier`"),
        "{text}"
    );
}
