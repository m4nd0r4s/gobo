//! Deterministic fuzzing that runs in the normal test suite (no nightly needed): mutated sources
//! through the whole front end, structured stress inputs (deep nesting, long chains, huge
//! literals), random bytecode through the verifier and, when it verifies, through the VM. The
//! libFuzzer targets in `fuzz/` explore the same entry points with coverage guidance.
//! Run in release (`cargo test --release`): a debug build uses much more native stack.
use gobo_core::bytecode::*;
use gobo_core::schema::type_table;
use gobo_core::ty::Ty;
use gobo_core::verify::verify;
use gobo_core::vm::{Dispatch, Limits, Vm};
use gobo_core::{PRELUDE, compile_source};
use std::sync::Arc;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
    fn chance(&mut self, pct: u64) -> bool {
        self.next() % 100 < pct
    }
}

const NEW_SYNTAX: &str = r#"
use ecs::Entity
use math::Vec3
use editor::@test
enum Mood { Idle, Chasing(target: Entity), Searching { last_seen: Vec3 } }
trait Show { fn show(self) -> string }
struct P { x: int, tag: (int, string) }
impl Show for P { fn show(self) -> string { "p{self.x}" } }
fn pick<T: Ord>(a: T, b: T) -> T { if a > b { a } else { b } }
fn parse(n: int) -> Result<int, string> { if n < 0 { Err("neg") } else { Ok(n) } }
fn go(m: Mood, xs: [int]) -> Result<int, string> {
    let f = |x: int| x * 2 + pick(1, 2)
    var seen: Set<int> = {}
    var counts: Map<string, int> = { "a": 1 }
    for (k, v) in counts { seen.insert(v) }
    counts["b"] += 1
    let n = parse(f(xs[0]))?
    match m {
        Mood::Idle => Ok(n),
        Mood::Chasing(e) if n > 1 => Ok(n + 1),
        Mood::Searching { last_seen, .. } => Ok(last_seen.x as int),
        _ => Err("x"),
    }
}
@test("t") fn t() { assert_eq(pick(1, 2), 2) }
"#;

const SEEDS: [&str; 10] = [
    NEW_SYNTAX,
    include_str!("../../gobo-syntax/tests/corpus/l4b.gobo"),
    include_str!("../../gobo-syntax/tests/corpus/l3.gobo"),
    include_str!("../../gobo-syntax/tests/corpus/l2.gobo"),
    include_str!("../../gobo-syntax/tests/corpus/weapon.gobo"),
    include_str!("../../gobo-syntax/tests/corpus/trees.gobo"),
    include_str!("../../gobo-syntax/tests/corpus/strings.gobo"),
    include_str!("../../gobo-syntax/tests/corpus/recover.gobo"),
    PRELUDE,
    "use math::Vec3\n\nstruct P { pos: Vec3, w: float }\nfn f(xs: [P], n: int) -> float { var s = 0.0\n for p in xs { s += p.w }\n while n > 0 { n -= 1 }\n s }",
];

