//! `gobo migrate` for L4g: the rules that bring an L4f file to the L4g syntax.
//!
//! Every rule returns [`Finding`]s: where the old form is, what it is called, and the edits that
//! rewrite it. The language server shows each finding as an error (`E0261`) whose quick fix is
//! the whole migration of the file, and `gobo migrate` applies all edits. A rule may only edit
//! what it finds, so comments and layout stay and a migrated file has no findings.
use crate::migrate::apply;
use gobo_syntax::green::Node;
use gobo_syntax::{Parsed, Span, SyntaxKind as K};

/// One place that is written in the L4f way.
#[derive(Debug, Clone)]
pub struct Finding {
    pub span: Span,
    pub msg: String,
    pub help: String,
    pub edits: Vec<(Span, String)>,
}

fn walk<'t>(n: Node<'t>, f: &mut dyn FnMut(Node<'t>)) {
    f(n);
    for c in n.child_nodes() {
        walk(c, f);
    }
}

/// The span of a whole statement including its line when it stands alone on it.
fn line_span(src: &str, cs: Span) -> Span {
    let bytes = src.as_bytes();
    let line_start = src[..cs.start as usize].rfind('\n').map_or(0, |i| i + 1);
    let alone = src[line_start..cs.start as usize].trim().is_empty();
    let mut end = cs.end as usize;
    while end < bytes.len() && (bytes[end] == b' ' || bytes[end] == b'\t') {
        end += 1;
    }
    if alone && end < bytes.len() && bytes[end] == b'\n' {
        end += 1;
    }
    let start = if alone { line_start } else { cs.start as usize };
    Span::new(start as u32, end as u32)
}

fn ident_text<'t>(n: Node<'t>) -> Vec<&'t str> {
    n.child_tokens()
        .filter(|t| t.kind() == K::Ident)
        .map(|t| t.text())
        .collect()
}

/// A call `name(arg)` of a free function: the callee's name.
fn call_of<'t>(n: Node<'t>) -> Option<(&'t str, Node<'t>)> {
    if n.kind() != K::CallExpr {
        return None;
    }
    let callee = n.child_nodes().next()?;
    if callee.kind() != K::PathExpr {
        return None;
    }
    let ids = ident_text(callee);
    if ids.len() != 1 {
        return None;
    }
    Some((ids[0], callee))
}

fn args_of<'t>(call: Node<'t>) -> Vec<Node<'t>> {
    call.child_node(K::ArgList)
        .map(|al| al.child_nodes().filter(|a| a.kind() == K::Arg).collect())
        .unwrap_or_default()
}

/// The findings that need no types or scopes: the ones the import gate reports as `E0261`.
pub fn findings(parsed: &Parsed, src: &str) -> Vec<Finding> {
    findings_with(parsed, src, false)
}

/// `with_bare` adds the behaviour-field findings (`E0266`, which the ECS pass reports itself).
pub fn findings_with(parsed: &Parsed, src: &str, with_bare: bool) -> Vec<Finding> {
    findings_homes(parsed, src, with_bare, None)
}

/// As [`findings_with`]; `homes` (the type homes of the language and the host interface) adds the
/// missing `use` lines for types.
pub fn findings_homes(
    parsed: &Parsed,
    src: &str,
    with_bare: bool,
    homes: Option<&crate::hostgate::TypeHomes>,
) -> Vec<Finding> {
    let mut out = Vec::new();
    let root = parsed.tree.root();
    res_mut(root, src, &mut out);
    query_var(root, &mut out);
    use_set_res(root, &mut out);
    field_order(root, &mut out);
    keyword_decls(root, &mut out);
    use_attrs(root, &mut out);
    use_dropped(root, src, &mut out);
    let declared = declared_fns(parsed);
    free_calls(root, src, &declared, &mut out);
    renamed_math(root, &mut out);
    l4h_forms(root, src, parsed, &declared, &mut out);
    l4i_forms(root, src, &mut out);
    if with_bare {
        coro_marks(root, &mut out);
    }
    for b in crate::ecs_bare::findings(
        &parsed.module,
        0,
        &crate::ecs_bare::component_names(&parsed.module),
    )
    .into_iter()
    .filter(|_| with_bare)
    {
        out.push(Finding {
            span: b.span,
            msg: b.msg,
            help: b.help,
            edits: b.edits,
        });
    }
    if let Some(homes) = homes {
        // one new `use module::{A, B}` line per module
        let mut by_module: std::collections::BTreeMap<String, Vec<String>> = Default::default();
        for t in crate::hostgate::type_uses(parsed, homes) {
            by_module.entry(t.module).or_default().push(t.name);
        }
        let sc = crate::hostgate::scan(parsed);
        // the attributes of the `editor` module (`@range`, `@test`, `@data`, ..) are imported too
        let mut attrs: Vec<String> = sc
            .uses
            .iter()
            .filter(|u| u.attr && u.module.name == "editor" && !sc.visible(u.module, u.name))
            .map(|u| format!("@{}", u.name))
            .collect();
        attrs.sort();
        attrs.dedup();
        if !attrs.is_empty() {
            by_module.entry("editor".into()).or_default().extend(attrs);
        }
        let mut lines = Vec::new();
        for (m, mut names) in by_module {
            names.sort();
            names.dedup();
            lines.push(if names.len() == 1 {
                format!("use {m}::{}", names[0])
            } else {
                format!("use {m}::{{{}}}", names.join(", "))
            });
        }
        if !lines.is_empty() {
            let (at, text) = crate::hostgate::use_edit(src, sc.uses_end, &lines.join("\n"));
            out.push(Finding {
                span: at,
                msg: "a type is used without importing its module".into(),
                help: "`use math::Vec3` (types come from the module that declares them)".into(),
                edits: vec![(at, text)],
            });
        }
    }
    out.sort_by_key(|f| f.span.start);
    out
}

