//! Shared sources and a tiny timing harness for the L0 benchmarks.
//!
//! Method: each case runs `warmup` untimed iterations, then `runs` timed ones with
//! `std::hint::black_box` on inputs and outputs; the table reports min and median.
use std::time::{Duration, Instant};

pub mod sources;

pub struct Stats {
    pub min: Duration,
    pub median: Duration,
    pub runs: usize,
}

/// Time `f` (which should do all the work of one measurement and return something to keep).
pub fn measure<T>(warmup: usize, runs: usize, mut f: impl FnMut() -> T) -> Stats {
    for _ in 0..warmup {
        std::hint::black_box(f());
    }
    let mut times: Vec<Duration> = (0..runs)
        .map(|_| {
            let t = Instant::now();
            std::hint::black_box(f());
            t.elapsed()
        })
        .collect();
    times.sort();
    Stats {
        min: times[0],
        median: times[times.len() / 2],
        runs,
    }
}

pub fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}
pub fn ns_per(d: Duration, n: u64) -> f64 {
    d.as_secs_f64() * 1e9 / n as f64
}
