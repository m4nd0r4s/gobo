//! Gobo core (L0 spike): checker, bytecode, compiler, verifier and the split-slot VM.
//!
//! `unsafe` is confined to [`vm`]; everything else is `deny(unsafe_code)`.
#![deny(unsafe_code)]

pub mod analysis;
pub mod assets;
pub mod bytecode;
pub mod check;
pub mod compile;
pub mod coro;
pub mod disasm;
pub mod ecs;
mod ecs_bare;
mod ecs_wb;
pub mod exhaust;
pub mod hir;
pub mod hostgate;
pub mod hostmod;
pub mod log;
pub mod migrate;
pub mod migrate4g;
pub mod project;
pub mod repl;
pub mod schema;
pub mod stdgate;
pub mod stdlib;
pub mod sugar;
pub mod testing;
pub mod ty;
pub mod verify;
pub mod vm;

pub use gobo_syntax as syntax;
pub use gobo_syntax::Fix;
use gobo_syntax::{Diagnostic, Severity, Span};
use ty::HostSig;

/// The standard prelude, written in Gobo and compiled with every module: the `Problem` type and
/// its constructors (for `validate`), the editor's math and colour structs, and a few numeric
/// helpers. Its names are reserved. It is the whole of L1's "minimal std".
pub const PRELUDE: &str = r#"
/// What a validator reports: `severity` 0 is a warning, 1 an error; `at` names a field.
struct Problem { severity: int, message: string, at: string }
struct Vec2 { x: float, y: float }
struct Vec4 { x: float, y: float, z: float, w: float }
struct Quat { x: float, y: float, z: float, w: float }
/// Linear RGBA (HDR allowed).
struct Color { r: float, g: float, b: float, a: float }
/// One key of a [`Curve`]: the value at time `t`.
struct CurveKey { t: float, value: float }
/// A curve of keys sorted by `t` (the editor's curve field).
struct Curve { keys: [CurveKey] }
struct GradientStop { t: float, color: Color }
/// A colour gradient of stops sorted by `t`.
struct Gradient { stops: [GradientStop] }
/// A stopwatch with Bevy's `Timer` semantics (`tick`, `finished`, `just_finished`): `Timer::once(2.0)`
/// finishes once and stays finished; `Timer::repeating(0.5)` wraps and reports each lap in
/// `times_finished_this_tick`. Fields have defaults, so `Timer { duration: 2.0 }` is a valid
/// constant default of an `export` or a `var`.
struct Timer {
    duration: float,
    elapsed: float = 0.0,
    repeating: bool = false,
    finished: bool = false,
    times_finished_this_tick: int = 0,
}
impl Timer {
    fn once(duration: float) -> Timer { Timer { duration: duration } }
    fn repeating(duration: float) -> Timer { Timer { duration: duration, repeating: true } }
    /// Advance by `dt` seconds.
    fn tick(var self, dt: float) {
        if self.finished and not self.repeating {
            self.times_finished_this_tick = 0
            return
        }
        self.elapsed += dt
        if self.elapsed >= self.duration {
            self.finished = true
            if self.repeating and self.duration > 0.0 {
                let laps = (self.elapsed / self.duration) as int
                self.times_finished_this_tick = laps
                self.elapsed -= self.duration * (laps as float)
            } else {
                self.times_finished_this_tick = 1
                if not self.repeating { self.elapsed = self.duration }
            }
        } else {
            self.finished = false
            self.times_finished_this_tick = 0
        }
    }
    /// Reached the duration (a repeating timer: during the last `tick`).
    fn finished(self) -> bool { self.finished }
    /// Reached the duration during the last `tick`.
    fn just_finished(self) -> bool { self.times_finished_this_tick > 0 }
    fn reset(var self) {
        self.elapsed = 0.0
        self.finished = false
        self.times_finished_this_tick = 0
    }
    fn fraction(self) -> float { if self.duration <= 0.0 { 1.0 } else { self.elapsed / self.duration } }
    fn remaining(self) -> float { math::max(self.duration - self.elapsed, 0.0) }
}
impl Problem {
    /// A warning about the field `at`.
    fn warn(message: string, at: string) -> Problem { Problem { severity: 0, message: message, at: at } }
    /// An error about the field `at`.
    fn error(message: string, at: string) -> Problem { Problem { severity: 1, message: message, at: at } }
}
/// `math::approach`: move `current` towards `target` by at most `step`.
fn math__approach(current: float, target: float, step: float) -> float {
    if current < target { math::min(current + step, target) } else { math::max(current - step, target) }
}
/// Easing curves for `tween` and `animate`, from 0 to 1 over `k` in 0..1 (`ease::in_out_cubic` is
/// the variant `Ease::InOutCubic`).
enum Ease { Linear, InQuad, OutQuad, InOutQuad, InCubic, OutCubic, InOutCubic, OutBack, OutBounce, Smooth }
fn ease_out_bounce(k: float) -> float {
    if k < 0.36363636363636365 {
        7.5625 * k * k
    } else if k < 0.7272727272727273 {
        let u = k - 0.5454545454545454
        7.5625 * u * u + 0.75
    } else if k < 0.9090909090909091 {
        let u = k - 0.8181818181818182
        7.5625 * u * u + 0.9375
    } else {
        let u = k - 0.9545454545454546
        7.5625 * u * u + 0.984375
    }
}
/// The eased value of `k` (clamped to 0..1) under `e`.
fn ease_apply(e: Ease, k0: float) -> float {
    let k = math::clamp(k0, 0.0, 1.0)
    let u = 1.0 - k
    match e {
        Ease::Linear => k,
        Ease::InQuad => k * k,
        Ease::OutQuad => 1.0 - u * u,
        Ease::InOutQuad => if k < 0.5 { 2.0 * k * k } else { 1.0 - 2.0 * u * u },
        Ease::InCubic => k * k * k,
        Ease::OutCubic => 1.0 - u * u * u,
        Ease::InOutCubic => if k < 0.5 { 4.0 * k * k * k } else { 1.0 - 4.0 * u * u * u },
        Ease::OutBack => 1.0 + 2.70158 * (k - 1.0) * (k - 1.0) * (k - 1.0) + 1.70158 * (k - 1.0) * (k - 1.0),
        Ease::OutBounce => ease_out_bounce(k),
        Ease::Smooth => k * k * (3.0 - 2.0 * k),
    }
}
/// Wait until `pred()` holds, checking once per frame. (Written with a closure literal,
/// `wait_until(|| cond)` is rewritten into a loop that reads the live `self`.)
coro fn wait_until(pred: fn() -> bool) {
    while not pred() { yield_frame() }
}
/// For `secs` seconds call `f(k)` once per frame with the eased progress, ending on exactly 1.
coro fn animate(secs: float, e: Ease, f: fn(float)) {
    var t = 0.0
    while t < secs {
        t = math::min(t + next_frame(), secs)
        f(ease_apply(e, t / secs))
    }
    if secs <= 0.0 { f(1.0) }
}
fn math__radians(deg: float) -> float { deg * 0.017453292519943295 }
fn math__degrees(rad: float) -> float { rad * 57.29577951308232 }
fn math__sign(x: float) -> float { if x > 0.0 { 1.0 } else if x < 0.0 { -1.0 } else { 0.0 } }
fn math__imin(a: int, b: int) -> int { if a < b { a } else { b } }
fn math__imax(a: int, b: int) -> int { if a > b { a } else { b } }
fn math__iabs(a: int) -> int { if a < 0 { -a } else { a } }
fn math__iclamp(x: int, lo: int, hi: int) -> int { math__imin(math__imax(x, lo), hi) }
fn math__isign(x: int) -> int { if x > 0 { 1 } else if x < 0 { -1 } else { 0 } }
/// `math::range(n)`: the list `[0, 1, .., n - 1]`.
fn math__range(n: int) -> [int] {
    var out: [int] = []
    for i in 0..n { out.push(i) }
    out
}
/// Apply `f` to every element.
fn map<T, U>(xs: [T], f: fn(T) -> U) -> [U] {
    var out: [U] = []
    for x in xs { out.push(f(x)) }
    out
}
/// The elements for which `keep` holds, in order.
fn filter<T>(xs: [T], keep: fn(T) -> bool) -> [T] {
    var out: [T] = []
    for x in xs { if keep(x) { out.push(x) } }
    out
}
/// Fold from the left: `fold([1, 2, 3], 0, |a, x| a + x)`.
fn fold<T, A>(xs: [T], init: A, f: fn(A, T) -> A) -> A {
    var acc = init
    for x in xs { acc = f(acc, x) }
    acc
}
fn any<T>(xs: [T], pred: fn(T) -> bool) -> bool {
    for x in xs { if pred(x) { return true } }
    false
}
fn all<T>(xs: [T], pred: fn(T) -> bool) -> bool {
    for x in xs { if not pred(x) { return false } }
    true
}
fn contains<T: Eq>(xs: [T], needle: T) -> bool {
    for x in xs { if x == needle { return true } }
    false
}
fn index_of<T: Eq>(xs: [T], needle: T) -> int {
    var i = 0
    while i < xs.len() {
        if xs[i] == needle { return i }
        i += 1
    }
    -1
}
fn sum<T: Num>(xs: [T]) -> T {
    var acc = xs[0]
    var i = 1
    while i < xs.len() {
        acc = acc + xs[i]
        i += 1
    }
    acc
}
fn reversed<T>(xs: [T]) -> [T] {
    var out: [T] = []
    var i = xs.len() - 1
    while i >= 0 {
        out.push(xs[i])
        i -= 1
    }
    out
}
/// Sort by a key: insertion sort (stable), enough for editor-sized lists.
fn sort_by<T, K: Ord>(xs: [T], key: fn(T) -> K) -> [T] {
    var out: [T] = []
    for x in xs {
        out.push(x)
        var j = out.len() - 1
        while j > 0 and key(out[j - 1]) > key(out[j]) {
            let t = out[j]
            out[j] = out[j - 1]
            out[j - 1] = t
            j -= 1
        }
    }
    out
}
/// A set of the distinct elements of `xs`, in the order they first appear.
fn set<T: Hash>(xs: [T]) -> Set<T> {
    var s: Set<T> = {}
    for x in xs { s.insert(x) }
    s
}
fn first_where<T>(xs: [T], pred: fn(T) -> bool) -> T? {
    for x in xs { if pred(x) { return Some(x) } }
    none
}
"#;