/// `for (e, var t) in query<Entity, mut T>()`: `mut` in the query already means write-back.
fn query_var(root: Node<'_>, out: &mut Vec<Finding>) {
    walk(root, &mut |n| {
        if n.kind() != K::ForExpr || n.child_node(K::QueryExpr).is_none() {
            return;
        }
        // the `var` flags of the loop pattern, only where the query item is `mut`
        let q = n.child_node(K::QueryExpr).unwrap();
        let mut_items: Vec<bool> = {
            // one entry per item: is it preceded by `mut`?
            let mut v = Vec::new();
            let mut depth = 0i32;
            let mut mutated = false;
            let mut started = false;
            for t in q.children() {
                match t.kind() {
                    K::Lt if !started => {
                        started = true;
                        depth = 1;
                        v.clear();
                        mutated = false;
                    }
                    K::Gt if started && depth == 1 => break,
                    K::Ident if started && depth == 1 && t.text() == "mut" => mutated = true,
                    K::TypeRef | K::OptionType | K::ListType if started => {
                        v.push(mutated);
                        mutated = false;
                    }
                    _ => {}
                }
            }
            v
        };
        let kids: Vec<Node<'_>> = n.children().collect();
        let mut idx = 0usize;
        for (k, t) in kids.iter().enumerate() {
            if t.kind() == K::InKw {
                break;
            }
            if t.kind() == K::VarKw && mut_items.get(idx).copied().unwrap_or(false) {
                let mut end = t.span().end;
                for w in &kids[k + 1..] {
                    if w.kind() == K::Whitespace {
                        end = w.span().end;
                    } else {
                        break;
                    }
                }
                out.push(Finding {
                    span: t.span(),
                    msg: "`var` is not written in a query pattern".into(),
                    help: "`mut` in `query<..>` already means that the binding writes back".into(),
                    edits: vec![(Span::new(t.span().start, end), String::new())],
                });
            }
            if t.kind() == K::Ident {
                idx += 1;
            }
        }
    });
}

