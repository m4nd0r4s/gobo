//! The VM's debugger hooks (L4b): breakpoints, stepping in, over and out, the locals of a
//! stopped frame, stops on traps, and tasks: a suspended task's stack and a step over a `wait`
//! that ends on the next line when that task resumes.
use gobo_core::compile_source;
use gobo_core::schema::Value;
use gobo_core::vm::debug::{DebugHook, Resume, StopReason};
use gobo_core::vm::{Limits, ScriptError, TaskHost, Trap, Vm};
use std::sync::{Arc, Mutex};

/// What the scripted hook saw at one stop.
#[derive(Clone, Debug)]
struct Seen {
    why: StopReason,
    /// `(function, 1-based line)` of every frame, innermost first.
    stack: Vec<(String, u32)>,
    /// The locals of the innermost frame.
    locals: Vec<(String, Value)>,
    task: bool,
}

struct Script {
    seen: Arc<Mutex<Vec<Seen>>>,
    /// What to answer at the n-th stop (then `Continue`).
    plan: Vec<Resume>,
}

impl DebugHook for Script {
    fn stopped(&mut self, vm: &mut Vm, why: StopReason) -> Resume {
        let frames = vm.debug_frames();
        let prog = vm.program().clone();
        let stack: Vec<(String, u32)> = frames
            .iter()
            .map(|f| {
                (
                    prog.funcs[f.func as usize].name.clone(),
                    vm.line_of(vm.frame_offset(f)),
                )
            })
            .collect();
        let locals = vm
            .frame_locals(&frames[0])
            .into_iter()
            .map(|(v, val)| (v.name, val))
            .collect();
        let mut seen = self.seen.lock().unwrap();
        let n = seen.len();
        seen.push(Seen {
            why,
            stack,
            locals,
            task: vm.current_task().is_some(),
        });
        self.plan.get(n).copied().unwrap_or(Resume::Continue)
    }
}

fn attach(vm: &mut Vm, src: &str, plan: Vec<Resume>) -> Arc<Mutex<Vec<Seen>>> {
    let seen = Arc::new(Mutex::new(Vec::new()));
    vm.attach_debugger(
        Box::new(Script {
            seen: seen.clone(),
            plan,
        }),
        src,
    );
    seen
}

fn vm_of(src: &str) -> Vm {
    let prog = compile_source(src, &[]).unwrap_or_else(|d| {
        panic!("{}", gobo_core::render_diagnostics("t", src, &d));
    });
    Vm::new(Arc::new(prog), vec![], Limits::default()).unwrap()
}

fn call(vm: &mut Vm, name: &str, args: &[u64]) -> Result<i64, ScriptError> {
    let id = vm.program().func_index(name).unwrap();
    let mut ret = [0u64];
    unsafe { vm.call(std::ptr::null_mut(), id, args, &mut ret)? };
    Ok(ret[0] as i64)
}

// line 1 is the first line of the text
const SRC: &str = "fn add(a: int, b: int) -> int {
    let s = a + b
    s * 2
}
fn main(x: int) -> int {
    let y = add(x, 1)
    let z = y + 10
    z
}
";

fn val<'a>(v: &'a [(String, Value)], n: &str) -> &'a Value {
    &v.iter()
        .find(|(k, _)| k == n)
        .unwrap_or_else(|| panic!("no {n}: {v:?}"))
        .1
}

#[test]
fn a_breakpoint_stops_with_the_stack_and_the_locals() {
    let mut vm = vm_of(SRC);
    let seen = attach(&mut vm, SRC, vec![]);
    assert_eq!(vm.set_breakpoints(&[7]), vec![Some(7)]);
    assert_eq!(call(&mut vm, "main", &[5]).unwrap(), 22);
    let s = seen.lock().unwrap();
    assert_eq!(s.len(), 1);
    assert_eq!(s[0].why, StopReason::Breakpoint);
    assert_eq!(s[0].stack, vec![("main".to_string(), 7)]);
    assert_eq!(val(&s[0].locals, "x"), &Value::Int(5));
    assert_eq!(val(&s[0].locals, "y"), &Value::Int(12));
    // `z` is not in scope yet
    assert!(
        !s[0].locals.iter().any(|(n, _)| n == "z"),
        "{:?}",
        s[0].locals
    );
}

