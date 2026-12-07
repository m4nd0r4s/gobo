//! L3: coroutines and tasks in the VM, without a game around them: `coro` functions, `wait`,
//! `yield_frame`, `race` and `all`, ownership (cancel, pause), what must not yield, and the
//! machine state a task keeps.
use gobo_core::compile_source;
use gobo_core::ty::{HostSig, Ty};
use gobo_core::vm::{
    Dispatch, HostFn, Limits, ScriptError, TaskHost, Trap, Vm, Wait, live_objects,
};
use std::sync::Arc;

struct Ctx {
    marks: Vec<i64>,
}

unsafe fn mark(ctx: *mut (), a: *mut u64) -> Result<(), Trap> {
    unsafe { (*(ctx as *mut Ctx)).marks.push(*a as i64) };
    Ok(())
}

fn sig() -> HostSig {
    HostSig {
        name: "mark".into(),
        params: vec![Ty::Int],
        ret: Ty::Unit,
    }
}

struct NoInstance {
    traps: Vec<String>,
}
impl TaskHost for NoInstance {
    fn enter(&mut self, _owner: u64) -> Option<(*mut u64, usize)> {
        Some((std::ptr::null_mut(), 0))
    }
    fn leave(&mut self, _owner: u64, _completed: bool) {}
    fn trapped(&mut self, _owner: u64, err: ScriptError) {
        self.traps.push(err.to_string());
    }
}

fn dispatchers() -> Vec<Dispatch> {
    if cfg!(debug_assertions) {
        vec![Dispatch::Match]
    } else {
        vec![Dispatch::Match, Dispatch::Threaded]
    }
}

fn vm_for(src: &str, d: Dispatch) -> Vm {
    let prog = match compile_source(src, &[sig()]) {
        Ok(p) => p,
        Err(e) => panic!("{}", gobo_core::render_diagnostics("t.gobo", src, &e)),
    };
    let mut vm = Vm::new(Arc::new(prog), vec![mark as HostFn], Limits::default()).unwrap();
    vm.set_dispatch(d);
    vm
}

/// Start the coroutines `names` (owner 1, in order) and run `frames` frames of `dt` seconds,
/// returning the marks of each frame.
fn run(src: &str, names: &[&str], dt: f64, frames: usize) -> Vec<Vec<i64>> {
    let mut all: Vec<Vec<Vec<i64>>> = Vec::new();
    for d in dispatchers() {
        let mut vm = vm_for(src, d);
        let mut cx = Ctx { marks: Vec::new() };
        let mut host = NoInstance { traps: vec![] };
        for n in names {
            let f = vm.program().func_index(n).unwrap();
            vm.spawn_task(f, 1).unwrap();
        }
        let mut per_frame = Vec::new();
        for _ in 0..frames {
            vm.begin_task_frame(dt);
            unsafe { vm.run_tasks(&mut cx as *mut Ctx as *mut (), &mut host) };
            per_frame.push(std::mem::take(&mut cx.marks));
        }
        assert!(host.traps.is_empty(), "{:?}", host.traps);
        all.push(per_frame);
    }
    for r in &all[1..] {
        assert_eq!(r, &all[0], "dispatchers disagree");
    }
    all.remove(0)
}

#[test]
fn waits_resume_in_creation_order_at_the_right_frame() {
    let src = r#"
use time::{wait, wait_frames, next_frame}
coro fn a() { mark(1); wait(0.5); mark(2); next_frame(); mark(3) }
coro fn b() { mark(10); wait(0.25); mark(11); wait_frames(2); mark(12) }
"#;
    let m = run(src, &["a", "b"], 0.25, 5);
    assert_eq!(
        m,
        vec![vec![1, 10], vec![2, 11], vec![3], vec![12], vec![]],
        "marks per frame"
    );
}

#[test]
fn consecutive_waits_do_not_drift() {
    // dt = 1/64 is exact in binary: wait(0.5) is 32 frames, and a loop of them ticks every 32
    let src = "use time::wait\n\ncoro fn t() { var n = 0\n loop { wait(0.5)\n n += 1\n mark(n) } }";
    let m = run(src, &["t"], 1.0 / 64.0, 200);
    let at: Vec<usize> = m
        .iter()
        .enumerate()
        .filter(|(_, v)| !v.is_empty())
        .map(|(i, _)| i)
        .collect();
    // frame index i is frame number i+1: due when 0.5 * n of time has passed
    assert_eq!(at, vec![31, 63, 95, 127, 159, 191]);
}