/// The prelude's items followed by the user's, and how many items the prelude contributes.
pub(crate) fn with_prelude(user: &gobo_syntax::ast::Module) -> (gobo_syntax::ast::Module, usize) {
    static PRELUDE_AST: std::sync::OnceLock<gobo_syntax::ast::Module> = std::sync::OnceLock::new();
    let p = PRELUDE_AST.get_or_init(|| {
        let parsed = gobo_syntax::parse_module(PRELUDE);
        assert!(
            parsed.diagnostics.is_empty(),
            "the prelude must parse cleanly"
        );
        parsed.module
    });
    let mut items = p.items.clone();
    let n = items.len();
    items.extend(user.items.iter().cloned());
    (gobo_syntax::ast::Module { items }, n)
}

/// The items of [`log::BUILTIN_INTERFACE`] (`print`, `module log`), followed by a marker that puts
/// the host interface's own bare functions back in no module. They come before the host's items.
pub(crate) fn builtin_interface_items() -> Vec<gobo_syntax::ast::Item> {
    static ITEMS: std::sync::OnceLock<Vec<gobo_syntax::ast::Item>> = std::sync::OnceLock::new();
    ITEMS
        .get_or_init(|| {
            let text = format!("{}{}", log::BUILTIN_INTERFACE, stdlib::BUILTIN_INTERFACE);
            let parsed = gobo_syntax::parse_interface(&text);
            assert!(
                parsed.diagnostics.is_empty(),
                "the builtin interface must parse cleanly: {:?}",
                parsed.diagnostics
            );
            let mut items = parsed.module.items;
            items.push(gobo_syntax::ast::Item::Module(gobo_syntax::ast::Ident {
                name: String::new(),
                span: Default::default(),
            }));
            items
        })
        .clone()
}

