//! Keystroke latency (proposal B7: 2,000 lines, 50 ms). Run `cargo test -p gobo-lsp --release
//! --test latency -- --nocapture` to see the numbers.
mod common;
use common::*;
use std::time::Instant;

fn big_source(groups: usize) -> String {
    let mut s = String::new();
    for i in 0..groups {
        s.push_str(&format!(
            "use math::Vec3\nuse ecs::{{@behaviour, @on}}\nuse editor::{{@range, @reload}}\nuse time::wait\n/// Group {i}.\nstruct S{i} {{ a: float, b: int, c: Vec3 }}\n\nfn f{i}(x: float, n: int) -> float {{\n    var acc = 0.0\n    var k = 0\n    while k < n {{\n        acc += x * 2.0 + (k as float)\n        k += 1\n    }}\n    let s = S{i} {{ a: acc, b: n, c: Vec3::new(1.0, 2.0, 3.0) }}\n    if s.a > 10.0 {{ s.a }} else {{ acc + s.c.length() }}\n}}\n\n@behaviour(requires: [Transform])\nstruct B{i} {{\n    export @range(0, 10) speed: float = 1.0\n    var t: float = 0.0\n}}\n\nimpl B{i} {{\n    @on(update) fn update(var self, dt: float) {{\n        self.t += dt * self.speed\n        self.transform.translation.y = f{i}(self.t, 3)\n    }}\n    @reload(finish)\n    @on(run) coro run(var self) {{\n        loop {{\n            wait(1.0)\n            self.t = 0.0\n        }}\n    }}\n}}\n\n"
        ));
    }
    s
}

fn percentile(v: &mut [f64], p: f64) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[((v.len() as f64 - 1.0) * p) as usize]
}