#[test]
fn race_finishes_with_the_first_branch_and_cancels_the_rest() {
    let src = r#"
use time::wait
coro fn r() {
    race {
        { wait(1.0); mark(1) }
        { wait(0.5); mark(2) }
    }
    mark(3)
}
"#;
    let m = run(src, &["r"], 0.25, 6);
    assert_eq!(m.concat(), vec![2, 3]);
    // the winner's frame also runs the code after the race
    assert_eq!(m[1], vec![2, 3]);
}

#[test]
fn all_waits_for_every_branch() {
    let src = r#"
use time::wait
coro fn r() {
    all {
        { wait(0.5); mark(1) }
        { wait(1.0); mark(2) }
    }
    mark(3)
}
"#;
    let m = run(src, &["r"], 0.25, 6);
    assert_eq!(m[1], vec![1]);
    assert_eq!(m[3], vec![2, 3]);
    assert_eq!(m.concat(), vec![1, 2, 3]);
}

#[test]
fn branches_capture_values_and_nest() {
    let src = r#"
use time::wait
coro fn inner(tag: int) { wait(0.25); mark(tag) }
coro fn r() {
    let base = 100
    let name = "abc"
    all {
        { race { inner(base + 1); wait(5.0) } }
        { wait(0.5); mark(name.len()) }
    }
    mark(base)
}
"#;
    let m = run(src, &["r"], 0.25, 6);
    assert_eq!(m.concat(), vec![101, 3, 100]);
}

#[test]
fn locals_of_every_kind_survive_a_suspension() {
    let src = r#"
use time::wait
coro fn deep(n: int, xs: [int]) -> int {
    wait(0.25)
    var total = 0
    for x in xs { total += x }
    total + n
}
coro fn r() {
    var xs = [1, 2, 3]
    let s = "hello"
    xs.push(4)
    let v = deep(10, xs)
    wait(0.25)
    mark(v)
    mark(s.len())
    mark(xs.len())
}
"#;
    let m = run(src, &["r"], 0.25, 4);
    assert_eq!(m.concat(), vec![20, 5, 4]);
}

#[test]
fn cancelling_an_owner_releases_everything_its_tasks_hold() {
    let src = r#"
use time::wait
coro fn hold() {
    var xs = [1, 2, 3]
    let s = "kept alive"
    wait(10.0)
    mark(xs.len() + s.len())
}
coro fn spin() {
    race { { wait(10.0) }; { wait(20.0) } }
    mark(9)
}
"#;
    for d in dispatchers() {
        let base = live_objects();
        let mut vm = vm_for(src, d);
        let after_load = live_objects();
        let mut cx = Ctx { marks: Vec::new() };
        let mut host = NoInstance { traps: vec![] };
        for n in ["hold", "spin"] {
            let f = vm.program().func_index(n).unwrap();
            vm.spawn_task(f, 7).unwrap();
        }
        for _ in 0..3 {
            vm.begin_task_frame(0.25);
            unsafe { vm.run_tasks(&mut cx as *mut Ctx as *mut (), &mut host) };
        }
        assert!(live_objects() > after_load, "the tasks hold objects");
        // hold, spin, and spin's two branches
        assert_eq!(vm.tasks().len(), 4);
        assert_eq!(vm.cancel_owner(7), 4);
        assert_eq!(vm.tasks().len(), 0);
        assert_eq!(live_objects(), after_load, "nothing leaked by the cancel");
        for _ in 0..80 {
            vm.begin_task_frame(0.25);
            unsafe { vm.run_tasks(&mut cx as *mut Ctx as *mut (), &mut host) };
        }
        assert!(cx.marks.is_empty());
        drop(vm);
        assert_eq!(live_objects(), base, "dropping the VM leaks nothing");
    }
}