#[test]
fn a_breakpoint_on_a_line_without_code_moves_to_the_next_line() {
    let src = "fn f(x: int) -> int {\n\n    // a comment\n    x + 1\n}\n";
    let mut vm = vm_of(src);
    let _seen = attach(&mut vm, src, vec![]);
    assert_eq!(
        vm.set_breakpoints(&[2, 4, 40]),
        vec![Some(4), Some(4), None]
    );
}

#[test]
fn step_in_over_and_out() {
    // stop at line 6 (the call), step in -> line 2 of add, over -> 3, out -> line 7 of main
    let mut vm = vm_of(SRC);
    let seen = attach(
        &mut vm,
        SRC,
        vec![Resume::StepIn, Resume::StepOver, Resume::StepOut],
    );
    vm.set_breakpoints(&[6]);
    assert_eq!(call(&mut vm, "main", &[5]).unwrap(), 22);
    let s = seen.lock().unwrap();
    let at: Vec<(String, u32)> = s.iter().map(|x| x.stack[0].clone()).collect();
    assert_eq!(
        at,
        vec![
            ("main".to_string(), 6),
            ("add".to_string(), 2),
            ("add".to_string(), 3),
            ("main".to_string(), 7)
        ],
        "{s:#?}"
    );
    assert_eq!(s[1].stack.len(), 2); // add called from main
    assert_eq!(val(&s[1].locals, "a"), &Value::Int(5));
    assert_eq!(val(&s[2].locals, "s"), &Value::Int(6));
    assert_eq!(s[3].why, StopReason::Step);
}

#[test]
fn step_over_a_call_does_not_stop_inside_it() {
    let mut vm = vm_of(SRC);
    let seen = attach(&mut vm, SRC, vec![Resume::StepOver, Resume::StepOver]);
    vm.set_breakpoints(&[6]);
    call(&mut vm, "main", &[1]).unwrap();
    let s = seen.lock().unwrap();
    let lines: Vec<u32> = s.iter().map(|x| x.stack[0].1).collect();
    assert_eq!(lines, vec![6, 7, 8]);
    assert!(s.iter().all(|x| x.stack.len() == 1));
}

#[test]
fn a_loop_hits_its_breakpoint_every_time() {
    let src = "fn f() -> int {\n    var n = 0\n    var i = 0\n    while i < 5 {\n        n += i\n        i += 1\n    }\n    n\n}\n";
    let mut vm = vm_of(src);
    let seen = attach(&mut vm, src, vec![]);
    vm.set_breakpoints(&[5]);
    assert_eq!(call(&mut vm, "f", &[]).unwrap(), 10);
    let s = seen.lock().unwrap();
    assert_eq!(s.len(), 5);
    let ns: Vec<Value> = s.iter().map(|x| val(&x.locals, "n").clone()).collect();
    assert_eq!(
        ns,
        [0, 0, 1, 3, 6].map(Value::Int).to_vec(),
        "n before each iteration's line 5"
    );
}

#[test]
fn a_trap_stops_at_the_faulting_line_when_exception_breakpoints_are_on() {
    let src = "fn f(d: int) -> int {\n    let a = 10\n    a / d\n}\n";
    let mut vm = vm_of(src);
    let seen = attach(&mut vm, src, vec![]);
    vm.set_break_on_trap(true);
    let e = call(&mut vm, "f", &[0]).unwrap_err();
    assert_eq!(e.trap(), Some(Trap::DivByZero));
    {
        let s = seen.lock().unwrap();
        assert_eq!(s.len(), 1);
        assert!(matches!(s[0].why, StopReason::Trap(Trap::DivByZero, _)));
        assert_eq!(s[0].stack[0], ("f".to_string(), 3));
        assert_eq!(val(&s[0].locals, "d"), &Value::Int(0));
    }
    // with the option off a trap is just an error
    vm.set_break_on_trap(false);
    assert!(call(&mut vm, "f", &[0]).is_err());
    assert_eq!(seen.lock().unwrap().len(), 1);
}