/// `var g = res<G>(); ..; set_res(g)` is `var g = res<mut G>()`, and `set_res(x)` is `insert_res(x)`.
fn res_mut(root: Node<'_>, src: &str, out: &mut Vec<Finding>) {
    let mut handled: Vec<Span> = Vec::new();
    walk(root, &mut |blk| {
        if blk.kind() != K::Block {
            return;
        }
        let kids: Vec<Node<'_>> = blk.child_nodes().collect();
        for (i, st) in kids.iter().enumerate() {
            if st.kind() != K::LetStmt || st.child_token(K::VarKw).is_none() {
                continue;
            }
            let Some(name) = st.child_tokens().find(|t| t.kind() == K::Ident) else {
                continue;
            };
            let Some(acc) = st.child_node(K::AccessExpr) else {
                continue;
            };
            if ident_text(acc).first() != Some(&"res") {
                continue;
            }
            let Some(ty) = acc.child_nodes().find(|c| matches!(c.kind(), K::TypeRef)) else {
                continue;
            };
            if acc.child_tokens().any(|t| t.text() == "mut") {
                continue;
            }
            // every `set_res(name)` statement after the binding, at any depth
            let mut writes: Vec<Node<'_>> = Vec::new();
            for later in &kids[i + 1..] {
                walk(*later, &mut |x| {
                    if x.kind() == K::ExprStmt
                        && let Some(c) = x.child_nodes().next()
                        && let Some(("set_res", _)) = call_of(c)
                    {
                        let a = args_of(c);
                        if a.len() == 1 && a[0].content_span_text(src).trim() == name.text() {
                            writes.push(x);
                        }
                    }
                });
            }
            // a tail `set_res(g)` is a block tail: an ExprStmt-less CallExpr
            if writes.is_empty() {
                continue;
            }
            let mut edits = vec![(
                Span::new(ty.span().start, ty.span().start),
                "mut ".to_string(),
            )];
            for w in &writes {
                handled.push(w.content_span());
                edits.push((line_span(src, w.content_span()), String::new()));
            }
            out.push(Finding {
                span: st.content_span(),
                msg: format!(
                    "`var {} = res<..>()` written back with `set_res`",
                    name.text()
                ),
                help: "write `res<mut R>()`: the binding is written back after each change".into(),
                edits,
            });
        }
    });
    // every other `set_res(x)` is `insert_res(x)`
    walk(root, &mut |n| {
        if let Some(("set_res", callee)) = call_of(n)
            && !handled
                .iter()
                .any(|h| h.start <= n.span().start && n.span().end <= h.end + 1)
            && let Some(t) = callee.child_tokens().find(|t| t.kind() == K::Ident)
        {
            out.push(Finding {
                span: t.span(),
                msg: "`set_res` is `insert_res`".into(),
                help: "`insert_res(value)` replaces the resource".into(),
                edits: vec![(t.span(), "insert_res".into())],
            });
        }
    });
}

/// `insert`, `remove` and `trigger` are methods of `Entity` now: `use ecs::{.., insert}` loses them.
/// `wait_until { .. }` is a keyword block (L4i): `use time::{.., wait_until}` loses it.
fn use_dropped(root: Node<'_>, src: &str, out: &mut Vec<Finding>) {
    const GONE: [(&str, &[&str], &str, &str); 2] = [
        (
            "ecs",
            &["insert", "remove", "trigger"],
            "`insert`, `remove` and `trigger` are methods of `Entity`, not importable names",
            "write `e.insert(c)`, `e.remove<C>()` and `e.trigger(ev)`",
        ),
        (
            "time",
            &["wait_until"],
            "`wait_until` is a keyword block, not an importable name",
            "write `wait_until { condition }`; it needs no `use`",
        ),
    ];
    walk(root, &mut |n| {
        if n.kind() != K::UseDecl {
            return;
        }
        let ids = ident_text(n);
        let Some((module, gone, msg, help)) = GONE.iter().find(|g| ids.first() == Some(&g.0))
        else {
            return;
        };
        if !ids.iter().skip(1).any(|i| gone.contains(i)) {
            return;
        }
        let keep: Vec<&str> = ids
            .iter()
            .skip(1)
            .copied()
            .filter(|i| !gone.contains(i))
            .collect();
        let cs = n.content_span();
        let edit = if keep.is_empty() {
            (line_span(src, cs), String::new())
        } else if keep.len() == 1 {
            (cs, format!("use {module}::{}", keep[0]))
        } else {
            (cs, format!("use {module}::{{{}}}", keep.join(", ")))
        };
        out.push(Finding {
            span: cs,
            msg: (*msg).into(),
            help: (*help).into(),
            edits: vec![edit],
        });
    });
}

/// The modifier comes first, then the attributes: `export @range(0, 10) x: float`.
fn field_order(root: Node<'_>, out: &mut Vec<Finding>) {
    walk(root, &mut |n| {
        if n.kind() != K::FieldDef {
            return;
        }
        let Some(first_attr) = n.child_nodes().find(|c| c.kind() == K::Attr) else {
            return;
        };
        let Some(modifier) = n
            .child_tokens()
            .find(|t| matches!(t.kind(), K::ExportKw | K::VarKw))
        else {
            return;
        };
        if modifier.span().start < first_attr.span().start {
            return;
        }
        // the modifier and the whitespace after it move in front of the first attribute
        let kids: Vec<Node<'_>> = n.children().collect();
        let mut end = modifier.span().end;
        if let Some(i) = kids.iter().position(|k| k.span() == modifier.span()) {
            for w in &kids[i + 1..] {
                if w.kind() == K::Whitespace {
                    end = w.span().end;
                } else {
                    break;
                }
            }
        }
        let at = first_attr.content_span().start;
        out.push(Finding {
            span: modifier.span(),
            msg: "the modifier (`export`, `var`) comes before the attributes of a field".into(),
            help: "write `export @range(0, 10) x: float`".into(),
            edits: vec![
                (Span::new(at, at), format!("{} ", modifier.text())),
                (Span::new(modifier.span().start, end), String::new()),
            ],
        });
    });
}

