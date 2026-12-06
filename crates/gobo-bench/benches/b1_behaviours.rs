//! B1 (proposal §13): 10,000 behaviours, each running a small `on update` (move, a timer, one
//! component read), called in bulk from the dense instance arena in one VM entry. This is the
//! VM-only half; `spikes/bevy` measures the same inside a Bevy exclusive system.
//! Run: `CARGO_INCREMENTAL=0 cargo bench -p gobo-bench --bench b1_behaviours`
use gobo_bench::{measure, ms, ns_per};
use gobo_core::vm::{Dispatch, Limits};
use gobo_host::{Engine, Vec3};

struct World {
    wind: Vec3,
    reads: u64,
}
struct Api;

#[gobo_host::module(name = "world", ctx = World)]
impl Api {
    /// "One component read".
    pub fn wind(ctx: &mut World) -> Vec3 {
        ctx.reads += 1;
        ctx.wind
    }
}

const SRC: &str = "struct Mover { pos: Vec3, vel: Vec3, timer: float, hits: int }\n\
fn pure_update(var m: Mover, dt: float) {\n\
    m.pos = m.pos + m.vel * dt\n\
    m.timer += dt\n\
    if m.timer > 1.0 {\n\
        m.timer -= 1.0\n\
        m.hits += 1\n\
    }\n\
}\n\
fn read_update(var m: Mover, dt: float) {\n\
    m.pos = m.pos + (m.vel + wind()) * dt\n\
    m.timer += dt\n\
    if m.timer > 1.0 {\n\
        m.timer -= 1.0\n\
        m.hits += 1\n\
    }\n\
}\n\
fn empty_update(var m: Mover, dt: float) {\n}\n";

const STRIDE: usize = 6; // pos 2 + vel 2 + timer 1 + hits 1

fn arena(n: usize) -> Vec<u64> {
    let mut data = vec![0u64; n * STRIDE];
    for i in 0..n {
        let v = Vec3::new(1.0 + (i % 7) as f32, 0.5, -1.0);
        data[i * STRIDE + 2] = v.x.to_bits() as u64 | (v.y.to_bits() as u64) << 32;
        data[i * STRIDE + 3] = v.z.to_bits() as u64;
        data[i * STRIDE + 4] = (i as f64 * 0.0001).to_bits();
    }
    data
}

fn main() {
    let n = 10_000usize;
    println!(
        "# B1: {n} behaviours in a dense arena (stride {STRIDE} slots = {} bytes each)\n",
        STRIDE * 8
    );
    let mut rows = Vec::new();
    for d in [Dispatch::Match, Dispatch::Threaded] {
        let engine = Engine::<World>::new()
            .module(Api::module())
            .limits(Limits {
                fuel: i64::MAX,
                ..Limits::default()
            })
            .dispatch(d);
        let mut rt = engine.load(SRC).unwrap();
        let mut w = World {
            wind: Vec3::new(0.1, 0.0, 0.0),
            reads: 0,
        };
        let dt = [(1.0f64 / 60.0).to_bits()];
        for name in ["empty_update", "pure_update", "read_update"] {
            let fid = rt.vm().program().func_index(name).unwrap();
            let mut data = arena(n);
            // bulk: one VM entry for the whole array
            let t_bulk = measure(3, 31, || {
                rt.call_batch(&mut w, fid, &mut data, STRIDE, &dt).unwrap();
            })
            .min;
            // naive: one call per instance (copy in, run, copy out) through the typed-free path
            let mut data2 = arena(n);
            let vm = rt.vm_mut();
            let t_each = measure(3, 31, || {
                for inst in data2.chunks_exact_mut(STRIDE) {
                    let mut args = [0u64; STRIDE + 1];
                    args[..STRIDE].copy_from_slice(inst);
                    args[STRIDE] = dt[0];
                    // the function returns `()`: the instance comes back in the argument slots
                    unsafe {
                        vm.call_batch(&mut w as *mut World as *mut (), fid, inst, STRIDE, &dt)
                            .unwrap()
                    };
                    std::hint::black_box(&args);
                }
            })
            .min;
            println!(
                "{:<9} {name:<13} bulk {:>7.3} ms ({:>6.1} ns/behaviour) | one entry per instance {:>7.3} ms ({:>6.1} ns/behaviour)",
                format!("{d:?}"),
                ms(t_bulk),
                ns_per(t_bulk, n as u64),
                ms(t_each),
                ns_per(t_each, n as u64)
            );
            rows.push((
                format!("{d:?}"),
                name,
                ms(t_bulk),
                ns_per(t_bulk, n as u64),
                ms(t_each),
                ns_per(t_each, n as u64),
            ));
        }
    }
    println!("\n## markdown\n");
    println!(
        "| dispatch | behaviour | bulk 10k (ms) | ns / behaviour | per-instance entry 10k (ms) | ns / behaviour |"
    );
    println!("|---|---|---:|---:|---:|---:|");
    for r in &rows {
        println!(
            "| {} | {} | {:.3} | {:.1} | {:.3} | {:.1} |",
            r.0, r.1, r.2, r.3, r.4, r.5
        );
    }
}