#[test]
fn heap_values_show_as_values() {
    let src = "struct P { name: string, hp: int }\nfn f(x: int) -> int {\n    let p = P { name: \"shade\", hp: x }\n    let xs = [1, 2, 3]\n    let s = \"hi\"\n    p.hp + xs[0]\n}\n";
    let mut vm = vm_of(src);
    let seen = attach(&mut vm, src, vec![]);
    vm.set_breakpoints(&[6]);
    assert_eq!(call(&mut vm, "f", &[7]).unwrap(), 8);
    let s = seen.lock().unwrap();
    assert_eq!(
        val(&s[0].locals, "p"),
        &Value::Struct(vec![
            ("name".into(), Value::Str("shade".into())),
            ("hp".into(), Value::Int(7))
        ])
    );
    assert_eq!(
        val(&s[0].locals, "xs"),
        &Value::List(vec![Value::Int(1), Value::Int(2), Value::Int(3)])
    );
    assert_eq!(val(&s[0].locals, "s"), &Value::Str("hi".into()));
}

#[test]
fn detaching_restores_the_fast_dispatcher() {
    let mut vm = vm_of(SRC);
    let before = vm.dispatch();
    let seen = attach(&mut vm, SRC, vec![]);
    vm.set_breakpoints(&[7]);
    call(&mut vm, "main", &[1]).unwrap();
    assert_eq!(seen.lock().unwrap().len(), 1);
    assert!(vm.debugger_attached());
    vm.detach_debugger();
    assert!(!vm.debugger_attached());
    assert_eq!(vm.dispatch(), before);
    call(&mut vm, "main", &[1]).unwrap();
    assert_eq!(seen.lock().unwrap().len(), 1, "no stop after the detach");
}

// ---- tasks --------------------------------------------------------------------------------

struct NoInstance;
impl TaskHost for NoInstance {
    fn enter(&mut self, _owner: u64) -> Option<(*mut u64, usize)> {
        Some((std::ptr::null_mut(), 0))
    }
    fn leave(&mut self, _owner: u64, _completed: bool) {}
    fn trapped(&mut self, _owner: u64, err: ScriptError) {
        panic!("a task trapped: {err}");
    }
}

const CORO: &str = "use time::wait\n\ncoro fn brain(n: int) {\n    let a = n + 1\n    wait(1.0)\n    let b = a + 1\n    wait(1.0)\n    let c = b + 1\n}\ncoro fn run() {\n    brain(10)\n}\n";

fn frame(vm: &mut Vm, host: &mut NoInstance, dt: f64) {
    vm.begin_task_frame(dt);
    unsafe { vm.run_tasks(std::ptr::null_mut(), host) };
}

#[test]
fn a_suspended_task_has_a_stack_and_locals() {
    let mut vm = vm_of(CORO);
    let _seen = attach(&mut vm, CORO, vec![]);
    let run = vm.program().func_index("run").unwrap();
    let t = vm.spawn_task(run, 1).unwrap();
    let mut host = NoInstance;
    frame(&mut vm, &mut host, 0.25);
    let prog = vm.program().clone();
    let st = vm.task_stack(t).expect("the task is alive");
    // innermost first: brain (waiting at line 3), then run (the call at line 9)
    let lines: Vec<(String, u32)> = st
        .frames
        .iter()
        .map(|f| {
            (
                prog.funcs[f.func as usize].name.clone(),
                vm.line_of(prog.funcs[f.func as usize].spans[f.pc as usize]),
            )
        })
        .collect();
    assert_eq!(
        lines,
        vec![("brain".to_string(), 5), ("run".to_string(), 11)]
    );
    let locals = st.locals(&prog, &st.frames[0]);
    let by: Vec<(String, Value)> = locals.into_iter().map(|(v, x)| (v.name, x)).collect();
    assert_eq!(val(&by, "n"), &Value::Int(10));
    assert_eq!(val(&by, "a"), &Value::Int(11));
}

