//! Front-end throughput: lex + parse + lossless tree + AST + check + compile + verify, in
//! lines per second, on a generated 2,000-line module (proposal §13 B0 mentions 200k lines/s).
//! Run: `CARGO_INCREMENTAL=0 cargo bench -p gobo-bench --bench frontend`
use gobo_bench::sources::{Lang, nbody_arrays};
use gobo_bench::{measure, ms};
use gobo_core::verify::verify;

/// ~`lines` lines of realistic code: structs, Vec3 math, loops, calls.
fn generate(lines: usize) -> String {
    let mut s = String::from(
        "use math::Vec3\n\nstruct Body { pos: Vec3, vel: Vec3, mass: float, hits: int }\n",
    );
    let mut i = 0;
    while s.lines().count() < lines {
        s += &format!(
            "use math::Vec3\nfn step_{i}(var b: Body, dt: float) {{\n    // integrate\n    b.pos = b.pos + b.vel * dt\n    b.vel = b.vel * 0.99 - Vec3::new(0, 9.8, 0) * dt\n    if b.pos.y < 0.0 {{\n        b.pos.y = -b.pos.y\n        b.vel.y = -b.vel.y * 0.8\n        b.hits += 1\n    }}\n}}\n\n\
             fn energy_{i}(b: Body) -> float {{\n    var e = 0.5 * b.mass * dot(b.vel, b.vel)\n    var k = 0\n    while k < 3 {{\n        e += b.mass * 9.8 * b.pos.y\n        k += 1\n    }}\n    e\n}}\n\n"
        );
        i += 1;
    }
    s
}

fn main() {
    println!("# front-end throughput\n");
    let mut rows = Vec::new();
    for lines in [200usize, 2_000, 20_000] {
        let src = generate(lines);
        let n = src.lines().count();
        let lex = measure(3, 21, || {
            let mut d = Vec::new();
            gobo_syntax::lexer::lex(&src, &mut d).len()
        })
        .min;
        let parse = measure(3, 21, || gobo_syntax::parser::parse(&src).events.len()).min;
        let tree = measure(3, 21, || gobo_syntax::parse_module(&src).tree.len()).min;
        let check = {
            let parsed = gobo_syntax::parse_module(&src);
            assert!(
                parsed.diagnostics.is_empty(),
                "{:?}",
                parsed.diagnostics.first()
            );
            measure(3, 21, || {
                gobo_core::check::check(&parsed.module, &[]).is_ok()
            })
            .min
        };
        let full = measure(3, 21, || {
            gobo_core::compile_source(&src, &[]).unwrap().funcs.len()
        })
        .min;
        let prog = gobo_core::compile_source(&src, &[]).unwrap();
        let verify_t = measure(3, 21, || verify(&prog).is_ok()).min;
        let lps = n as f64 / full.as_secs_f64();
        println!(
            "{n:>6} lines ({:>7} bytes): lex {:>7.3} ms | lex+parse {:>7.3} ms | +tree+ast {:>7.3} ms | check {:>7.3} ms | verify {:>7.3} ms | whole pipeline {:>7.3} ms = {:>9.0} lines/s",
            src.len(),
            ms(lex),
            ms(parse),
            ms(tree),
            ms(check),
            ms(verify_t),
            ms(full),
            lps
        );
        rows.push((
            n,
            src.len(),
            ms(lex),
            ms(parse),
            ms(tree),
            ms(check),
            ms(verify_t),
            ms(full),
            lps,
        ));
    }
    // a real program: the n-body benchmark
    let nb = nbody_arrays(Lang::Gobo);
    let t = measure(3, 21, || {
        gobo_core::compile_source(&nb, &[]).unwrap().funcs.len()
    })
    .min;
    println!(
        "\nnbody arrays ({} lines): whole pipeline {:.3} ms",
        nb.lines().count(),
        ms(t)
    );
    println!("\n## markdown\n");
    println!(
        "| lines | bytes | lex (ms) | lex+parse (ms) | +tree+AST (ms) | check (ms) | verify (ms) | whole pipeline (ms) | lines/s |"
    );
    println!("|---:|---:|---:|---:|---:|---:|---:|---:|---:|");
    for r in &rows {
        println!(
            "| {} | {} | {:.3} | {:.3} | {:.3} | {:.3} | {:.3} | {:.3} | {:.0} |",
            r.0, r.1, r.2, r.3, r.4, r.5, r.6, r.7, r.8
        );
    }
}