/// `data X {}`, `validate X(self) {}` and `test "x" {}` are attributes of the `editor` module now.
fn keyword_decls(root: Node<'_>, out: &mut Vec<Finding>) {
    let mut used: std::collections::HashSet<String> = std::collections::HashSet::new();
    for n in root.child_nodes() {
        let toks: Vec<Node<'_>> = n.child_tokens().filter(|t| !t.kind().is_trivia()).collect();
        match n.kind() {
            K::DataDef => {
                if let Some(kw) = toks.first() {
                    out.push(Finding {
                        span: kw.span(),
                        msg: "`data` declarations are the attribute `@data` since L4g".into(),
                        help: "write `@data struct Name { .. }` after `use editor::@data`".into(),
                        edits: vec![(kw.span(), "@data struct".into())],
                    });
                }
            }
            K::ValidateDef => {
                let ids = ident_text(n);
                let rp = n.child_token(K::RParen);
                if let (Some(kw), Some(target), Some(rp)) = (toks.first(), ids.first(), rp) {
                    let base = format!("validate_{}", crate::ecs::snake_case(target));
                    let mut name = base.clone();
                    let mut k = 2;
                    while !used.insert(name.clone()) {
                        name = format!("{base}_{k}");
                        k += 1;
                    }
                    out.push(Finding {
                        span: kw.span(),
                        msg: "`validate` declarations are the attribute `@validate(Type)` since L4g".into(),
                        help: "write `@validate(Type) fn name(self) -> [Problem] { .. }` after `use editor::@validate`".into(),
                        edits: vec![(
                            Span::new(kw.span().start, rp.span().end),
                            format!("@validate({target}) fn {name}(self)"),
                        )],
                    });
                }
            }
            K::TestDef => {
                if let (Some(kw), Some(s)) =
                    (toks.first(), toks.iter().find(|t| t.kind() == K::StringLit))
                {
                    let label = s.text().trim_matches('"');
                    let mut slug: String = label
                        .chars()
                        .map(|c| {
                            if c.is_ascii_alphanumeric() {
                                c.to_ascii_lowercase()
                            } else {
                                '_'
                            }
                        })
                        .collect();
                    while slug.contains("__") {
                        slug = slug.replace("__", "_");
                    }
                    let mut slug = slug.trim_matches('_').to_string();
                    if slug.is_empty() || slug.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                        slug = format!("t_{slug}");
                    }
                    let base = slug.clone();
                    let mut k = 2;
                    while !used.insert(slug.clone()) {
                        slug = format!("{base}_{k}");
                        k += 1;
                    }
                    out.push(Finding {
                        span: kw.span(),
                        msg: "`test \"name\" { .. }` is the attribute `@test(\"name\")` since L4g"
                            .into(),
                        help: "write `@test(\"name\") fn name() { .. }` after `use editor::@test`"
                            .into(),
                        edits: vec![(
                            Span::new(kw.span().start, s.span().end),
                            format!("@test(\"{label}\") fn {slug}()"),
                        )],
                    });
                }
            }
            K::FnDef => {
                used.insert(
                    ident_text(n)
                        .first()
                        .map(|s| s.to_string())
                        .unwrap_or_default(),
                );
            }
            _ => {}
        }
    }
}

/// Attributes are imported with their `@`: `use ecs::{system}` is `use ecs::{@system}`.
fn use_attrs(root: Node<'_>, out: &mut Vec<Finding>) {
    walk(root, &mut |n| {
        if n.kind() != K::UseDecl {
            return;
        }
        let toks: Vec<Node<'_>> = n
            .child_tokens()
            .filter(|t| !t.kind().is_trivia() && t.kind() != K::UseKw)
            .collect();
        let Some(first) = toks.first() else { return };
        let Some(module) = crate::hostmod::module(first.text()) else {
            return;
        };
        for (i, t) in toks.iter().enumerate().skip(1) {
            if t.kind() == K::Ident
                && toks[i - 1].kind() != K::At
                && module
                    .attribute(t.text())
                    .is_some_and(|a| a.companion_of.is_none())
            {
                out.push(Finding {
                    span: t.span(),
                    msg: format!(
                        "an attribute is imported with its `@`: `use {}::@{}`",
                        module.name,
                        t.text()
                    ),
                    help: "write `@` before the name of an attribute in a `use` list".into(),
                    edits: vec![(Span::new(t.span().start, t.span().start), "@".into())],
                });
            }
        }
    });
}