/// The builtins (`print`, `module log`) as a module, for the language server's index.
pub fn builtin_interface() -> gobo_syntax::ast::Module {
    gobo_syntax::ast::Module {
        items: builtin_interface_items(),
    }
}

pub(crate) fn parse_errors(parsed: &gobo_syntax::Parsed) -> bool {
    parsed
        .diagnostics
        .iter()
        .any(|d| d.severity == Severity::Error)
}

/// The whole front end: parse, check, compile. Returns every diagnostic on failure.
pub fn compile_source(src: &str, host: &[HostSig]) -> Result<bytecode::Program, Vec<Diagnostic>> {
    compile_source_with(src, host, compile::Options::default())
}

/// As [`compile_source`], with compiler options (for the ablation benchmarks).
pub fn compile_source_with(
    src: &str,
    host: &[HostSig],
    opts: compile::Options,
) -> Result<bytecode::Program, Vec<Diagnostic>> {
    let hir = check_source(src, host, true)?;
    compile::compile_with(&hir, opts)
}

/// Compile `src` against a host's `.goboi` interface text (see [`compile_with_interface`]'s
/// module docs in `docs/language-l1b.md`): the interface's body-less functions are host
/// functions, called as `module::name` (or by bare name when unambiguous or imported with `use`).
pub fn compile_with_interface(
    src: &str,
    interface: &str,
    host: &[HostSig],
) -> Result<bytecode::Program, Vec<Diagnostic>> {
    let hir = check_source_with(src, Some(interface), host, true)?;
    compile::compile_with(&hir, compile::Options::default())
}