#[test]
fn a_breakpoint_inside_a_coroutine_and_a_step_over_a_wait_ends_on_the_next_line() {
    let mut vm = vm_of(CORO);
    // stop at line 2, step over -> line 3 (the wait), step over: the wait suspends the task and
    // the step ends at line 4 when that task resumes, then 5
    let seen = attach(
        &mut vm,
        CORO,
        vec![Resume::StepOver, Resume::StepOver, Resume::StepOver],
    );
    vm.set_breakpoints(&[4]);
    let run = vm.program().func_index("run").unwrap();
    vm.spawn_task(run, 1).unwrap();
    let mut host = NoInstance;
    frame(&mut vm, &mut host, 0.5);
    {
        let s = seen.lock().unwrap();
        let lines: Vec<u32> = s.iter().map(|x| x.stack[0].1).collect();
        assert_eq!(lines, vec![4, 5], "{s:#?}");
        assert!(s[0].task);
        assert_eq!(s[0].stack[1], ("run".to_string(), 11));
    }
    // 1.0 s wait: not due after another 0.25 s: nothing runs, nothing stops
    frame(&mut vm, &mut host, 0.25);
    assert_eq!(seen.lock().unwrap().len(), 2);
    for _ in 0..4 {
        frame(&mut vm, &mut host, 0.5);
    }
    let s = seen.lock().unwrap();
    let lines: Vec<u32> = s.iter().map(|x| x.stack[0].1).collect();
    assert_eq!(lines, vec![4, 5, 6, 7], "{s:#?}");
    assert_eq!(val(&s[2].locals, "a"), &Value::Int(11));
    assert_eq!(val(&s[3].locals, "b"), &Value::Int(12));
}

#[test]
fn pausing_a_waiting_task_stops_it_when_it_next_runs() {
    let mut vm = vm_of(CORO);
    let seen = attach(&mut vm, CORO, vec![]);
    let run = vm.program().func_index("run").unwrap();
    let t = vm.spawn_task(run, 1).unwrap();
    let mut host = NoInstance;
    frame(&mut vm, &mut host, 0.25); // the task runs to its first wait
    assert!(seen.lock().unwrap().is_empty());
    vm.break_task_on_resume(t);
    frame(&mut vm, &mut host, 0.25);
    assert!(seen.lock().unwrap().is_empty(), "still waiting: not due");
    frame(&mut vm, &mut host, 1.0); // due: stops at its first instruction after the wait
    let s = seen.lock().unwrap();
    assert_eq!(s.len(), 1);
    assert_eq!(s[0].why, StopReason::Pause);
    assert!(s[0].task);
    assert_eq!(s[0].stack[0].0, "brain");
}

#[test]
fn a_global_pause_stops_the_next_instruction_that_runs() {
    let mut vm = vm_of(SRC);
    let seen = attach(&mut vm, SRC, vec![]);
    vm.pause_handle()
        .unwrap()
        .store(true, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(call(&mut vm, "main", &[1]).unwrap(), 14);
    let s = seen.lock().unwrap();
    assert_eq!(s.len(), 1);
    assert_eq!(s[0].why, StopReason::Pause);
}

#[test]
fn a_prelude_function_is_never_stepped_into() {
    // `math::approach` is in the prelude: its spans are not the user's lines
    let src = "fn f(x: float) -> float {\n    math::approach(x, 1.0, 5.0)\n}\nuse math\n";
    let mut vm = vm_of(src);
    let seen = attach(
        &mut vm,
        src,
        vec![Resume::StepIn, Resume::StepIn, Resume::StepIn],
    );
    vm.set_breakpoints(&[2]);
    let r = call(&mut vm, "f", &[2.5f64.to_bits()]).unwrap();
    assert_eq!(f64::from_bits(r as u64), 1.0);
    let s = seen.lock().unwrap();
    assert!(
        s.iter().all(|x| x.stack.iter().all(|(f, _)| f == "f")),
        "{s:#?}"
    );
}