#[test]
fn keystroke_to_diagnostics_on_2000_lines_is_under_50_ms() {
    let src = big_source(56);
    let lines = src.matches('\n').count();
    assert!((1900..2300).contains(&lines), "{lines} lines");
    let mut c = Client::new();
    c.server.ws.set_interface(
        "game.goboi",
        "use math::{Quat, Vec3}\n\n@component struct Transform { translation: Vec3, rotation: Quat, scale: Vec3 }\n",
    );
    let uri = "file:///p/big.gobo";
    let t0 = Instant::now();
    let ds = c.open(uri, &src);
    let open_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert!(
        ds.iter()
            .all(|d| d.get("severity").and_then(gobo_lsp::json::Json::as_i64) != Some(1)),
        "{ds:?}"
    );
    // type one character in the middle of a function body, then delete it again: 200 keystrokes
    let (l, ch) = find(&src, "acc += x * 2.0", 14);
    let mut ms = Vec::new();
    let mut version = 1;
    // `LAT_ITERS=3000` runs a long loop for a profiler (`sample`)
    let iters: u32 = std::env::var("LAT_ITERS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(100);
    for i in 0..iters {
        version += 1;
        let t = Instant::now();
        c.edit(
            uri,
            version,
            Some(range(l + 30 * (i % 60), ch, l + 30 * (i % 60), ch)),
            "0",
        );
        ms.push(t.elapsed().as_secs_f64() * 1000.0);
        version += 1;
        let t = Instant::now();
        c.edit(
            uri,
            version,
            Some(range(l + 30 * (i % 60), ch, l + 30 * (i % 60), ch + 1)),
            "",
        );
        ms.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    let (p50, p95, max) = (
        percentile(&mut ms.clone(), 0.5),
        percentile(&mut ms.clone(), 0.95),
        percentile(&mut ms, 1.0),
    );
    // the other features on the same file
    let mut feat = |name: &str, f: &mut dyn FnMut(&mut Client)| {
        let t = Instant::now();
        f(&mut c);
        eprintln!(
            "  {name:<28} {:>7.2} ms",
            t.elapsed().as_secs_f64() * 1000.0
        );
    };
    eprintln!("lines: {lines}, bytes: {}", src.len());
    eprintln!("  open + first analysis        {open_ms:>7.2} ms");
    eprintln!(
        "  keystroke -> diagnostics     p50 {p50:.2} ms, p95 {p95:.2} ms, max {max:.2} ms (200 edits)"
    );
    feat("hover", &mut |c| {
        c.at("textDocument/hover", uri, l, ch);
    });
    feat("completion (scope)", &mut |c| {
        c.at("textDocument/completion", uri, l, 8);
    });
    feat("completion (after a dot)", &mut |c| {
        c.at("textDocument/completion", uri, l, ch);
    });
    feat("semantic tokens (full)", &mut |c| {
        c.request(
            "textDocument/semanticTokens/full",
            gobo_lsp::json::obj([("textDocument", gobo_lsp::json::obj([("uri", uri.into())]))]),
        );
    });
    feat("document symbols", &mut |c| {
        c.request(
            "textDocument/documentSymbol",
            gobo_lsp::json::obj([("textDocument", gobo_lsp::json::obj([("uri", uri.into())]))]),
        );
    });
    feat("inlay hints (whole file)", &mut |c| {
        c.request(
            "textDocument/inlayHint",
            gobo_lsp::json::obj([
                ("textDocument", gobo_lsp::json::obj([("uri", uri.into())])),
                ("range", range(0, 0, 100000, 0)),
            ]),
        );
    });
    let limit = if cfg!(debug_assertions) { 500.0 } else { 50.0 };
    assert!(p95 < limit, "p95 {p95:.2} ms over the {limit} ms budget");
    assert!(max < limit * 2.0, "max {max:.2} ms");
}

#[test]
fn what_an_edit_costs_in_the_parser() {
    use gobo_syntax::incremental::reparse;
    let src = big_source(56);
    let old = gobo_syntax::parse_module(&src);
    let at = src.find("acc += x * 2.0").unwrap() + 14;
    let edited = format!("{}0{}", &src[..at], &src[at..]);
    let n = 200;
    let t = Instant::now();
    for _ in 0..n {
        std::hint::black_box(gobo_syntax::parse_module(&edited));
    }
    let full_us = t.elapsed().as_secs_f64() * 1e6 / n as f64;
    let t = Instant::now();
    let mut info = None;
    for _ in 0..n {
        let (p, i) = reparse(&old, &edited, false);
        std::hint::black_box(&p);
        info = Some(i);
    }
    let inc_us = t.elapsed().as_secs_f64() * 1e6 / n as f64;
    let info = info.unwrap();
    eprintln!(
        "parse of {} bytes: full {full_us:.0} us, incremental {inc_us:.0} us (re-parsed {} bytes of text, the rest is spliced)",
        edited.len(),
        info.reparsed_bytes
    );
    assert!(info.incremental);
    assert!(info.reparsed_bytes < 2000);
}

/// L4d: the same 2,000 lines split over eight files of a project (`m0` .. `m7`, each importing the
/// one before it), the keystroke typed in `m3.gobo` with every file open (each edit re-checks the
/// project once per open file, as the editor shows all their diagnostics) and with only that one
/// open (the others are read from disk).
#[test]
fn keystroke_to_diagnostics_on_2000_lines_in_eight_files_is_under_50_ms() {
    use gobo_lsp::workspace::path_to_uri;
    let dir = std::env::temp_dir().join(format!("gobo-lsp-latency-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("gobo.toml"), "").unwrap();
    std::fs::write(
        dir.join("host.goboi"),
        "use math::{Quat, Vec3}\n\n@component struct Transform { translation: Vec3, rotation: Quat, scale: Vec3 }\n",
    )
    .unwrap();
    let per = 8usize;
    let mut files = Vec::new();
    for k in 0..8 {
        let mut s = String::new();
        if k > 0 {
            s.push_str(&format!("use m{}::*\n", k - 1));
        }
        let body = big_source(9 * 8)[..].to_string();
        // each file gets groups [k*9, k*9+9): rename the group indices so the names are distinct
        let groups: Vec<&str> = body.split("/// Group ").skip(1).collect();
        for g in groups.iter().skip(k * 9).take(9) {
            s.push_str("/// Group ");
            s.push_str(g);
        }
        if k > 0 {
            // a cross-file call and type use
            s.push_str(&format!(
                "fn link{k}() -> float {{ f{}(1.0, 2) }}\n",
                (k - 1) * 9
            ));
        }
        std::fs::write(dir.join(format!("m{k}.gobo")), &s).unwrap();
        files.push(s);
    }
    let _ = per;
    let lines: usize = files.iter().map(|f| f.matches('\n').count()).sum();
    for all_open in [true, false] {
        let mut c = Client::new();
        c.server.ws.add_root(&dir);
        let uri = path_to_uri(&dir.join("m3.gobo"));
        let t0 = Instant::now();
        if all_open {
            for (k, f) in files.iter().enumerate() {
                let ds = c.open(&path_to_uri(&dir.join(format!("m{k}.gobo"))), f);
                assert!(
                    ds.iter().all(
                        |d| d.get("severity").and_then(gobo_lsp::json::Json::as_i64) != Some(1)
                    ),
                    "m{k}: {ds:?}"
                );
            }
        } else {
            let ds = c.open(&uri, &files[3]);
            assert!(
                ds.iter()
                    .all(|d| d.get("severity").and_then(gobo_lsp::json::Json::as_i64) != Some(1)),
                "{ds:?}"
            );
        }
        let open_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let src = &files[3];
        let (l, ch) = find(src, "acc += x * 2.0", 14);
        let mut ms = Vec::new();
        let mut version = 1;
        for i in 0..50 {
            for (text, end) in [("0", ch), ("", ch + 1)] {
                version += 1;
                let t = Instant::now();
                c.edit(
                    &uri,
                    version,
                    Some(range(l + 30 * (i % 5), ch, l + 30 * (i % 5), end)),
                    text,
                );
                ms.push(t.elapsed().as_secs_f64() * 1000.0);
            }
        }
        let (p50, p95, max) = (
            percentile(&mut ms.clone(), 0.5),
            percentile(&mut ms.clone(), 0.95),
            percentile(&mut ms, 1.0),
        );
        eprintln!(
            "8 files, {lines} lines, {} open: open {open_ms:.1} ms; keystroke p50 {p50:.2} ms, p95 {p95:.2} ms, max {max:.2} ms",
            if all_open { "all" } else { "1" }
        );
        let limit = if cfg!(debug_assertions) { 500.0 } else { 50.0 };
        assert!(p95 < limit, "p95 {p95:.2} ms over the {limit} ms budget");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