/// As [`compile_with_interface`], with an asset provider for `use asset`.
pub fn compile_with_assets(
    src: &str,
    interface: &str,
    host: &[HostSig],
    assets: &dyn assets::AssetSchemaProvider,
) -> Result<bytecode::Program, Vec<Diagnostic>> {
    let hir = check_source_assets(src, Some(interface), host, true, Some(assets))?;
    compile::compile_with(&hir, compile::Options::default())
}

/// Parse and type-check (no code generation).
pub fn check_source(
    src: &str,
    host: &[HostSig],
    bodies: bool,
) -> Result<hir::Hir, Vec<Diagnostic>> {
    check_source_with(src, None, host, bodies)
}

/// As [`check_source`], with a `.goboi` interface.
pub fn check_source_with(
    src: &str,
    interface: Option<&str>,
    host: &[HostSig],
    bodies: bool,
) -> Result<hir::Hir, Vec<Diagnostic>> {
    check_source_assets(src, interface, host, bodies, None)
}

/// As [`check_source_with`], with the host's asset provider for `use asset "path" as name`
/// (without one, every `use asset` is an error: the host cannot say what the asset holds).
pub fn check_source_assets(
    src: &str,
    interface: Option<&str>,
    host: &[HostSig],
    bodies: bool,
    assets: Option<&dyn assets::AssetSchemaProvider>,
) -> Result<hir::Hir, Vec<Diagnostic>> {
    let parsed = gobo_syntax::parse_module(src);
    if parse_errors(&parsed) {
        return Err(parsed.diagnostics);
    }
    let mut iface = builtin_interface_items();
    if let Some(i) = interface {
        let ip = gobo_syntax::parse_interface(i);
        if parse_errors(&ip) {
            return Err(ip.diagnostics);
        }
        iface.extend(ip.module.items);
    }
    let mut gate = stdgate::check(&parsed, &Default::default());
    gate.extend(hostgate::check(&parsed, src, &hostgate::type_homes(&iface)));
    if !gate.is_empty() {
        return Err(gate);
    }
    check_user_module(parsed.module, src.len() as u32, iface, host, bodies, assets)
}