/// `use ecs::{.., set_res}` names `insert_res` now.
fn use_set_res(root: Node<'_>, out: &mut Vec<Finding>) {
    walk(root, &mut |n| {
        if n.kind() == K::UseDecl && ident_text(n).first() == Some(&"ecs") {
            for t in n.child_tokens() {
                if t.kind() == K::Ident && t.text() == "set_res" {
                    out.push(Finding {
                        span: t.span(),
                        msg: "`set_res` is `insert_res`".into(),
                        help: "`insert_res(value)` replaces the resource".into(),
                        edits: vec![(t.span(), "insert_res".into())],
                    });
                }
            }
        }
    });
}

/// The functions a file declares itself (they shadow the old globals).
fn declared_fns(parsed: &Parsed) -> std::collections::HashSet<String> {
    parsed
        .module
        .items
        .iter()
        .filter_map(|i| match i {
            gobo_syntax::ast::Item::Fn(f) => Some(f.name.name.clone()),
            _ => None,
        })
        .collect()
}

/// The text of `n`, in parentheses when it is not a plain postfix expression.
fn receiver_text(n: Node<'_>, src: &str) -> String {
    let t = n.content_span_text(src).trim().to_string();
    let simple = matches!(
        n.kind(),
        K::PathExpr
            | K::FieldExpr
            | K::CallExpr
            | K::IndexExpr
            | K::ParenExpr
            | K::ListExpr
            | K::LiteralExpr
            | K::TupleExpr
            | K::InterpExpr
    );
    if simple { t } else { format!("({t})") }
}

/// The list helpers that are methods now (`map(xs, f)` is `xs.map(f)`).
const LIST_METHODS: [&str; 12] = [
    "map",
    "filter",
    "fold",
    "any",
    "all",
    "contains",
    "index_of",
    "sum",
    "reversed",
    "sort_by",
    "set",
    "first_where",
];