const TOKENS: &[&str] = &[
    "use asset \"materials/crystal.mat.ron\" as crystal",
    "use asset \"",
    "use asset ",
    " as ",
    "crystal::Instance",
    "beam_hit::Hit",
    "beam_hit::Params { intensity: 1.0 }",
    "coro ",
    "coro fn ",
    "coro run() {",
    "race {",
    "all {",
    "wait(0.5)",
    "wait_frames(2)",
    "yield_frame()",
    "next_frame()",
    "wait_until(|| x)",
    "tween(p, 1.0, 2.0, ease::linear)",
    "tween_from(p, 0.0, 1.0, 2.0, Ease::Smooth)",
    "ease::in_out_cubic",
    "@reload(finish)",
    "@reload(abort)",
    "e.get<Health>()",
    "e.has<Health>()",
    "res<Score>()",
    "insert_res(Score {})",
    "behaviour ",
    "component ",
    "event ",
    "message ",
    "system ",
    "on update(dt: float) {",
    "on event(e: Interacted) {",
    "on change(h: Health, of: owner) {",
    "requires ",
    "query<mut Health, Regen>(without: Regen)",
    "removed<Regen>()",
    "?=",
    "loop {",
    "break",
    "continue",
    "while let Some(x) = y {",
    "let (a, b) = ",
    " else {",
    "self.entity.pos",
    "insert(e, Dead {})",
    "match ",
    "=>",
    "enum ",
    "|x| ",
    "|| ",
    "::",
    "..=",
    "impl ",
    "trait ",
    "use a::{b}",
    "test \"t\" {",
    "Ok(",
    "Err(",
    "(1, 2)",
    "{ \"a\": 1 }",
    "<T: Ord>",
    "Map<string, int>",
    "x?",
    "_ => ",
    ".0",
    "{",
    "}",
    "(",
    ")",
    "[",
    "]",
    "\"",
    "\"{",
    "}\"",
    "@",
    "@range(1,2)",
    "fn ",
    "struct ",
    "data ",
    "validate ",
    "let ",
    "var ",
    "if let Some(x) = ",
    "for x in ",
    "in ",
    "export ",
    "??",
    "?",
    "..",
    ":",
    ",",
    "=",
    "->",
    "\n",
    " ",
    "//",
    "///",
    "none",
    "Some(",
    "0x",
    "1e999",
    "99999999999999999999",
    "\\",
    "\\n",
    "é",
];

fn mutate(src: &str, rng: &mut Rng) -> String {
    let mut b: Vec<u8> = src.as_bytes().to_vec();
    for _ in 0..1 + rng.below(4) {
        if b.is_empty() {
            b.extend_from_slice(b"fn");
        }
        let at = rng.below(b.len());
        match rng.below(6) {
            0 => {
                let end = (at + rng.below(24)).min(b.len());
                b.drain(at..end);
            }
            1 => {
                let end = (at + rng.below(40)).min(b.len());
                let chunk = b[at..end].to_vec();
                b.splice(at..at, chunk);
            }
            2 | 3 => {
                let t = TOKENS[rng.below(TOKENS.len())].as_bytes();
                b.splice(at..at, t.iter().copied());
            }
            4 => b[at] = (32 + rng.below(95)) as u8,
            _ => b.truncate(at),
        }
    }
    String::from_utf8_lossy(&b).into_owned()
}

/// Run the whole pipeline on `src`; a panic is a bug.
fn pipeline(src: &str) {
    let r = std::panic::catch_unwind(|| {
        // the check that keeps going (the language server's) must survive whatever parses
        let parsed = gobo_syntax::parse_module(src);
        let a = gobo_core::analysis::analyze(&parsed, None, &[], true);
        let _ = gobo_core::analysis::analyze(&parsed, None, &[], false);
        for (sp, _) in &a.trace.exprs {
            assert!(sp.start <= sp.end && sp.end as usize <= src.len(), "{sp:?}");
        }
        for d in &a.diagnostics {
            assert!(d.span.start <= d.span.end, "{:?}", d.span);
        }
        // `use asset`: with a provider, without one, and with a provider that has nothing
        let demo = gobo_core::assets::TestAssets::demo();
        let b = gobo_core::analysis::analyze_with_assets(&parsed, None, &[], true, Some(&demo));
        // (a user type named like a prelude type makes the *prelude's* diagnostics carry prelude
        // offsets, a known limit; the invariant checked here is for the generated asset text)
        let words: Vec<&str> = src
            .split(|c: char| !(c.is_alphanumeric() || c == '_'))
            .filter(|w| !w.is_empty())
            .collect();
        let shadows_primitive = words.windows(2).any(|w| {
            matches!(w[0], "struct" | "enum" | "data" | "trait")
                && matches!(w[1], "float" | "int" | "bool" | "string")
        });
        if src.contains("use asset") && !shadows_primitive {
            for d in &b.diagnostics {
                assert!(
                    d.span.start <= d.span.end && d.span.start as usize <= src.len(),
                    "a diagnostic outside the file: {d:?}"
                );
            }
        }
        let _ = gobo_core::check_source_assets(src, None, &[], true, Some(&demo));
        let _ = gobo_core::check_source_assets(src, None, &[], true, None);
        let _ = type_table("fuzz", src, &[]);
        if let Ok(p) = compile_source(src, &[]) {
            // a program the compiler emits must verify (the compiler and verifier agree)
            assert!(
                verify(&p).is_ok(),
                "the compiler emitted bytecode the verifier rejects"
            );
        }
    });
    if r.is_err() {
        let shown: String = src.chars().take(2000).collect();
        panic!("the pipeline panicked on:\n{shown}");
    }
}