/// The rest of the front end for a user module (one file, or the linked files of a project) and
/// the interface items (builtins first): the prelude and the interface go in front, `use asset`
/// expands (generated text goes past `src_len`), the sugar and ECS passes desugar, the checker runs.
pub(crate) fn check_user_module(
    user_module: gobo_syntax::ast::Module,
    src_len: u32,
    iface: Vec<gobo_syntax::ast::Item>,
    host: &[HostSig],
    bodies: bool,
    assets: Option<&dyn assets::AssetSchemaProvider>,
) -> Result<hir::Hir, Vec<Diagnostic>> {
    let (mut module, prelude_items) = with_prelude(&user_module);
    let mut interface_items = iface.len();
    let user: Vec<_> = module.items.split_off(prelude_items);
    module.items.extend(iface);
    module.items.extend(user);
    // `use asset "path" as name` becomes the structs of the asset's schema
    let ex = assets::expand(&mut module, src_len, assets);
    if ex
        .diags
        .iter()
        .any(|d| d.severity == gobo_syntax::Severity::Error)
    {
        return Err(ex.diags);
    }
    // the coroutine sugar (`wait_until(|| ..)`, `tween`, `ease::name`), then behaviours,
    // components, systems and queries become structs, impls and functions
    sugar::apply(&mut module, prelude_items);
    let ds = ecs::desugar(module, prelude_items);
    if ds
        .diags
        .iter()
        .any(|d| d.severity == gobo_syntax::Severity::Error)
    {
        return Err(ds.diags);
    }
    let mut module = ds.module;
    // the host functions queries call are part of the interface
    let at = module.items.len() - ds.host_items;
    let host_items: Vec<_> = module.items.split_off(at);
    let iface_end = prelude_items + interface_items;
    let tail: Vec<_> = module.items.split_off(iface_end);
    module.items.extend(host_items);
    module.items.extend(tail);
    interface_items += ds.host_items;
    let mut hir = check::check_with(
        &module,
        host,
        check::CheckOpts {
            prelude_items,
            interface_items,
            bodies,
        },
    )
    .map_err(|mut d| {
        ex.adjust(&mut d);
        d
    })?;
    let mut post = ecs::validate(&hir, &ds.info);
    post.extend(coro::analyze(&mut hir, &ds.info));
    if !post.is_empty() {
        ex.adjust(&mut post);
        return Err(post);
    }
    hir.ecs = ds.info;
    hir.asset_deps = ex.deps;
    Ok(hir)
}

/// The prelude parsed once.
pub fn prelude_module() -> &'static gobo_syntax::ast::Module {
    static PRELUDE_AST: std::sync::OnceLock<gobo_syntax::ast::Module> = std::sync::OnceLock::new();
    PRELUDE_AST.get_or_init(|| gobo_syntax::parse_module(PRELUDE).module)
}

/// A project parsed and linked: the files as one module whose spans index the map's text.
pub struct LinkedProject {
    pub map: gobo_syntax::SourceMap,
    /// The user's items of every file, renamed `module::Name` and with spans in `map`.
    pub module: gobo_syntax::ast::Module,
    /// Lexer, parser, lowering and linking diagnostics (spans in `map`), in file order.
    pub diagnostics: Vec<Diagnostic>,
    /// Names a file used that another file declares (see [`project::attach_hints`]).
    pub hints: Vec<project::Hint>,
    /// `module -> item names`.
    pub items: std::collections::BTreeMap<String, Vec<String>>,
}

impl LinkedProject {
    pub fn has_errors(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error)
    }
}

/// One file of a project that is already parsed (an editor keeps the parse of every file).
pub struct ParsedFile<'a> {
    pub path: &'a str,
    pub module: &'a str,
    pub text: &'a str,
    pub parsed: &'a gobo_syntax::Parsed,
}

/// Parse every file and link them (see [`project`]). `interface` is the host's items (without the
/// builtins): their names are reserved.
pub fn link_project(
    sources: &[project::ProjectSource],
    interface: &[gobo_syntax::ast::Item],
) -> LinkedProject {
    let parsed: Vec<gobo_syntax::Parsed> = sources
        .iter()
        .map(|s| gobo_syntax::parse_module(&s.text))
        .collect();
    let files: Vec<ParsedFile<'_>> = sources
        .iter()
        .zip(&parsed)
        .map(|(s, p)| ParsedFile {
            path: &s.path,
            module: &s.module,
            text: &s.text,
            parsed: p,
        })
        .collect();
    link_parsed(&files, interface)
}