/// Free calls that moved: `insert(e, c)` is `e.insert(c)`, `map(xs, f)` is `xs.map(f)`,
/// `range(n)` is `math::range(n)`, `warn(..)` is `Problem::warn(..)`.
fn free_calls(
    root: Node<'_>,
    src: &str,
    declared: &std::collections::HashSet<String>,
    out: &mut Vec<Finding>,
) {
    walk(root, &mut |n| {
        let Some((name, callee)) = call_of(n) else {
            return;
        };
        if declared.contains(name) {
            return;
        }
        let args = args_of(n);
        let arg_nodes: Vec<Node<'_>> = args.iter().filter_map(|a| a.child_nodes().next()).collect();
        if arg_nodes.len() != args.len() || args.iter().any(|a| a.child_token(K::VarKw).is_some()) {
            return;
        }
        let whole = n.content_span();
        let rest = |from: usize| -> String {
            arg_nodes[from..]
                .iter()
                .map(|a| a.content_span_text(src).trim().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        };
        let (msg, new): (String, String) = match (name, arg_nodes.len()) {
            ("insert", 2) | ("trigger", 2) => (
                format!("`{name}(e, x)` is the method `e.{name}(x)`"),
                format!("{}.{name}({})", receiver_text(arg_nodes[0], src), rest(1)),
            ),
            ("remove", 2) if arg_nodes[1].kind() == K::PathExpr => (
                "`remove(e, C)` is the method `e.remove<C>()`".to_string(),
                format!(
                    "{}.remove<{}>()",
                    receiver_text(arg_nodes[0], src),
                    arg_nodes[1].content_span_text(src).trim()
                ),
            ),
            (m, k) if LIST_METHODS.contains(&m) && k >= 1 => {
                // the free `sort_by(xs, key)` returned a new list: that is `sorted_by` (L4h; `sort_by` sorts in place)
                let to = if m == "sort_by" { "sorted_by" } else { m };
                (
                    format!("`{m}(xs, ..)` is the method `xs.{to}(..)`"),
                    format!("{}.{to}({})", receiver_text(arg_nodes[0], src), rest(1)),
                )
            }
            ("range", 1) => (
                "`range(n)` is `math::range(n)`".to_string(),
                format!("math::range({})", rest(0)),
            ),
            ("warn", 2) | ("error", 2) => (
                format!("`{name}(..)` is `Problem::{name}(..)`"),
                format!("Problem::{name}({})", rest(0)),
            ),
            _ => return,
        };
        let _ = callee;
        out.push(Finding {
            span: whole,
            msg,
            help:
                "the free function is gone; the method (or the module function) is the one spelling"
                    .into(),
            edits: vec![(whole, new)],
        });
    });
}

/// `math::imin` and friends are `math::min` (generic over numbers).
fn renamed_math(root: Node<'_>, out: &mut Vec<Finding>) {
    const NAMES: [(&str, &str); 4] = [
        ("imin", "min"),
        ("imax", "max"),
        ("iabs", "abs"),
        ("iclamp", "clamp"),
    ];
    walk(root, &mut |n| {
        if !matches!(n.kind(), K::PathExpr | K::UseDecl) {
            return;
        }
        let ids: Vec<_> = n.child_tokens().filter(|t| t.kind() == K::Ident).collect();
        if ids.first().map(|t| t.text()) != Some("math") {
            return;
        }
        for t in ids.iter().skip(1) {
            if let Some((_, new)) = NAMES.iter().find(|(o, _)| *o == t.text()) {
                out.push(Finding {
                    span: t.span(),
                    msg: format!(
                        "`math::{}` is `math::{new}` (one function for ints and floats)",
                        t.text()
                    ),
                    help: "`math::min`, `max`, `abs`, `clamp` and `sign` take any number type"
                        .into(),
                    edits: vec![(t.span(), (*new).to_string())],
                });
            }
        }
    });
}

/// L4h: `Vec3(x, y, z)` is `Vec3::new(x, y, z)`; the float methods `x.abs()`, `x.sqrt()`, `a.min(b)`, `a.max(b)` are
/// the `math::` functions (one spelling: the function, which is generic over ints and floats); `ease::out_back`
/// is `Ease::OutBack`; `yield_frame()` is `next_frame()`; `.sort_by(key)` used as a value is `.sorted_by(key)`
/// (it sorts in place now).
/// L4i: a function that can wait is declared `coro` (no inference). By name, over the file: a
/// function is a coroutine when its body (outside closures) waits, uses `wait_until`/`race`/`all`/
/// `tween`, or calls a function of that name that is one. The compiler's `E0232` is the exact
/// check; this rule is what `gobo migrate` writes.
fn coro_marks(root: Node<'_>, out: &mut Vec<Finding>) {
    struct F<'t> {
        node: Node<'t>,
        name: String,
        coro: bool,
        skip: bool,
        direct: bool,
        calls: Vec<String>,
    }
    fn scan<'t>(n: Node<'t>, direct: &mut bool, calls: &mut Vec<String>) {
        for c in n.child_nodes() {
            match c.kind() {
                K::ClosureExpr => continue,
                K::ConcurrentExpr | K::WaitUntilExpr => *direct = true,
                K::CallExpr => {
                    if let Some(callee) = c.child_nodes().next() {
                        let name = match callee.kind() {
                            K::PathExpr => ident_text(callee).last().map(|s| s.to_string()),
                            K::FieldExpr => ident_text(callee).last().map(|s| s.to_string()),
                            _ => None,
                        };
                        if let Some(name) = name {
                            if matches!(
                                name.as_str(),
                                "wait"
                                    | "wait_frames"
                                    | "next_frame"
                                    | "yield_frame"
                                    | "tween"
                                    | "tween_from"
                                    | "animate"
                            ) {
                                *direct = true;
                            }
                            calls.push(name);
                        }
                    }
                }
                _ => {}
            }
            scan(c, direct, calls);
        }
    }
    let mut fns: Vec<F<'_>> = Vec::new();
    walk(root, &mut |n| {
        if n.kind() != K::FnDef {
            return;
        }
        let name = ident_text(n)
            .first()
            .map(|s| s.to_string())
            .unwrap_or_default();
        let skip = n.child_nodes().any(|a| {
            a.kind() == K::Attr
                && ident_text(a)
                    .first()
                    .is_some_and(|x| matches!(*x, "on" | "system" | "test" | "validate"))
        });
        let (mut direct, mut calls) = (false, Vec::new());
        if let Some(b) = n.child_node(K::Block) {
            scan(b, &mut direct, &mut calls);
        }
        fns.push(F {
            node: n,
            name,
            coro: n.child_node(K::CoroMark).is_some(),
            skip,
            direct,
            calls,
        });
    });
    let mut yields: Vec<bool> = fns.iter().map(|f| f.coro || f.direct).collect();
    loop {
        let mut changed = false;
        for i in 0..fns.len() {
            if !yields[i]
                && fns[i]
                    .calls
                    .iter()
                    .any(|c| fns.iter().zip(&yields).any(|(g, y)| *y && &g.name == c))
            {
                yields[i] = true;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    for (f, y) in fns.iter().zip(yields) {
        if !y || f.coro || f.skip {
            continue;
        }
        let Some(kw) = f.node.child_token(K::FnKw) else {
            continue;
        };
        let at = kw.content_span().start;
        out.push(Finding {
            span: kw.content_span(),
            msg: format!("`{}` can wait: declare it `coro`", f.name),
            help: "a function that can suspend is written `coro fn`".into(),
            edits: vec![(Span::new(at, at), "coro ".to_string())],
        });
    }
}

/// L4i: `wait_until(|| cond)` is `wait_until { cond }` (the block reads live state), and the
/// place of `tween(place, ..)` / `tween_from(place, ..)` is marked `var`.
fn l4i_forms(root: Node<'_>, src: &str, out: &mut Vec<Finding>) {
    walk(root, &mut |n| {
        let Some((name, _)) = call_of(n) else { return };
        let args = args_of(n);
        match name {
            "wait_until" if args.len() == 1 => {
                let a = args[0];
                let Some(e) = a.child_nodes().next() else {
                    return;
                };
                let text = if e.kind() == K::ClosureExpr {
                    let body = e
                        .child_nodes()
                        .filter(|c| !matches!(c.kind(), K::ClosureParam | K::RetType))
                        .last();
                    let has_params = e.child_nodes().any(|c| c.kind() == K::ClosureParam);
                    match body {
                        Some(b) if !has_params => {
                            let t = src
                                [b.content_span().start as usize..b.content_span().end as usize]
                                .trim();
                            if b.kind() == K::Block {
                                format!("wait_until {t}")
                            } else {
                                format!("wait_until {{ {t} }}")
                            }
                        }
                        _ => return,
                    }
                } else {
                    let t = &src[e.content_span().start as usize..e.content_span().end as usize];
                    format!("wait_until {{ {}() }}", t.trim())
                };
                out.push(Finding {
                    span: n.content_span(),
                    msg: "`wait_until(..)` is the block form `wait_until { condition }`".into(),
                    help: "the block reads live state every frame (a closure would capture `self` by value)".into(),
                    edits: vec![(n.content_span(), text)],
                });
            }
            "tween" | "tween_from" => {
                let Some(a) = args.first() else { return };
                if a.child_token(K::VarKw).is_none() {
                    let at = a.content_span().start;
                    out.push(Finding {
                        span: a.content_span(),
                        msg: format!("`{name}` changes its first argument: write `var`"),
                        help: format!("`{name}(var self.x, ..)`: mutation is always marked"),
                        edits: vec![(Span::new(at, at), "var ".to_string())],
                    });
                }
            }
            _ => {}
        }
    });
}

fn l4h_forms(
    root: Node<'_>,
    src: &str,
    parsed: &Parsed,
    declared: &std::collections::HashSet<String>,
    out: &mut Vec<Finding>,
) {
    // methods the file declares itself: `a.min(b)` may be theirs
    let mut own: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for it in &parsed.module.items {
        if let gobo_syntax::ast::Item::Impl(im) = it {
            own.extend(im.methods.iter().map(|m| m.name.name.as_str()));
        }
    }
    walk(root, &mut |n| {
        if n.kind() == K::PathExpr {
            // `ease::out_back` (not a call callee of something else): the enum variant
            let toks: Vec<_> = n.child_tokens().filter(|t| !t.kind().is_trivia()).collect();
            if toks.len() == 3 && toks[0].text() == "ease" && toks[1].kind() == K::ColonColon {
                let camel: String = toks[2]
                    .text()
                    .split('_')
                    .map(|w| {
                        let mut c = w.chars();
                        c.next()
                            .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                            .unwrap_or_default()
                    })
                    .collect();
                out.push(Finding {
                    span: n.content_span(),
                    msg: format!("`ease::{}` is `Ease::{camel}`", toks[2].text()),
                    help: "one spelling: the enum variant (`use math::Ease`)".into(),
                    edits: vec![(n.content_span(), format!("Ease::{camel}"))],
                });
            }
            return;
        }
        if n.kind() != K::CallExpr {
            return;
        }
        let Some(callee) = n.child_nodes().next() else {
            return;
        };
        let args = args_of(n);
        let arg_nodes: Vec<Node<'_>> = args.iter().filter_map(|a| a.child_nodes().next()).collect();
        if arg_nodes.len() != args.len() {
            return;
        }
        let whole = n.content_span();
        match callee.kind() {
            K::PathExpr => {
                let ids = ident_text(callee);
                if ids == ["Vec3"] && args.len() == 3 && !declared.contains("Vec3") {
                    out.push(Finding {
                        span: callee.content_span(),
                        msg: "`Vec3(x, y, z)` is `Vec3::new(x, y, z)`".into(),
                        help: "the positional constructor is a function of the type, like `Timer::once`; `Vec3 { x: .., y: .., z: .. }` also works".into(),
                        edits: vec![(callee.content_span(), "Vec3::new".into())],
                    });
                }
                // `dot(a, b)` and `length(v)` are the methods of the vector
                if (ids == ["dot"] && args.len() == 2 || ids == ["length"] && args.len() == 1)
                    && !declared.contains(ids[0])
                {
                    let rest = if ids[0] == "dot" {
                        arg_nodes[1].content_span_text(src).trim().to_string()
                    } else {
                        String::new()
                    };
                    out.push(Finding {
                        span: whole,
                        msg: format!("`{}(..)` is the method of the vector", ids[0]),
                        help: "one spelling: `a.dot(b)`, `v.length()`".into(),
                        edits: vec![(
                            whole,
                            format!("{}.{}({rest})", receiver_text(arg_nodes[0], src), ids[0]),
                        )],
                    });
                }
                if ids == ["yield_frame"] && args.is_empty() && !declared.contains("yield_frame") {
                    out.push(Finding {
                        span: whole,
                        msg: "`yield_frame()` is `next_frame()`".into(),
                        help: "one frame API: `wait_frames(n)`, `next_frame()` (which also gives the frame's `dt`)".into(),
                        edits: vec![(whole, "next_frame()".into())],
                    });
                }
            }
            K::FieldExpr => {
                let Some(recv) = callee.child_nodes().next() else {
                    return;
                };
                let Some(name) = callee
                    .child_tokens()
                    .filter(|t| t.kind() == K::Ident)
                    .last()
                    .map(|t| t.text())
                else {
                    return;
                };
                let applies =
                    matches!((name, args.len()), ("abs" | "sqrt", 0) | ("min" | "max", 1))
                        && !own.contains(name)
                        && !declared.contains(name);
                if applies {
                    let rest = arg_nodes
                        .iter()
                        .map(|a| format!(", {}", a.content_span_text(src).trim()))
                        .collect::<String>();
                    out.push(Finding {
                        span: whole,
                        msg: format!("`x.{name}(..)` is `math::{name}(x, ..)`"),
                        help: "one spelling per operation: the `math` function (generic over ints and floats; `use math`)".into(),
                        edits: vec![(whole, format!("math::{name}({}{rest})", recv.content_span_text(src).trim()))],
                    });
                }
            }
            _ => {}
        }
    });
}

trait Text {
    fn content_span_text<'a>(&self, src: &'a str) -> &'a str;
}
impl Text for Node<'_> {
    fn content_span_text<'a>(&self, src: &'a str) -> &'a str {
        let s = self.content_span();
        &src[s.start as usize..s.end as usize]
    }
}