#[test]
fn mutated_sources_never_panic() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for i in 0..60_000 {
        let seed = SEEDS[i % SEEDS.len()];
        pipeline(&mutate(seed, &mut rng));
    }
}

#[test]
fn random_bytes_never_panic() {
    let mut rng = Rng(0xDEAD_BEEF_1234_5678);
    for _ in 0..20_000 {
        let n = rng.below(200);
        let bytes: Vec<u8> = (0..n).map(|_| rng.below(256) as u8).collect();
        pipeline(&String::from_utf8_lossy(&bytes));
    }
}

/// Deep nesting and long chains, around and far beyond the front end's limits. The stack of the
/// test thread is deliberately small (1 MiB in release, 8 MiB in debug builds, whose frames are
/// several times larger): the limits must hold on a small stack.
#[test]
fn deep_and_long_inputs_are_refused_not_crashed() {
    let t = std::thread::Builder::new()
        .stack_size(if cfg!(debug_assertions) {
            8 << 20
        } else {
            1 << 20
        })
        .spawn(|| {
            for n in [10usize, 60, 100, 127, 128, 129, 130, 200, 1000, 20_000] {
                let cases = [
                    format!("fn f() -> int {{ {}1{} }}", "(".repeat(n), ")".repeat(n)),
                    format!("fn f() {{ {}{} }}", "{ ".repeat(n), "}".repeat(n)),
                    format!("fn f() -> int {{ {}1{} }}", "[".repeat(n), "]".repeat(n)),
                    format!("fn f() -> int {{ {}1 }}", "-".repeat(n)),
                    format!("fn f() -> int {{ {}1 }}", "not ".repeat(n)),
                    format!("fn f() -> int {{ 1{} }}", " + 1".repeat(n)),
                    format!("fn f(x: int) -> int {{ x{} }}", ".a".repeat(n)),
                    format!("fn f() -> int {{ f{} }}", "()".repeat(n)),
                    format!(
                        "fn f() -> int {{ {}1{} }}",
                        "if true { ".repeat(n),
                        " } else { 0 }".repeat(n)
                    ),
                    format!("fn f(x: int?) -> int {{ x{} }}", " ?? 1".repeat(n)),
                    format!(
                        "fn f() -> string {{ \"{}\" }}",
                        "{1 + \"".repeat(n.min(300))
                    ),
                    format!("struct A {{ x: {}int{} }}", "[".repeat(n), "]".repeat(n)),
                    format!("struct A {{ x: int{} }}", "?".repeat(n)),
                    "@".repeat(n),
                    format!("data D {{ {} }}", "@a ".repeat(n)),
                    format!(
                        "fn f(x: int) -> int {{ {}0{} }}",
                        "match x { 0 => ".repeat(n),
                        ", _ => 1 }".repeat(n)
                    ),
                    format!("fn f() -> int {{ {}1 }}", "|x| ".repeat(n)),
                    format!("fn f() -> int {{ {}1{} }}", "(1, ".repeat(n), ")".repeat(n)),
                    format!(
                        "fn f() -> int {{ {}1{} }}",
                        "{ \"a\": ".repeat(n),
                        " }".repeat(n)
                    ),
                    format!("fn f() -> int {{ 1{} }}", "?".repeat(n)),
                    format!(
                        "fn f(x: {}int{}) {{ }}",
                        "fn(".repeat(n),
                        ") -> int".repeat(n)
                    ),
                    format!(
                        "fn f(x: int) -> int {{ match x {{ {}0{} => 1 }} }}",
                        "(".repeat(n),
                        ")".repeat(n)
                    ),
                    format!("enum E {{ A({}int{}) }}", "(".repeat(n), ", int)".repeat(n)),
                ];
                for (k, c) in cases.iter().enumerate() {
                    let t0 = std::time::Instant::now();
                    pipeline(c);
                    if t0.elapsed().as_millis() > 200 {
                        eprintln!("slow: n={n} case={k}: {} ms", t0.elapsed().as_millis());
                    }
                }
            }
        })
        .unwrap();
    t.join().expect("a deep input crashed the front end");
}

