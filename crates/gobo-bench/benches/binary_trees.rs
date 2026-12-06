//! `binary-trees` (the Benchmarks Game algorithm) in Gobo against Lua 5.4: the L1 heap gate
//! (proposal B0: at most 1.3x Lua). Same algorithm in both languages: a stretch tree, a long-lived
//! tree, then trees of depth 4, 6, ... allocated and checked `2^(max - d + 4)` times.
//! Run: `CARGO_INCREMENTAL=0 cargo bench -p gobo-bench --bench binary_trees`
use gobo_bench::{measure, ms};
use gobo_core::compile_source;
use gobo_core::vm::{Dispatch, Limits, Vm};
use mlua::Lua;
use std::sync::Arc;

const GOBO: &str = r#"
struct Node { left: Node?, right: Node? }

fn bottom_up(depth: int) -> Node {
    if depth > 0 {
        Node { left: Some(bottom_up(depth - 1)), right: Some(bottom_up(depth - 1)) }
    } else {
        Node { left: none, right: none }
    }
}

fn check(t: Node) -> int {
    if let Some(l) = t.left {
        1 + check(l) + check(t.right.unwrap())
    } else {
        1
    }
}

fn pow2(k: int) -> int {
    var r = 1
    var i = 0
    while i < k { r = r * 2; i += 1 }
    r
}

fn run(n: int) -> int {
    let min_depth = 4
    let max_depth = if min_depth + 2 > n { min_depth + 2 } else { n }
    var total = check(bottom_up(max_depth + 1))
    let long_lived = bottom_up(max_depth)
    var d = min_depth
    while d <= max_depth {
        let iterations = pow2(max_depth - d + min_depth)
        var c = 0
        var i = 0
        while i < iterations {
            c += check(bottom_up(d))
            i += 1
        }
        total += c
        d += 2
    }
    total + check(long_lived)
}
"#;

const LUA: &str = r#"
local function bottom_up(depth)
  if depth > 0 then
    depth = depth - 1
    local left, right = bottom_up(depth), bottom_up(depth)
    return { left, right }
  else
    return { }
  end
end

local function check(tree)
  if tree[1] then return 1 + check(tree[1]) + check(tree[2]) else return 1 end
end

function run(n)
  local min_depth = 4
  local max_depth = min_depth + 2 > n and min_depth + 2 or n
  local total = check(bottom_up(max_depth + 1))
  local long_lived = bottom_up(max_depth)
  local d = min_depth
  while d <= max_depth do
    local iterations = 1 << (max_depth - d + min_depth)
    local c = 0
    for _ = 1, iterations do c = c + check(bottom_up(d)) end
    total = total + c
    d = d + 2
  end
  return total + check(long_lived)
end
"#;

/// The same arithmetic in Rust, to check both implementations.
fn reference(n: i64) -> i64 {
    let nodes = |d: i64| (1i64 << (d + 1)) - 1;
    let min_depth = 4;
    let max_depth = (min_depth + 2).max(n);
    let mut total = nodes(max_depth + 1);
    let mut d = min_depth;
    while d <= max_depth {
        total += (1i64 << (max_depth - d + min_depth)) * nodes(d);
        d += 2;
    }
    total + nodes(max_depth)
}

fn gobo_vm(d: Dispatch) -> Vm {
    let prog = compile_source(GOBO, &[])
        .unwrap_or_else(|e| panic!("{}", gobo_core::render_diagnostics("bt.gobo", GOBO, &e)));
    let mut vm = Vm::new(
        Arc::new(prog),
        vec![],
        Limits {
            fuel: i64::MAX,
            ..Limits::default()
        },
    )
    .unwrap();
    vm.set_dispatch(d);
    vm
}

fn gobo_run(vm: &mut Vm, n: i64) -> i64 {
    let id = vm.program().func_index("run").unwrap();
    let mut ret = [0u64];
    unsafe {
        vm.call(std::ptr::null_mut(), id, &[n as u64], &mut ret)
            .unwrap()
    };
    ret[0] as i64
}

fn main() {
    println!("# binary-trees: gobo vs lua 5.4 (min of runs, ms)\n");
    let mut rows = Vec::new();
    for n in [12i64, 14, 16] {
        let expect = reference(n);
        let mut gm = gobo_vm(Dispatch::Match);
        let mut gt = gobo_vm(Dispatch::Threaded);
        let lua = Lua::new();
        lua.load(LUA).exec().unwrap();
        let run: mlua::Function = lua.globals().get("run").unwrap();
        assert_eq!(gobo_run(&mut gm, n), expect);
        assert_eq!(gobo_run(&mut gt, n), expect);
        assert_eq!(run.call::<i64>(n).unwrap(), expect);
        let runs = if n >= 16 { 3 } else { 5 };
        let a = measure(1, runs, || gobo_run(&mut gm, std::hint::black_box(n))).min;
        let b = measure(1, runs, || gobo_run(&mut gt, std::hint::black_box(n))).min;
        let c = measure(1, runs, || {
            run.call::<i64>(std::hint::black_box(n)).unwrap()
        })
        .min;
        println!(
            "binary-trees n={n:<3} nodes {expect:>10} | match {:>9.2} ms | threaded {:>9.2} ms | lua54 {:>9.2} ms | match/lua {:>5.2}x | threaded/lua {:>5.2}x",
            ms(a),
            ms(b),
            ms(c),
            ms(a) / ms(c),
            ms(b) / ms(c)
        );
        rows.push((n, expect, ms(a), ms(b), ms(c)));
    }
    println!("\n## markdown\n");
    println!(
        "| n | nodes allocated and checked | Gobo match (ms) | Gobo threaded (ms) | Lua 5.4 (ms) | match / Lua | threaded / Lua |"
    );
    println!("|---:|---:|---:|---:|---:|---:|---:|");
    for (n, nodes, a, b, c) in rows {
        println!(
            "| {n} | {nodes} | {a:.1} | {b:.1} | {c:.1} | {:.2}x | {:.2}x |",
            a / c,
            b / c
        );
    }
}