#[test]
fn a_paused_owner_keeps_its_time() {
    let src = "use time::wait\n\ncoro fn t() { wait(1.0)\n mark(1) }";
    for d in dispatchers() {
        let mut vm = vm_for(src, d);
        let mut cx = Ctx { marks: Vec::new() };
        let mut host = NoInstance { traps: vec![] };
        let f = vm.program().func_index("t").unwrap();
        vm.spawn_task(f, 5).unwrap();
        let mut step = |vm: &mut Vm, cx: &mut Ctx| {
            vm.begin_task_frame(0.25);
            unsafe { vm.run_tasks(cx as *mut Ctx as *mut (), &mut host) };
        };
        step(&mut vm, &mut cx); // starts at the frame's start: due at 1.0
        step(&mut vm, &mut cx); // now 0.5
        vm.pause_owner(5, true);
        for _ in 0..20 {
            step(&mut vm, &mut cx);
        }
        assert!(cx.marks.is_empty(), "paused tasks do not run");
        vm.pause_owner(5, false);
        // 0.5 s were left when it was paused: two more frames
        step(&mut vm, &mut cx);
        assert!(cx.marks.is_empty());
        step(&mut vm, &mut cx);
        assert_eq!(cx.marks, vec![1]);
    }
}

#[test]
fn a_trap_ends_the_owners_tasks_and_is_reported() {
    let src = r#"
use time::wait
coro fn bad() {
    wait(0.25)
    let xs: [int] = []
    mark(xs[3])
}
coro fn good() { loop { wait(0.25)
    mark(7) } }
"#;
    let mut vm = vm_for(src, Dispatch::Match);
    let mut cx = Ctx { marks: Vec::new() };
    let mut host = NoInstance { traps: vec![] };
    let (b, g) = (
        vm.program().func_index("bad").unwrap(),
        vm.program().func_index("good").unwrap(),
    );
    vm.spawn_task(b, 1).unwrap();
    vm.spawn_task(g, 2).unwrap();
    for _ in 0..4 {
        vm.begin_task_frame(0.25);
        unsafe { vm.run_tasks(&mut cx as *mut Ctx as *mut (), &mut host) };
    }
    assert_eq!(host.traps.len(), 1, "{:?}", host.traps);
    assert!(host.traps[0].contains("index"), "{:?}", host.traps);
    // the other owner's task keeps running
    assert!(cx.marks.iter().all(|&m| m == 7) && cx.marks.len() >= 2);
    assert_eq!(vm.tasks().len(), 1);
}

#[test]
fn each_task_knows_where_it_is_waiting() {
    let src = "use time::wait\n\ncoro fn a() {\n    wait(1.0)\n    mark(1)\n}\ncoro fn r() {\n    a()\n    mark(2)\n}\n";
    let mut vm = vm_for(src, Dispatch::Match);
    let mut cx = Ctx { marks: Vec::new() };
    let mut host = NoInstance { traps: vec![] };
    let r = vm.program().func_index("r").unwrap();
    vm.spawn_task(r, 1).unwrap();
    vm.begin_task_frame(0.25);
    unsafe { vm.run_tasks(&mut cx as *mut Ctx as *mut (), &mut host) };
    let infos = vm.task_infos();
    assert_eq!(infos.len(), 1);
    let t = &infos[0];
    assert!(matches!(t.wait, Wait::Time(_)));
    // innermost first: `a` waiting at line 4, called from `r` at line 8
    let line = |off: u32| src[..off as usize].matches('\n').count() + 1;
    assert_eq!(t.stack[0].0, "a");
    assert_eq!(line(t.stack[0].1), 4);
    assert_eq!(t.stack[1].0, "r");
    assert_eq!(line(t.stack[1].1), 8);
}

fn err_of(src: &str) -> String {
    match compile_source(src, &[sig()]) {
        Ok(_) => panic!("expected an error"),
        Err(e) => gobo_core::render_diagnostics("t.gobo", src, &e),
    }
}