/// The L4g form of a script: every rule applied until nothing is left to do.
pub fn migrate_l4g(src: &str) -> String {
    migrate_l4g_with(src, &crate::hostgate::type_homes(&[]))
}

/// As [`migrate_l4g`], with the type homes of the host interface.
pub fn migrate_l4g_with(src: &str, homes: &crate::hostgate::TypeHomes) -> String {
    let mut cur = src.to_string();
    for _ in 0..8 {
        let parsed = gobo_syntax::parse_module(&cur);
        if parsed
            .diagnostics
            .iter()
            .any(|d| d.severity == gobo_syntax::Severity::Error)
        {
            break;
        }
        let mut edits: Vec<(Span, String)> = findings_homes(&parsed, &cur, true, Some(homes))
            .into_iter()
            .flat_map(|f| f.edits)
            .collect();
        edits.sort_by_key(|(s, t)| (s.start, s.end, t.clone()));
        edits.dedup();
        if edits.is_empty() {
            break;
        }
        cur = apply(&cur, &edits);
    }
    ensure_math_use(&cur)
}

/// `math::range(..)` and `math::min(..)` need `use math` in the file.
fn ensure_math_use(src: &str) -> String {
    let parsed = gobo_syntax::parse_module(src);
    if parsed
        .diagnostics
        .iter()
        .any(|d| d.severity == gobo_syntax::Severity::Error)
    {
        return src.to_string();
    }
    let imported = parsed.module.items.iter().any(|i| {
        matches!(i, gobo_syntax::ast::Item::Use(u)
            if u.path.first().is_some_and(|p| p.name == "math") && (u.path.len() == 1 && u.names.is_empty() || u.glob))
    });
    let mut used = false;
    walk(parsed.tree.root(), &mut |n| {
        if n.kind() == K::PathExpr {
            let mut toks = n.child_tokens().filter(|t| !t.kind().is_trivia());
            if toks.next().is_some_and(|t| t.text() == "math")
                && toks.next().is_some_and(|t| t.kind() == K::ColonColon)
            {
                used = true;
            }
        }
    });
    if !used || imported {
        return src.to_string();
    }
    let sc = crate::hostgate::scan(&parsed);
    let (at, text) = crate::hostgate::use_edit(src, sc.uses_end, "use math");
    apply(src, &[(at, text)])
}