/// As [`link_project`] for files that are parsed already; the files are laid out in the given
/// order (the first starts at offset 0, so its spans are its own: an editor puts the file it is
/// looking at first).
pub fn link_parsed(
    files: &[ParsedFile<'_>],
    interface: &[gobo_syntax::ast::Item],
) -> LinkedProject {
    let mut map = gobo_syntax::SourceMap::default();
    let mut diagnostics = Vec::new();
    let mut bases = Vec::new();
    let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for f in files {
        let base = map.text().len() as u32;
        map.push(f.path, f.module, f.text);
        bases.push(base);
        for mut d in f.parsed.diagnostics.iter().cloned() {
            d.shift(base);
            diagnostics.push(d);
        }
        if !f.module.is_empty() && !seen.insert(f.module) {
            diagnostics.push(
                Diagnostic::error(
                    "E0255",
                    format!("two files define the module `{}`", f.module),
                    Span::new(base, base),
                )
                .with_help("a module is named by its path under the script root"),
            );
        }
    }
    let modules: std::collections::HashSet<&str> = files.iter().map(|f| f.module).collect();
    let homes = hostgate::type_homes(interface);
    for (f, base) in files.iter().zip(&bases) {
        let mut gate = stdgate::check(f.parsed, &modules);
        gate.extend(hostgate::check(f.parsed, f.text, &homes));
        for mut d in gate {
            d.shift(*base);
            diagnostics.push(d);
        }
    }
    let mut iface = builtin_interface_items();
    iface.extend(interface.iter().cloned());
    let reserved = project::reserved_names(prelude_module(), &iface);
    let inputs: Vec<project::FileInput<'_>> = files
        .iter()
        .zip(&bases)
        .map(|(f, base)| project::FileInput {
            module: f.module,
            ast: &f.parsed.module,
            base: *base,
        })
        .collect();
    let linked = project::link(&inputs, &reserved);
    diagnostics.extend(linked.diags);
    LinkedProject {
        map,
        module: linked.module,
        diagnostics,
        hints: linked.hints,
        items: linked.items,
    }
}

/// A failed project compile: the diagnostics and the map to render them against.
#[derive(Debug)]
pub struct ProjectError {
    pub map: gobo_syntax::SourceMap,
    pub diagnostics: Vec<Diagnostic>,
}

impl ProjectError {
    pub fn render(&self) -> String {
        self.map.render_all(&self.diagnostics)
    }
}

/// Parse, link and check a project (no code generation). `interface` is the host's `.goboi` text.
pub fn check_project(
    sources: &[project::ProjectSource],
    interface: Option<&str>,
    host: &[HostSig],
    bodies: bool,
    assets: Option<&dyn assets::AssetSchemaProvider>,
) -> Result<(hir::Hir, gobo_syntax::SourceMap), ProjectError> {
    let mut iface_items = Vec::new();
    let mut early = Vec::new();
    if let Some(i) = interface {
        let ip = gobo_syntax::parse_interface(i);
        if parse_errors(&ip) {
            early = ip.diagnostics.clone();
        }
        iface_items = ip.module.items;
    }
    let mut lp = link_project(sources, &iface_items);
    if !early.is_empty() || lp.has_errors() {
        let mut d = early;
        d.extend(lp.diagnostics);
        return Err(ProjectError {
            map: lp.map,
            diagnostics: d,
        });
    }
    let mut iface = builtin_interface_items();
    iface.extend(iface_items);
    let len = lp.map.text().len() as u32;
    match check_user_module(
        std::mem::take(&mut lp.module),
        len,
        iface,
        host,
        bodies,
        assets,
    ) {
        Ok(h) => Ok((h, lp.map)),
        Err(mut d) => {
            project::attach_hints(&mut d, &lp.hints);
            Err(ProjectError {
                map: lp.map,
                diagnostics: d,
            })
        }
    }
}

/// Compile a project against the host's interface (the multi-file [`compile_with_assets`]).
pub fn compile_project(
    sources: &[project::ProjectSource],
    interface: Option<&str>,
    host: &[HostSig],
    assets: Option<&dyn assets::AssetSchemaProvider>,
) -> Result<(bytecode::Program, gobo_syntax::SourceMap), ProjectError> {
    let (hir, map) = check_project(sources, interface, host, true, assets)?;
    match compile::compile_with(&hir, compile::Options::default()) {
        Ok(p) => Ok((p, map)),
        Err(diagnostics) => Err(ProjectError { map, diagnostics }),
    }
}

/// Check declarations only (types, defaults, attributes, signatures): what the type table needs.
pub fn check_decls(src: &str, host: &[HostSig]) -> Result<hir::Hir, Vec<Diagnostic>> {
    check_source(src, host, false)
}

/// Render all diagnostics of a failed compile.
pub fn render_diagnostics(file: &str, src: &str, diags: &[Diagnostic]) -> String {
    diags
        .iter()
        .map(|d| d.render(file, src))
        .collect::<Vec<_>>()
        .join("\n")
}