#[test]
fn what_cannot_wait_is_a_compile_error_with_the_chain() {
    // a closure may not call a coroutine
    let e = err_of(
        "use time::wait\n\ncoro fn f() -> int { wait(1.0)\n 3 }\nfn g(xs: [int]) -> [int] { xs.sorted_by(|x| { f()\n x }) }",
    );
    assert!(
        e.contains("E0230") && e.contains("a closure cannot wait"),
        "{e}"
    );
    assert!(e.contains("`f` can suspend"), "{e}");
    let e =
        err_of("use time::wait\n\nfn g(xs: [int]) -> bool { xs.any(|x| { wait(0.1)\n true }) }");
    assert!(e.contains("E0230") && e.contains("`wait` suspends"), "{e}");
    // an empty race or a let in the block
    let e = err_of("coro fn r() { race { } }");
    assert!(e.contains("E0231"), "{e}");
    let e = err_of("coro fn r() { all { let x = 1 } }");
    assert!(e.contains("E0231"), "{e}");
    // a plain function that waits must say `coro` (L4i: no inference), with a fix that writes it
    let src = "use time::wait\n\nfn pause() { wait(1.0) }\ncoro fn r() { pause()\n mark(1) }";
    let Err(d) = compile_source(src, &[sig()]) else {
        panic!("E0232")
    };
    let d = d.iter().find(|d| d.code == "E0232").expect("E0232");
    assert!(d.message.contains("`pause` can suspend"), "{}", d.message);
    let fix = &d.fixes[0].edits[0];
    assert_eq!(
        &src[fix.0.start as usize..][..2],
        "fn",
        "the fix goes before `fn`"
    );
    assert!(
        compile_source(
            "use time::wait\n\ncoro fn pause() { wait(1.0) }\ncoro fn r() { pause()\n mark(1) }",
            &[sig()]
        )
        .is_ok()
    );
}

#[test]
fn the_host_cannot_call_a_coroutine_as_a_function() {
    let mut vm = vm_for(
        "use time::wait\n\ncoro fn a() { wait(1.0) }",
        Dispatch::Match,
    );
    let f = vm.program().func_index("a").unwrap();
    let e = unsafe { vm.call(std::ptr::null_mut(), f, &[], &mut []) }.unwrap_err();
    assert!(e.to_string().contains("coroutine"), "{e}");
}

#[test]
fn next_frame_returns_the_frames_dt() {
    let src = r#"
use time::next_frame
coro fn t() {
    var total = 0.0
    var n = 0
    while n < 4 {
        total += next_frame()
        n += 1
    }
    mark((total * 100.0) as int)
}
"#;
    let m = run(src, &["t"], 0.125, 6);
    assert_eq!(m.concat(), vec![50]);
}

#[test]
fn behaviour_coroutines_are_listed_with_their_reload_policy() {
    use gobo_core::compile_with_interface;
    use gobo_core::ecs::ReloadPolicy;
    let iface = "use math::{Quat, Vec3}\n\n@component struct Transform { translation: Vec3, rotation: Quat, scale: Vec3 }\n";
    let p = compile_with_interface(
        "use ecs::{@behaviour, @on}\nuse time::wait\nuse editor::@reload\n\n@behaviour\nstruct B {\n var n: int = 0\n}\n\nimpl B {\n @on(run) coro run(var self) { wait(1.0) }\n @reload(abort) coro helper() { self.n += 1 }\n @reload(restart) coro other(x: int) { self.n += x }\n}",
        iface,
        &[],
    )
    .unwrap();
    let b = &p.ecs.behaviours[0];
    let by = |n: &str| b.coros.iter().find(|c| c.name == n).unwrap();
    assert!(by("run").auto_start && by("run").reload == ReloadPolicy::Restart);
    assert!(!by("helper").auto_start && by("helper").reload == ReloadPolicy::Abort);
    assert_eq!(by("other").reload, ReloadPolicy::Restart);
    assert_eq!(by("run").func, "B::run");
    // the rules `run` has
    for (src, what) in [
        (
            "use ecs::{@behaviour, @on}\n\n@behaviour\nstruct B { }\n\nimpl B { @on(run) coro run(var self, x: int) { }\n}",
            "takes no parameters",
        ),
        (
            "use ecs::{@behaviour, @on}\n\n@behaviour\nstruct B { }\n\nimpl B { @on(run) coro run(var self) -> int { 1 }\n}",
            "takes no parameters",
        ),
        (
            "use ecs::{@behaviour, @on}\nuse editor::@reload\n\n@behaviour\nstruct B { }\n\nimpl B { @reload(sometimes) @on(run) coro run(var self) { }\n}",
            "`@reload` takes",
        ),
    ] {
        let e = compile_with_interface(src, iface, &[]).unwrap_err();
        let text = gobo_core::render_diagnostics("t.gobo", src, &e);
        assert!(text.contains("E0227") && text.contains(what), "{text}");
    }
    // a hook that starts a race is the same mistake as one that waits
    let src = "use ecs::{@behaviour, @on}\n\n@behaviour\nstruct B { var n: int = 0 }\n\nimpl B {\n @on(update) fn update(var self, dt: float) { race { { self.n += 1 } } }\n}";
    let e = compile_with_interface(src, iface, &[]).unwrap_err();
    let text = gobo_core::render_diagnostics("t.gobo", src, &e);
    assert!(
        text.contains("E0230") && text.contains("`race/all` suspends"),
        "{text}"
    );
}