// ---- random bytecode ---------------------------------------------------------------------

const PRIM: u16 = 16;
const RC_LOCALS: u16 = 4;

fn rand_func(rng: &mut Rng, name: &str, nfuncs: usize) -> Function {
    let n = 2 + rng.below(30);
    let mut code = Vec::with_capacity(n);
    for _ in 0..n - 1 {
        let op = Op::ALL[rng.below(Op::COUNT)];
        let small = |rng: &mut Rng, lim: usize| {
            if rng.chance(92) {
                rng.below(lim) as u8
            } else {
                rng.below(256) as u8
            }
        };
        let (a, b, c) = (
            small(rng, PRIM as usize),
            small(rng, PRIM as usize),
            small(rng, PRIM as usize),
        );
        let ins = match op {
            Op::Jmp | Op::JmpT | Op::JmpF | Op::JmpNull | Op::JmpNotNull => {
                let off = rng.below(9) as i16 - 4;
                abx(op, small(rng, PRIM as usize), off as u16)
            }
            Op::LoadK | Op::LoadI | Op::StrK => abx(op, a, rng.below(3) as u16),
            Op::Call => abx(op, a, rng.below(nfuncs) as u16),
            Op::CallHost => abx(op, a, rng.below(2) as u16),
            _ => {
                // rc operands are small too: the rc file has RC_LOCALS registers
                let r = |rng: &mut Rng| small(rng, RC_LOCALS as usize + 1);
                match op {
                    Op::ListNewP
                    | Op::ListNewR
                    | Op::RcClear
                    | Op::RcUnique
                    | Op::RcRet
                    | Op::ObjNew => abc(op, r(rng), small(rng, 5), small(rng, 5)),
                    Op::RcCopy | Op::RcMove | Op::UnwrapR => abc(op, r(rng), r(rng), c),
                    Op::ListLen | Op::StrLen | Op::IsNull => abc(op, a, r(rng), c),
                    Op::ListPushR
                    | Op::ObjInitR
                    | Op::ObjSetR
                    | Op::ObjPut
                    | Op::ListSetR
                    | Op::ListPutR
                    | Op::StrCat => abc(op, r(rng), small(rng, 5), r(rng)),
                    Op::ListGetR | Op::ListTake | Op::ObjGetR | Op::ObjTake => {
                        abc(op, r(rng), r(rng), small(rng, 5))
                    }
                    Op::ObjGetP => abc(op, a, r(rng), small(rng, 5)),
                    Op::ListGetP => abc(op, a, r(rng), c),
                    Op::ListPushP | Op::ListSetP => abc(op, r(rng), b, c),
                    Op::ObjInitP | Op::ObjSetP => abc(op, r(rng), small(rng, 5), c),
                    Op::StrEq => abc(op, a, r(rng), r(rng)),
                    Op::StrFromI | Op::StrFromF | Op::StrFromB => abc(op, r(rng), b, c),
                    Op::RcArg => abc(op, small(rng, 5), r(rng), c),
                    Op::MoveN => abc(op, a, b, small(rng, 6)),
                    // maps, sets, closures and panics: rc and prim operands in any order, so some
                    // combinations verify and run
                    Op::MapNew
                    | Op::MapSetPP
                    | Op::MapSetPR
                    | Op::MapSetRP
                    | Op::MapSetRR
                    | Op::SetAddP
                    | Op::SetAddR
                    | Op::MapGetPP
                    | Op::MapGetPR
                    | Op::MapGetRP
                    | Op::MapGetRR
                    | Op::MapHasP
                    | Op::MapHasR
                    | Op::MapRemoveP
                    | Op::MapRemoveR
                    | Op::MapLen
                    | Op::MapKeys
                    | Op::MapValues
                    | Op::CallClosure
                    | Op::Panic => {
                        let pick = |rng: &mut Rng| {
                            if rng.chance(50) {
                                r(rng)
                            } else {
                                small(rng, PRIM as usize)
                            }
                        };
                        abc(op, pick(rng), pick(rng), pick(rng))
                    }
                    _ => abc(op, a, b, c),
                }
            }
        };
        code.push(ins);
    }
    code.push(abc(Op::Ret, 0, 0, 0));
    let len = code.len();
    Function {
        name: name.into(),
        code,
        consts: vec![rng.next(), rng.next(), 3],
        spans: vec![0; len],
        param_tys: vec![],
        ret_ty: Ty::Unit,
        ret_rc: false,
        param_slots: 0,
        ret_slots: 0,
        prim_regs: PRIM,
        rc_params: 0,
        rc_locals: RC_LOCALS,
        rc_regs: RC_LOCALS + 4,
        closure_sig: None,
        may_yield: false,
        self_stride: 0,
        locals: vec![],
    }
}

