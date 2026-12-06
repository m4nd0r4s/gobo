//! L0 spike 3: the lossless-tree decision. The same event-based parser (`gobo_syntax::parser`)
//! feeds two tree builders through `TreeSink`:
//!
//! * the hand-rolled flat tree of `gobo-syntax` (`green::GreenBuilder`), and
//! * `rowan` (a persistent green tree plus a lazily created red tree).
//!
//! We measure build time, retained memory, traversal and query cost, and compare the code a
//! consumer has to write (the typed layer: `ext_flat` / `ext_rowan` below do the same job).
//! Run: `cargo run --release` (inside this directory).

use gobo_syntax::SyntaxKind;
use gobo_syntax::green::{GreenBuilder, Node, SyntaxTree};
use gobo_syntax::parser::{Parse, TreeSink, parse};
use rowan::{GreenNode, GreenNodeBuilder, Language};
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

// ---- counting allocator -------------------------------------------------------------------

struct Counting;
static CUR: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(l) };
        let c = CUR.fetch_add(l.size(), Relaxed) + l.size();
        PEAK.fetch_max(c, Relaxed);
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        CUR.fetch_sub(l.size(), Relaxed);
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        let q = unsafe { System.realloc(p, l, n) };
        if n >= l.size() {
            let c = CUR.fetch_add(n - l.size(), Relaxed) + (n - l.size());
            PEAK.fetch_max(c, Relaxed);
        } else {
            CUR.fetch_sub(l.size() - n, Relaxed);
        }
        q
    }
}
#[global_allocator]
static A: Counting = Counting;

fn cur() -> usize {
    CUR.load(Relaxed)
}
/// Run `f`, return its value and (retained bytes, peak bytes above the starting point).
fn track<T>(f: impl FnOnce() -> T) -> (T, usize, usize) {
    let start = cur();
    PEAK.store(start, Relaxed);
    let v = f();
    (
        v,
        cur().saturating_sub(start),
        PEAK.load(Relaxed).saturating_sub(start),
    )
}

// ---- rowan side ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum GoboLang {}
impl Language for GoboLang {
    type Kind = SyntaxKind;
    fn kind_from_raw(raw: rowan::SyntaxKind) -> SyntaxKind {
        SyntaxKind::from_u16(raw.0)
    }
    fn kind_to_raw(kind: SyntaxKind) -> rowan::SyntaxKind {
        rowan::SyntaxKind(kind as u16)
    }
}
type RNode = rowan::SyntaxNode<GoboLang>;