#[test]
fn the_type_table_lists_coroutines_with_their_policy() {
    let iface = "use math::{Quat, Vec3}\n\n@component struct Transform { translation: Vec3, rotation: Quat, scale: Vec3 }\n";
    let src = "use ecs::{@behaviour, @on}\nuse time::wait\nuse editor::@reload\n\n@behaviour\nstruct B {\n var n: int = 0\n}\n\nimpl B {\n @on(run) coro run(var self) { wait(1.0) }\n @reload(abort) coro helper() { self.n += 1 }\n}";
    let t = gobo_core::schema::type_table("t", src, &[]);
    // (the table needs the interface for `requires`; this one needs none)
    let t = t.unwrap_or_else(|_| panic!("{iface}"));
    let b = t.find("B").unwrap();
    assert_eq!(b.coros, vec!["run(restart)", "helper(abort)"]);
    assert!(
        t.to_ron()
            .contains("coros: [\"run(restart)\", \"helper(abort)\"]")
    );
    assert!(
        t.to_json()
            .contains("\"coros\":[\"run(restart)\",\"helper(abort)\"]")
    );
}

#[test]
fn wait_until_is_a_block_that_reads_live_state_and_the_old_forms_migrate() {
    // `wait_until { cond }` compiles in a coroutine; `race`, `all` and the list method `all`
    // are different things (keywords at the start of a block, a method after a dot)
    let ok = "coro fn r(xs: [int]) { wait_until { xs.all(|x| x > 0) }\n let all = 1\n all { wait_until { all > 0 } } }";
    assert!(
        compile_source(ok, &[sig()]).is_ok(),
        "{:?}",
        compile_source(ok, &[sig()]).err()
    );
    // the call form is E0261 with the whole migration as the fix
    let old =
        "use time::{wait, wait_until}\n\ncoro fn r(ok: bool) { wait_until(|| ok)\n wait(1.0) }";
    let Err(d) = compile_source(old, &[sig()]) else {
        panic!("E0261")
    };
    assert!(
        d.iter()
            .any(|d| d.code == "E0261" && d.message.contains("wait_until { condition }")),
        "{d:?}"
    );
    let fixed = gobo_core::migrate::migrate(old);
    assert!(
        fixed.contains("wait_until { ok }") && fixed.contains("use time::wait\n"),
        "{fixed}"
    );
    assert!(compile_source(&fixed, &[sig()]).is_ok());
}

#[test]
fn tween_marks_the_place_it_changes_with_var() {
    let old = "use time::tween\nuse math::Ease\n\ncoro fn r() { var x = 0.0\n tween(x, 1.0, 1.0, Ease::Linear) }";
    let Err(d) = compile_source(old, &[sig()]) else {
        panic!("E0261")
    };
    assert!(
        d.iter()
            .any(|d| d.code == "E0261" && d.message.contains("write `var`")),
        "{d:?}"
    );
    let fixed = gobo_core::migrate::migrate(old);
    assert!(fixed.contains("tween(var x,"), "{fixed}");
    assert!(compile_source(&fixed, &[sig()]).is_ok());
}

#[test]
fn migrate_declares_the_functions_that_wait_as_coro() {
    let old = "use time::wait\n\nfn pause() { wait(1.0) }\nfn twice() { pause()\n pause() }\nfn plain() -> int { 1 }";
    let fixed = gobo_core::migrate::migrate(old);
    assert!(
        fixed.contains("coro fn pause") && fixed.contains("coro fn twice"),
        "{fixed}"
    );
    assert!(fixed.contains("\nfn plain"), "{fixed}");
    assert!(compile_source(&fixed, &[sig()]).is_ok());
}