#[test]
fn random_bytecode_is_verified_or_rejected_and_verified_code_cannot_crash_the_vm() {
    let mut rng = Rng(0x0123_4567_89AB_CDEF);
    let (mut accepted, mut rejected, mut leaks) = (0u32, 0u32, 0u32);
    for _ in 0..60_000 {
        let nf = 1 + rng.below(3);
        let prog = Program {
            funcs: (0..nf)
                .map(|i| rand_func(&mut rng, &format!("f{i}"), nf))
                .collect(),
            host: vec![],
            structs: vec![],
            tab: Default::default(),
            strings: vec!["a".into(), "bc".into()],
            ecs: Default::default(),
            asset_deps: vec![],
            prelude_fns: 0,
        };
        let r = std::panic::catch_unwind(|| verify(&prog));
        let ok = match r {
            Ok(v) => v.is_ok(),
            Err(_) => panic!("the verifier panicked on {prog:?}"),
        };
        if !ok {
            rejected += 1;
            continue;
        }
        accepted += 1;
        for d in [Dispatch::Match, Dispatch::Threaded] {
            let live_before = gobo_core::vm::live_objects();
            let limits = Limits {
                fuel: 3_000,
                max_depth: 32,
                prim_slots: 2048,
                rc_slots: 128,
                heap_bytes: 16 << 20,
            };
            let mut vm =
                Vm::new(Arc::new(prog.clone()), vec![], limits).expect("verified code loads");
            vm.set_dispatch(d);
            // a trap is fine; a crash or a panic is the bug this test exists to find
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
                let _ = vm.call(std::ptr::null_mut(), 0, &[], &mut []);
            }));
            assert!(r.is_ok(), "the VM panicked on verified code: {prog:?}");
            drop(vm);
            if gobo_core::vm::live_objects() != live_before {
                leaks += 1;
                if leaks == 1 {
                    eprintln!(
                        "first leaking program ({d:?}): {:?}",
                        prog.funcs[0]
                            .code
                            .iter()
                            .map(|w| (
                                Op::from_u8(*w as u8),
                                (*w >> 8) as u8,
                                (*w >> 16) as u8,
                                (*w >> 24) as u8
                            ))
                            .collect::<Vec<_>>()
                    );
                }
                gobo_core::vm::reset_live_objects(live_before);
            }
        }
    }
    eprintln!("random bytecode: {accepted} verified and run, {rejected} rejected, {leaks} leaked");
    assert!(
        accepted > 500,
        "the generator should produce verifiable programs ({accepted})"
    );
}