struct RowanSink(GreenNodeBuilder<'static>);
impl TreeSink for RowanSink {
    fn start_node(&mut self, kind: SyntaxKind) {
        self.0.start_node(GoboLang::kind_to_raw(kind));
    }
    fn token(&mut self, kind: SyntaxKind, text: &str) {
        self.0.token(GoboLang::kind_to_raw(kind), text);
    }
    fn finish_node(&mut self) {
        self.0.finish_node();
    }
}

fn build_flat(p: &Parse, src: &str) -> SyntaxTree {
    let mut b = GreenBuilder::new(src);
    p.build(src, &mut b);
    b.finish()
}
fn build_rowan(p: &Parse, src: &str) -> GreenNode {
    let mut b = RowanSink(GreenNodeBuilder::new());
    p.build(src, &mut b);
    b.0.finish()
}

// ---- the typed layer, written twice: the ergonomics comparison ------------------------------
// Job: list every struct (name, field names) and every fn (name, parameter count).

#[derive(Debug, PartialEq, Default)]
struct Decls {
    structs: Vec<(String, Vec<String>)>,
    fns: Vec<(String, usize)>,
}

// ext_flat: START
fn ext_flat(tree: &SyntaxTree) -> Decls {
    let mut d = Decls::default();
    for item in tree.root().child_nodes() {
        let name = || {
            item.child_token(SyntaxKind::Ident)
                .map(|t| t.text().to_string())
                .unwrap_or_default()
        };
        match item.kind() {
            SyntaxKind::StructDef => {
                let fields = item
                    .child_nodes()
                    .filter(|f| f.kind() == SyntaxKind::FieldDef)
                    .filter_map(|f| {
                        f.child_token(SyntaxKind::Ident)
                            .map(|t| t.text().to_string())
                    })
                    .collect();
                d.structs.push((name(), fields));
            }
            SyntaxKind::FnDef => {
                let n = item.child_node(SyntaxKind::ParamList).map_or(0, |pl| {
                    pl.child_nodes()
                        .filter(|p| p.kind() == SyntaxKind::Param)
                        .count()
                });
                d.fns.push((name(), n));
            }
            _ => {}
        }
    }
    d
}
// ext_flat: END

// ext_rowan: START
fn ext_rowan(green: &GreenNode) -> Decls {
    let root = RNode::new_root(green.clone());
    let mut d = Decls::default();
    for item in root.children() {
        let name = || {
            item.children_with_tokens()
                .filter_map(|e| e.into_token())
                .find(|t| t.kind() == SyntaxKind::Ident)
                .map(|t| t.text().to_string())
                .unwrap_or_default()
        };
        match item.kind() {
            SyntaxKind::StructDef => {
                let fields = item
                    .children()
                    .filter(|f| f.kind() == SyntaxKind::FieldDef)
                    .filter_map(|f| {
                        f.children_with_tokens()
                            .filter_map(|e| e.into_token())
                            .find(|t| t.kind() == SyntaxKind::Ident)
                            .map(|t| t.text().to_string())
                    })
                    .collect();
                d.structs.push((name(), fields));
            }
            SyntaxKind::FnDef => {
                let n = item
                    .children()
                    .find(|c| c.kind() == SyntaxKind::ParamList)
                    .map_or(0, |pl| {
                        pl.children()
                            .filter(|p| p.kind() == SyntaxKind::Param)
                            .count()
                    });
                d.fns.push((name(), n));
            }
            _ => {}
        }
    }
    d
}
// ext_rowan: END

// ---- corpus ---------------------------------------------------------------------------------

fn generate(lines: usize) -> String {
    let mut s = String::from("struct Body { pos: Vec3, vel: Vec3, mass: float, hits: int }\n");
    let mut i = 0;
    let mut n = 1;
    while n < lines {
        let chunk = format!(
            "fn step_{i}(var b: Body, dt: float) {{\n    // integrate\n    b.pos = b.pos + b.vel * dt\n    b.vel = b.vel * 0.99 - Vec3(0, 9.8, 0) * dt\n    if b.pos.y < 0.0 {{\n        b.pos.y = -b.pos.y\n        b.vel.y = -b.vel.y * 0.8\n        b.hits += 1\n    }}\n}}\n\n\
             fn energy_{i}(b: Body) -> float {{\n    var e = 0.5 * b.mass * dot(b.vel, b.vel)\n    var k = 0\n    while k < 3 {{\n        e += b.mass * 9.8 * b.pos.y\n        k += 1\n    }}\n    e\n}}\n\n"
        );
        n += chunk.lines().count();
        s += &chunk;
        i += 1;
    }
    s
}

fn min_time<T>(runs: usize, mut f: impl FnMut() -> T) -> Duration {
    (0..runs)
        .map(|_| {
            let t = Instant::now();
            std::hint::black_box(f());
            t.elapsed()
        })
        .min()
        .unwrap()
}
fn us(d: Duration) -> f64 {
    d.as_secs_f64() * 1e6
}

fn loc(src: &str, tag: &str) -> usize {
    let a = src.find(&format!("// {tag}: START")).unwrap();
    let b = src.find(&format!("// {tag}: END")).unwrap();
    src[a..b].lines().filter(|l| !l.trim().is_empty()).count() - 1
}

fn walk_flat(n: Node<'_>, acc: &mut usize) {
    if n.is_token() {
        *acc += n.text().len();
    } else {
        for c in n.children() {
            walk_flat(c, acc);
        }
    }
}

fn main() {
    println!("# lossless tree spike: hand-rolled flat tree vs rowan (min of runs)\n");
    println!(
        "entry size: flat {} B; rowan green node/token sizes are internal (counted by the allocator)\n",
        std::mem::size_of::<(u32, u32, u32, u32, u16)>() + 2
    );
    let mut md = Vec::new();
    for lines in [200usize, 2_000, 20_000] {
        let src = generate(lines);
        let n_lines = src.lines().count();
        let runs = if lines >= 20_000 { 11 } else { 41 };

        // sanity: both trees are lossless and agree on the declarations
        let p = parse(&src);
        assert!(p.diagnostics.is_empty());
        let flat = build_flat(&p, &src);
        let green = build_rowan(&p, &src);
        assert_eq!(flat.text_from_tokens(), src);
        assert_eq!(RNode::new_root(green.clone()).text().to_string(), src);
        assert_eq!(ext_flat(&flat), ext_rowan(&green));
        let (nodes_flat, _) = (flat.len(), ());

        // time
        let t_events = min_time(runs, || parse(&src).events.len());
        let t_flat = min_time(runs, || build_flat(&p, &src).len());
        let t_rowan = min_time(runs, || build_rowan(&p, &src).text_len());
        let t_flat_full = min_time(runs, || build_flat(&parse(&src), &src).len());
        let t_rowan_full = min_time(runs, || build_rowan(&parse(&src), &src).text_len());

        // memory
        let (flat_tree, flat_retained, flat_peak) = track(|| build_flat(&p, &src));
        let (rowan_tree, rowan_retained, rowan_peak) = track(|| build_rowan(&p, &src));
        let (_, red_retained, red_peak) = track(|| {
            let root = RNode::new_root(rowan_tree.clone());
            let mut k = 0usize;
            for e in root.descendants_with_tokens() {
                k += usize::from(e.text_range().len()) & 1;
            }
            k
        });
        drop(flat_tree);

        // traversal and queries
        let t_walk_flat = min_time(runs, || {
            let mut acc = 0;
            walk_flat(flat.root(), &mut acc);
            acc
        });
        let t_walk_rowan = min_time(runs, || {
            let root = RNode::new_root(green.clone());
            root.descendants_with_tokens()
                .filter(|e| e.as_token().is_some())
                .map(|e| usize::from(e.text_range().len()))
                .sum::<usize>()
        });
        let offs: Vec<u32> = (0..1000u32)
            .map(|i| (i.wrapping_mul(2654435761) as usize % src.len()) as u32)
            .collect();
        let t_at_flat = min_time(runs, || {
            offs.iter()
                .filter_map(|&o| flat.token_at(o))
                .map(|t| t.parent().map_or(0, |p| p.span().len()))
                .sum::<u32>()
        });
        let t_at_rowan = {
            let root = RNode::new_root(green.clone());
            min_time(runs, || {
                offs.iter()
                    .filter_map(|&o| match root.token_at_offset(rowan::TextSize::from(o)) {
                        rowan::TokenAtOffset::Single(t) | rowan::TokenAtOffset::Between(_, t) => {
                            t.parent().map(|p| u32::from(p.text_range().len()))
                        }
                        rowan::TokenAtOffset::None => None,
                    })
                    .sum::<u32>()
            })
        };
        let t_ext_flat = min_time(runs, || ext_flat(&flat));
        let t_ext_rowan = min_time(runs, || ext_rowan(&green));

        // an edit: change one function and rebuild
        let target = src
            .find("fn energy_3")
            .map_or(src.find("fn energy_0").unwrap(), |i| i);
        let mut edited = src.clone();
        edited.insert_str(target, "// edited\n");
        let t_reparse_flat = min_time(runs, || build_flat(&parse(&edited), &edited).len());
        let t_reparse_rowan = min_time(runs, || build_rowan(&parse(&edited), &edited).text_len());
        // rowan's structural sharing: re-parse only the edited function and splice it in
        let fn_text = {
            let end = edited[target..].find("\n}\n").unwrap() + target + 3;
            edited[target..end].to_string()
        };
        let root_node = RNode::new_root(green.clone());
        let old_fn = root_node
            .children()
            .find(|c| c.kind() == SyntaxKind::FnDef && c.text().to_string().contains("fn energy_3"))
            .or_else(|| root_node.children().find(|c| c.kind() == SyntaxKind::FnDef))
            .unwrap();
        let t_splice = min_time(runs, || {
            let pf = parse(&fn_text);
            let g = build_rowan(&pf, &fn_text);
            let new_fn = g
                .children()
                .find_map(|c| c.into_node().map(|n| n.to_owned()))
                .unwrap();
            old_fn.replace_with(new_fn).text_len()
        });

        println!(
            "## {n_lines} lines, {} bytes, {nodes_flat} nodes+tokens",
            src.len()
        );
        println!(
            "  build (events -> tree):  flat {:>8.1} us | rowan {:>8.1} us   ({:.2}x)",
            us(t_flat),
            us(t_rowan),
            us(t_rowan) / us(t_flat)
        );
        println!(
            "  lex+parse+build:         flat {:>8.1} us | rowan {:>8.1} us   ({:.2}x)   [lex+parse alone {:.1} us]",
            us(t_flat_full),
            us(t_rowan_full),
            us(t_rowan_full) / us(t_flat_full),
            us(t_events)
        );
        println!(
            "  retained memory:         flat {:>8} B ({:.1} B/src byte) | rowan green {:>8} B ({:.1} B/src byte)   ({:.2}x)",
            flat_retained,
            flat_retained as f64 / src.len() as f64,
            rowan_retained,
            rowan_retained as f64 / src.len() as f64,
            rowan_retained as f64 / flat_retained as f64
        );
        println!(
            "  peak during build:       flat {flat_peak:>8} B | rowan {rowan_peak:>8} B; rowan red tree on full traversal: +{red_retained} B retained, +{red_peak} B peak"
        );
        println!(
            "  full traversal:          flat {:>8.1} us | rowan {:>8.1} us",
            us(t_walk_flat),
            us(t_walk_rowan)
        );
        println!(
            "  1000 token_at + parent:  flat {:>8.1} us | rowan {:>8.1} us",
            us(t_at_flat),
            us(t_at_rowan)
        );
        println!(
            "  decl extraction:         flat {:>8.1} us | rowan {:>8.1} us",
            us(t_ext_flat),
            us(t_ext_rowan)
        );
        println!(
            "  edit one fn, new tree:   flat re-parse {:>8.1} us | rowan re-parse {:>8.1} us | rowan splice one fn {:>6.1} us\n",
            us(t_reparse_flat),
            us(t_reparse_rowan),
            us(t_splice)
        );
        md.push((
            n_lines,
            src.len(),
            us(t_flat),
            us(t_rowan),
            us(t_flat_full),
            us(t_rowan_full),
            flat_retained,
            rowan_retained,
            us(t_walk_flat),
            us(t_walk_rowan),
            us(t_ext_flat),
            us(t_ext_rowan),
            us(t_reparse_flat),
            us(t_splice),
        ));
    }
    let me = include_str!("main.rs");
    println!(
        "typed layer, same job (decl extraction): flat {} lines, rowan {} lines",
        loc(me, "ext_flat"),
        loc(me, "ext_rowan")
    );
    println!("\n## markdown\n");
    println!(
        "| lines | bytes | build flat (us) | build rowan (us) | parse+build flat (us) | parse+build rowan (us) | memory flat (B) | memory rowan (B) | walk flat (us) | walk rowan (us) | extract flat (us) | extract rowan (us) | edit: re-parse flat (us) | edit: rowan splice (us) |"
    );
    println!("|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|");
    for r in &md {
        println!(
            "| {} | {} | {:.1} | {:.1} | {:.1} | {:.1} | {} | {} | {:.1} | {:.1} | {:.1} | {:.1} | {:.1} | {:.1} |",
            r.0, r.1, r.2, r.3, r.4, r.5, r.6, r.7, r.8, r.9, r.10, r.11, r.12, r.13
        );
    }
}