/// The nesting limit (256) is no longer a stack-safety device: every stage continues on a fresh
/// stack segment every few levels (`gobo_syntax::stack`), so programs nested right up to the limit
/// compile and run even on a very small native stack.
#[test]
fn programs_nested_up_to_the_limit_compile_on_a_tiny_stack() {
    let t = std::thread::Builder::new()
        .stack_size(if cfg!(debug_assertions) {
            1 << 20
        } else {
            256 << 10
        })
        .spawn(|| {
            // the limit is 256 nesting levels; a block or a match costs two or three of them
            let n = 80usize;
            let cases: Vec<(String, i64)> = vec![
                (
                    format!("fn f() -> int {{ {}1{} }}", "(".repeat(n), ")".repeat(n)),
                    1,
                ),
                (
                    format!("fn f() -> int {{ {}1 {} }}", "{ ".repeat(n), "}".repeat(n)),
                    1,
                ),
                (
                    format!(
                        "fn f() -> int {{ {}1{} }}",
                        "if true { ".repeat(n),
                        " } else { 0 }".repeat(n)
                    ),
                    1,
                ),
                (
                    format!(
                        "fn f() -> int {{ {}1{} }}",
                        "match 1 { 1 => ".repeat(n),
                        ", _ => 0 }".repeat(n)
                    ),
                    1,
                ),
                ("fn f() -> int { let c = || 1; c() }".to_string(), 1),
                (
                    format!(
                        "fn f() -> int {{ {}1{}.0 }}",
                        "(".repeat(n / 2),
                        ", 2)".repeat(n / 2)
                    )
                    .replace(".0 }", " }"),
                    -1,
                ),
            ];
            for (src, want) in cases {
                match compile_source(&src, &[]) {
                    Ok(p) => {
                        if want == -1 {
                            continue;
                        }
                        let mut vm = Vm::new(Arc::new(p), vec![], Limits::default()).unwrap();
                        let id = vm.program().func_index("f").unwrap();
                        let mut ret = [0u64; 1];
                        unsafe { vm.call(std::ptr::null_mut(), id, &[], &mut ret).unwrap() };
                        assert_eq!(ret[0] as i64, want);
                    }
                    Err(d) => {
                        // a case may legitimately be a type error (tuples), never a limit error
                        assert!(
                            d.iter().all(|d| d.code != "E0010"),
                            "nesting {n} is within the limit: {:?}",
                            d[0].message
                        );
                    }
                }
            }
        })
        .unwrap();
    t.join()
        .expect("a program nested within the limit crashed the compiler");
}

/// The schema text a RON asset provider reads is untrusted too (it comes from the project): any
/// text is an `Err` or a provider, and a provider that is not what the script expects gives
/// diagnostics inside the file, never a panic.
#[test]
fn asset_schemas_from_hostile_text_never_panic() {
    const GOOD: &str = r#"(assets: {
    "materials/crystal.mat.ron": (kind: "material", instance: [(name: "glow", ty: "float", default: "0.0"), (name: "tint", ty: "Color")]),
    "vfx/beam_hit.vfx.ron": (kind: "vfx", params: [(name: "intensity", ty: "float", default: "1.0")], events: { "Hit": [(name: "energy", ty: "float")] }),
})"#;
    let script = include_str!("../../gobo-syntax/tests/corpus/l4b.gobo");
    let mut rng = Rng(0xA55E_7000_1234_5678);
    for _ in 0..4_000 {
        let schema = mutate(GOOD, &mut rng);
        let r = std::panic::catch_unwind(|| {
            if let Ok(p) = gobo_core::assets::RonAssets::from_text(&schema) {
                let parsed = gobo_syntax::parse_module(script);
                let a =
                    gobo_core::analysis::analyze_with_assets(&parsed, None, &[], true, Some(&p));
                for d in &a.diagnostics {
                    assert!(d.span.start as usize <= script.len(), "{d:?}");
                }
                let _ = gobo_core::compile_with_assets(script, "", &[], &p);
            }
        });
        assert!(r.is_ok(), "the asset provider panicked on:\n{schema}");
    }
}
