//! Navigation and display: hover, go to definition, references, document highlights, rename,
//! the document outline and workspace symbols. Each returns the protocol's JSON value, built from
//! the file's [`FileAnalysis`] and the byte offsets of the request.
use crate::json::{Json, obj};
use crate::resolve::{DefId, DefKind, Origin};
use crate::semantic::FileAnalysis;
use crate::text::LineIndex;
use crate::workspace::{DocKind, Document, Workspace, uri_to_path};
use gobo_syntax::Span;
use gobo_syntax::ast::*;

pub fn pos_json(doc: &Document, offset: u32) -> Json {
    let p = doc.pos(offset);
    obj([("line", p.line.into()), ("character", p.character.into())])
}

pub fn range_json(doc: &Document, s: Span) -> Json {
    obj([
        ("start", pos_json(doc, s.start)),
        ("end", pos_json(doc, s.end)),
    ])
}

/// A range in a text that is not an open document.
pub fn range_in(text: &str, lines: &LineIndex, s: Span) -> Json {
    let (a, b) = lines.range(text, s);
    obj([
        (
            "start",
            obj([("line", a.line.into()), ("character", a.character.into())]),
        ),
        (
            "end",
            obj([("line", b.line.into()), ("character", b.character.into())]),
        ),
    ])
}

/// The text behind an uri: an open document, an interface file, or the file on disk.
pub fn text_of(ws: &Workspace, uri: &str) -> Option<String> {
    if let Some(d) = ws.doc(uri) {
        return Some(d.text.clone());
    }
    let m = ws.interface();
    if let Some((_, a, b)) = m.files.iter().find(|f| f.0 == uri) {
        return m
            .text
            .get(*a as usize..(*b as usize).saturating_sub(1))
            .map(str::to_string);
    }
    std::fs::read_to_string(uri_to_path(uri)?).ok()
}

/// `{uri, range}` of a definition, if it has a place to go to.
pub fn def_location(ws: &Workspace, doc: &Document, a: &FileAnalysis, def: DefId) -> Option<Json> {
    let d = &a.index.defs[def];
    match d.origin {
        Origin::User => Some(obj([
            ("uri", doc.uri.clone().into()),
            ("range", range_json(doc, d.span)),
        ])),
        Origin::Prelude | Origin::Asset | Origin::Builtin => None,
        Origin::Project(i) => {
            let uri = a.project.as_ref()?.files.get(i)?.uri.clone();
            let text = text_of(ws, &uri)?;
            let lines = LineIndex::new(&text, ws.enc);
            Some(obj([
                ("uri", uri.into()),
                ("range", range_in(&text, &lines, d.span)),
            ]))
        }
        Origin::Interface(i) => {
            let uri = ws.interface_uri(i)?;
            let text = text_of(ws, &uri)?;
            let lines = LineIndex::new(&text, ws.enc);
            Some(obj([
                ("uri", uri.into()),
                ("range", range_in(&text, &lines, d.span)),
            ]))
        }
    }
}

// ---- hover ---------------------------------------------------------------------------------

/// What the Details panel will show for an export, from its attributes: "Shown in Details as a
/// slider 0 to 180 deg, group Motion".
pub fn details_line(detail: &str, attrs: &[String]) -> String {
    let ty = detail.split_once(": ").map_or("", |(_, t)| t).trim();
    let arg = |name: &str| -> Option<String> {
        attrs.iter().find_map(|a| {
            let a = a.strip_prefix('@')?;
            let (n, rest) = a.split_once('(').unwrap_or((a, ""));
            (n == name).then(|| rest.trim_end_matches(')').trim().to_string())
        })
    };
    let has = |name: &str| {
        attrs
            .iter()
            .any(|a| a.trim_start_matches('@').starts_with(name))
    };
    if has("hidden") {
        return "Hidden in Details (`@hidden`)".to_string();
    }
    let mut how = if let Some(r) = arg("range") {
        let (lo, hi) = r.split_once(',').unwrap_or((&r, ""));
        format!("a slider {} to {}", lo.trim(), hi.trim())
    } else {
        match ty {
            "bool" => "a checkbox".to_string(),
            "int" | "float" => "a number field".to_string(),
            "string" if has("multiline") => "a text area".to_string(),
            "string" => "a text field".to_string(),
            "Vec2" | "Vec3" | "Vec4" => "a vector field".to_string(),
            "Quat" => "rotation fields (degrees)".to_string(),
            "Color" => "a colour picker".to_string(),
            "Entity" => "an entity picker".to_string(),
            "Curve" => "a curve editor".to_string(),
            "Gradient" => "a gradient editor".to_string(),
            t if t.starts_with("Asset<") => "an asset picker".to_string(),
            t if t.starts_with('[') => "a list".to_string(),
            t if t.starts_with("Map<") => "a map".to_string(),
            _ => "a field".to_string(),
        }
    };
    if let Some(u) = arg("unit") {
        let u = u.trim_matches('"');
        if how.starts_with("a slider") {
            how.push_str(&format!(" {u}"));
        } else {
            how.push_str(&format!(" ({u})"));
        }
    }
    if let Some(g) = arg("group") {
        how.push_str(&format!(", group {}", g.trim_matches('"')));
    }
    if has("readonly") {
        how.push_str(", read-only");
    }
    format!("Shown in Details as {how}")
}

const INTRINSIC_DOCS: &[(&str, &str, &str)] = &[
    (
        "Vec3",
        "Vec3 { x: float, y: float, z: float }  /  Vec3::new(x, y, z) -> Vec3",
        "A three-component vector (f32 components); write `Vec3 { x: 1.0, y: 2.0, z: 0.0 }` or `Vec3::new(1.0, 2.0, 0.0)`; integer literals are accepted for the components.",
    ),
    ("dot", "fn dot(self, o: Vec3) -> float", "The dot product."),
    (
        "length",
        "fn length(self) -> float",
        "The length of a vector.",
    ),
    (
        "wait",
        "coro fn wait(seconds: float)",
        "Suspend the coroutine for `seconds`. Waits are drift-free: a chained wait counts from the previous due time.",
    ),
    (
        "wait_frames",
        "coro fn wait_frames(n: int)",
        "Suspend the coroutine for `n` frames.",
    ),
    (
        "yield_frame",
        "coro fn yield_frame()",
        "Suspend until the next frame.",
    ),
    (
        "next_frame",
        "coro fn next_frame() -> float",
        "Suspend until the next frame and return its `dt`.",
    ),
    (
        "fail",
        "fn fail(message: string) -> !",
        "Stop the script with a trap (the instance faults, others keep running).",
    ),
    (
        "assert",
        "fn assert(cond: bool, message: string)",
        "Trap when `cond` is false.",
    ),
    (
        "assert_eq",
        "fn assert_eq(left: T, right: T)",
        "Trap unless the two values are equal.",
    ),
    (
        "tween",
        "coro fn tween(var place, to, secs: float, ease: Ease)",
        "Move `place` to `to` over `secs` seconds with an easing curve.",
    ),
    (
        "wait_until",
        "wait_until { condition }",
        "Suspend until the block is true. It is checked every frame and reads live state (`self` included), unlike a closure.",
    ),
    (
        "race",
        "race { a  b }",
        "Run every statement of the block as a task and finish with the first; the others are cancelled.",
    ),
    (
        "all",
        "all { a  b }",
        "Run every statement of the block as a task and finish when all have.",
    ),
];

/// Every name the compiler gives meaning to without a declaration.
pub fn intrinsics() -> impl Iterator<Item = (&'static str, &'static str, &'static str)> {
    INTRINSIC_DOCS.iter().copied()
}

pub fn intrinsic_doc(name: &str) -> Option<(&'static str, &'static str)> {
    INTRINSIC_DOCS
        .iter()
        .find(|(n, _, _)| *n == name)
        .map(|(_, s, d)| (*s, *d))
}

pub fn word_at(text: &str, offset: u32) -> Option<(Span, &str)> {
    let b = text.as_bytes();
    let o = (offset as usize).min(b.len());
    let ident = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let mut s = o;
    while s > 0 && ident(b[s - 1]) {
        s -= 1;
    }
    let mut e = o;
    while e < b.len() && ident(b[e]) {
        e += 1;
    }
    (s < e).then(|| (Span::new(s as u32, e as u32), &text[s..e]))
}

/// What the host registry says about the word at `span`: `@system` (an attribute), `.despawn`
/// (a method of `Entity`), `spawn` or `query` (a function of a module), `Transform` (a type and the
/// module it is imported from).
fn registry_doc(text: &str, span: Span, w: &str) -> Option<String> {
    use gobo_core::hostmod;
    let before = text[..span.start as usize].trim_end();
    if before.ends_with('@') {
        let (m, a) = hostmod::module_with_attr(w)?;
        return Some(format!(
            "```gobo\n{}\n```\n\n{}\n\n_attribute of the host module `{}`: `use {}::@{}`_",
            a.usage,
            a.doc,
            m.name,
            m.name,
            a.companion_of.unwrap_or(a.name)
        ));
    }
    if before.ends_with('.') {
        let (m, me) = hostmod::modules()
            .into_iter()
            .find_map(|m| m.methods.iter().find(|me| me.name == w).map(|me| (m, me)))?;
        return Some(format!(
            "```gobo\n{}\n```\n\n{}\n\n_a method of `{}`, declared by the host module `{}`_",
            me.signature, me.doc, me.ty, m.name
        ));
    }
    let (m, f) = hostmod::modules()
        .into_iter()
        .find_map(|m| m.function(w).map(|f| (m, f)))?;
    Some(format!(
        "```gobo\n{}\n```\n\n{}\n\n_function of the host module `{}`: `use {}::{}`_",
        f.signature, f.doc, m.name, m.name, f.name
    ))
}

pub fn hover(doc: &Document, a: &FileAnalysis, offset: u32) -> Json {
    let md = |s: String, span: Span| {
        obj([
            (
                "contents",
                obj([("kind", "markdown".into()), ("value", s.into())]),
            ),
            ("range", range_json(doc, span)),
        ])
    };
    // the path of `use asset "..."`: what the asset's schema offers
    if let Some(info) = a
        .assets
        .iter()
        .find(|i| i.path_span.start <= offset && offset <= i.path_span.end)
    {
        return md(info.summary(), info.path_span);
    }
    if let Some((span, id)) = a.index.at(offset) {
        let d = &a.index.defs[id];
        let mut head = d.detail.clone();
        match d.kind {
            DefKind::Local => {
                let var = a
                    .core
                    .trace
                    .locals
                    .iter()
                    .find(|l| l.span == d.span)
                    .is_some_and(|l| l.mutable);
                head = format!("{} {head}", if var { "var" } else { "let" });
            }
            DefKind::Param => head = format!("(parameter) {head}"),
            DefKind::SelfParam => head = format!("(self) {head}"),
            DefKind::Export => head = format!("export {head}"),
            DefKind::State => head = format!("var {head}"),
            DefKind::Field => head = format!("(field) {head}"),
            _ => {}
        }
        let mut out = format!("```gobo\n{head}\n```");
        if !d.doc.is_empty() {
            out.push_str("\n\n");
            out.push_str(&d.doc);
        }
        if d.kind == DefKind::Export {
            out.push_str("\n\n");
            out.push_str(&details_line(&d.detail, &d.attrs));
        }
        if matches!(d.kind, DefKind::Coro | DefKind::CoroMethod) {
            out.push_str(
                "\n\n_a coroutine: it can `wait`; a reload restarts it unless `@reload(finish)`_",
            );
        } else if d.mutating {
            out.push_str("\n\n_changes the receiver (`var self`)_");
        }
        if d.origin == Origin::Prelude {
            out.push_str("\n\n_standard prelude_");
        }
        return md(out, span);
    }
    // the host registry: the functions, attributes, types and methods a host module declares
    if let Some((span, w)) = word_at(&doc.text, offset)
        && let Some(text) = registry_doc(&doc.text, span, w)
    {
        return md(text, span);
    }
    // an intrinsic: no declaration to point at
    if let Some((span, w)) = word_at(&doc.text, offset)
        && let Some((sig, text)) = intrinsic_doc(w)
    {
        return md(format!("```gobo\n{sig}\n```\n\n{text}"), span);
    }
    match a.expr_at(offset) {
        Some((span, ty)) if !ty.contains("error") && !ty.is_empty() => {
            let src = doc
                .text
                .get(span.start as usize..span.end as usize)
                .unwrap_or("");
            let short = if src.len() <= 60 && !src.contains('\n') {
                format!("{src}: {ty}")
            } else {
                ty
            };
            md(format!("```gobo\n{short}\n```"), span)
        }
        _ => Json::Null,
    }
}

pub fn definition(ws: &Workspace, doc: &Document, a: &FileAnalysis, offset: u32) -> Json {
    a.index
        .at(offset)
        .and_then(|(_, id)| def_location(ws, doc, a, id))
        .unwrap_or(Json::Null)
}

/// The file a definition of this analysis is declared in, with its name and place there (the
/// identity another file's analysis finds it by). `None` for the prelude, the host and the like.
fn def_identity(doc: &Document, a: &FileAnalysis, def: DefId) -> Option<(String, String, Span)> {
    let d = &a.index.defs[def];
    match d.origin {
        Origin::User => Some((doc.uri.clone(), d.name.clone(), d.span)),
        Origin::Project(i) => Some((
            a.project.as_ref()?.files.get(i)?.uri.clone(),
            d.name.clone(),
            d.span,
        )),
        _ => None,
    }
}

/// Every use, in the other files of the project, of a definition declared in this file or in one
/// of them: `(uri, ranges)`. Files that are not open are read from disk.
fn project_uses(
    ws: &Workspace,
    doc: &Document,
    a: &FileAnalysis,
    def: DefId,
    include_declaration: bool,
) -> Vec<(String, Vec<Json>)> {
    let (Some(ctx), Some((ident_uri, name, span))) =
        (a.project.as_ref(), def_identity(doc, a, def))
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for f in &ctx.files {
        if f.uri == doc.uri {
            continue;
        }
        let owned;
        let od: &Document = match ws.doc(&f.uri) {
            Some(d) => d,
            None => match ws.disk_document(&f.uri) {
                Some(d) => {
                    owned = d;
                    &owned
                }
                None => continue,
            },
        };
        let Some(oa) = ws.analysis_for(od) else {
            continue;
        };
        let Some(oid) = oa.index.defs.iter().position(|x| {
            x.name == name
                && x.span == span
                && match x.origin {
                    Origin::User => f.uri == ident_uri,
                    Origin::Project(j) => oa
                        .project
                        .as_ref()
                        .and_then(|c| c.files.get(j))
                        .is_some_and(|pf| pf.uri == ident_uri),
                    _ => false,
                }
        }) else {
            continue;
        };
        let d = &oa.index.defs[oid];
        let ranges: Vec<Json> = oa
            .index
            .uses_of(oid)
            .into_iter()
            .map(|(s, _)| s)
            .filter(|s| include_declaration || !(d.origin == Origin::User && *s == d.span))
            .map(|s| range_json(od, s))
            .collect();
        if !ranges.is_empty() {
            out.push((f.uri.clone(), ranges));
        }
    }
    out
}

pub fn references(
    ws: &Workspace,
    doc: &Document,
    a: &FileAnalysis,
    offset: u32,
    include_declaration: bool,
) -> Json {
    let Some((_, id)) = a.index.at(offset) else {
        return Json::Arr(vec![]);
    };
    let d = &a.index.defs[id];
    let mut out: Vec<Json> = Vec::new();
    for (span, _) in a.index.uses_of(id) {
        if !include_declaration && d.origin == Origin::User && span == d.span {
            continue;
        }
        out.push(obj([
            ("uri", doc.uri.clone().into()),
            ("range", range_json(doc, span)),
        ]));
    }
    // the other files of the project
    for (uri, ranges) in project_uses(ws, doc, a, id, include_declaration) {
        for r in ranges {
            out.push(obj([("uri", uri.clone().into()), ("range", r)]));
        }
    }
    // other open scripts that use the same host or interface name
    if !matches!(d.origin, Origin::User | Origin::Project(_)) {
        for other in ws.docs() {
            if other.uri == doc.uri || other.kind != DocKind::Script {
                continue;
            }
            if let Some(oa) = ws.analysis(&other.uri)
                && let Some(oid) = oa
                    .index
                    .defs
                    .iter()
                    .position(|x| x.origin == d.origin && x.name == d.name && x.span == d.span)
            {
                for (span, _) in oa.index.uses_of(oid) {
                    out.push(obj([
                        ("uri", other.uri.clone().into()),
                        ("range", range_json(other, span)),
                    ]));
                }
            }
        }
        if include_declaration && let Some(l) = def_location(ws, doc, a, id) {
            out.push(l);
        }
    }
    Json::Arr(out)
}

pub fn highlights(doc: &Document, a: &FileAnalysis, offset: u32) -> Json {
    let Some((_, id)) = a.index.at(offset) else {
        return Json::Arr(vec![]);
    };
    Json::Arr(
        a.index
            .uses_of(id)
            .into_iter()
            .map(|(s, write)| {
                obj([
                    ("range", range_json(doc, s)),
                    ("kind", (if write { 3 } else { 2 }).into()),
                ])
            })
            .collect(),
    )
}

// ---- rename --------------------------------------------------------------------------------

const KEYWORDS: &[&str] = &[
    "fn",
    "let",
    "var",
    "if",
    "else",
    "while",
    "for",
    "in",
    "loop",
    "break",
    "continue",
    "return",
    "match",
    "struct",
    "data",
    "enum",
    "trait",
    "impl",
    "use",
    "test",
    "validate",
    "behaviour",
    "component",
    "event",
    "message",
    "resource",
    "system",
    "on",
    "requires",
    "export",
    "coro",
    "race",
    "all",
    "wait_until",
    "true",
    "false",
    "none",
    "and",
    "or",
    "not",
    "as",
    "self",
];

pub fn keywords() -> &'static [&'static str] {
    KEYWORDS
}

pub fn prepare_rename(doc: &Document, a: &FileAnalysis, offset: u32) -> Result<Json, String> {
    let Some((span, id)) = a.index.at(offset) else {
        return Err("there is no name to rename here".into());
    };
    let d = &a.index.defs[id];
    if !matches!(d.origin, Origin::User | Origin::Project(_)) {
        return Err(format!(
            "`{}` is declared by the host or the prelude and cannot be renamed here",
            d.name
        ));
    }
    if matches!(d.kind, DefKind::Hook | DefKind::Module) {
        return Err("a hook name is fixed by the host".into());
    }
    Ok(obj([
        ("range", range_json(doc, span)),
        ("placeholder", d.name.clone().into()),
    ]))
}

/// The edits of a rename: every use, and `@was("old")` in front of an exported field or a variant
/// (so scenes and assets written with the old name migrate).
pub fn rename(
    ws: &Workspace,
    doc: &Document,
    a: &FileAnalysis,
    offset: u32,
    new_name: &str,
) -> Result<Json, String> {
    prepare_rename(doc, a, offset)?;
    let ok = !new_name.is_empty()
        && new_name
            .chars()
            .next()
            .is_some_and(|c| c.is_alphabetic() || c == '_')
        && new_name.chars().all(|c| c.is_alphanumeric() || c == '_');
    if !ok || KEYWORDS.contains(&new_name) {
        return Err(format!("`{new_name}` is not a valid name"));
    }
    let (_, id) = a.index.at(offset).ok_or("no name here")?;
    let d = &a.index.defs[id];
    if a.index.defs.iter().any(|o| {
        o.origin == Origin::User
            && o.name == new_name
            && o.parent == d.parent
            && o.kind == d.kind
            && !d.kind.is_local()
    }) {
        return Err(format!("`{new_name}` already exists here"));
    }
    let mut edits: Vec<Json> = a
        .index
        .uses_of(id)
        .into_iter()
        .map(|(s, _)| obj([("range", range_json(doc, s)), ("newText", new_name.into())]))
        .collect();
    let wants_was = matches!(d.kind, DefKind::Export | DefKind::Variant)
        || (d.kind == DefKind::Field
            && d.parent
                .is_some_and(|p| a.index.defs[p].kind == DefKind::Data));
    if ws.rename_adds_was
        && wants_was
        && d.origin == Origin::User
        && !d.attrs.iter().any(|x| x.starts_with("@was"))
    {
        edits.push(obj([
            (
                "range",
                // after the modifier and the attributes, in front of the name: `export @was(..) name`
                range_json(doc, Span::new(d.span.start, d.span.start)),
            ),
            ("newText", format!("@was(\"{}\") ", d.name).into()),
        ]));
    }
    // a name of another file of the project is renamed there too
    let mut changes: Vec<(String, Json)> = vec![(doc.uri.clone(), Json::Arr(edits))];
    for (uri, ranges) in project_uses(ws, doc, a, id, true) {
        let es = ranges
            .into_iter()
            .map(|r| obj([("range", r), ("newText", new_name.into())]))
            .collect();
        changes.push((uri, Json::Arr(es)));
    }
    Ok(obj([("changes", Json::Obj(changes))]))
}

// ---- symbols -------------------------------------------------------------------------------

pub struct Sym {
    pub name: String,
    pub kind: u32,
    pub detail: String,
    pub full: Span,
    pub sel: Span,
    pub children: Vec<Sym>,
}

fn ty_s(t: &TypeExpr) -> String {
    crate::resolve::ty_text(t)
}

/// The declarations of a file as an outline tree, from the AST (it works on files that do not
/// type-check). `detail` is `tag · type`: the Studio's outline shows the tag (`export`, `var`,
/// `coro`, `behaviour`, `enum`).
pub fn declared_symbols(m: &Module) -> Vec<Sym> {
    const CLASS: u32 = 5;
    const METHOD: u32 = 6;
    const FIELD: u32 = 8;
    const ENUM: u32 = 10;
    const IFACE: u32 = 11;
    const FUNCTION: u32 = 12;
    const MEMBER: u32 = 22;
    const STRUCT: u32 = 23;
    const EVENT: u32 = 24;
    let fn_sym = |f: &FnDecl, kind: u32, tag: &str| Sym {
        name: f.name.name.clone(),
        kind,
        detail: format!(
            "{tag} · ({}){}",
            f.params
                .iter()
                .filter(|p| p.name.name != "self")
                .map(|p| format!("{}: {}", p.name.name, ty_s(&p.ty)))
                .collect::<Vec<_>>()
                .join(", "),
            f.ret
                .as_ref()
                .map_or(String::new(), |t| format!(" -> {}", ty_s(t)))
        ),
        full: f.span,
        sel: f.name.span,
        children: vec![],
    };
    let fields = |fs: &[FieldDecl], in_behaviour: bool| -> Vec<Sym> {
        fs.iter()
            .map(|f| Sym {
                name: f.name.name.clone(),
                kind: FIELD,
                detail: format!(
                    "{} · {}",
                    if f.export {
                        "export"
                    } else if in_behaviour {
                        "var"
                    } else {
                        "field"
                    },
                    ty_s(&f.ty)
                ),
                full: f.span,
                sel: f.name.span,
                children: vec![],
            })
            .collect()
    };
    let mut out = Vec::new();
    for it in &m.items {
        match it {
            Item::Fn(f) => out.push(fn_sym(f, FUNCTION, if f.coro { "coro" } else { "fn" })),
            Item::System(f) => out.push(fn_sym(f, FUNCTION, "system")),
            Item::Struct(s) => out.push(Sym {
                name: s.name.name.clone(),
                kind: STRUCT,
                detail: (if s.data { "data" } else { "struct" }).into(),
                full: s.span,
                sel: s.name.span,
                children: fields(&s.fields, false),
            }),
            Item::Ecs(e) => out.push(Sym {
                name: e.decl.name.name.clone(),
                kind: STRUCT,
                detail: match e.kind {
                    EcsKind::Component => "component",
                    EcsKind::Event => "event",
                    EcsKind::Message => "message",
                    EcsKind::Resource => "resource",
                }
                .into(),
                full: e.decl.span,
                sel: e.decl.name.span,
                children: fields(&e.decl.fields, false),
            }),
            Item::Enum(e) => out.push(Sym {
                name: e.name.name.clone(),
                kind: ENUM,
                detail: "enum".into(),
                full: e.span,
                sel: e.name.span,
                children: e
                    .variants
                    .iter()
                    .map(|v| Sym {
                        name: v.name.name.clone(),
                        kind: MEMBER,
                        detail: "variant".into(),
                        full: v.span,
                        sel: v.name.span,
                        children: vec![],
                    })
                    .collect(),
            }),
            Item::Trait(t) => out.push(Sym {
                name: t.name.name.clone(),
                kind: IFACE,
                detail: "trait".into(),
                full: t.span,
                sel: t.name.span,
                children: t.methods.iter().map(|f| fn_sym(f, METHOD, "fn")).collect(),
            }),
            Item::Impl(i) => out.push(Sym {
                name: format!("impl {}", ty_s(&i.ty)),
                kind: CLASS,
                detail: "impl".into(),
                full: i.span,
                sel: i.ty.span,
                children: i
                    .methods
                    .iter()
                    .map(|f| fn_sym(f, METHOD, if f.coro { "coro" } else { "fn" }))
                    .collect(),
            }),
            Item::Behaviour(b) => {
                let mut children = fields(&b.fields, true);
                for h in &b.hooks {
                    children.push(Sym {
                        name: format!("on {}", h.name.name),
                        kind: EVENT,
                        detail: "hook".into(),
                        full: h.span,
                        sel: h.name.span,
                        children: vec![],
                    });
                }
                for f in &b.fns {
                    children.push(fn_sym(f, METHOD, if f.coro { "coro" } else { "fn" }));
                }
                children.sort_by_key(|c| c.full.start);
                out.push(Sym {
                    name: b.name.name.clone(),
                    kind: CLASS,
                    detail: "behaviour".into(),
                    full: b.span,
                    sel: b.name.span,
                    children,
                });
            }
            Item::Validate(v) => out.push(Sym {
                name: format!("validate {}", v.target.name),
                kind: FUNCTION,
                detail: "validate".into(),
                full: v.span,
                sel: v.target.span,
                children: vec![],
            }),
            Item::Test(t) => out.push(Sym {
                name: format!("test \"{}\"", t.name),
                kind: FUNCTION,
                detail: "test".into(),
                full: t.span,
                sel: Span::new(t.span.start, t.span.start),
                children: vec![],
            }),
            Item::Use(_) | Item::UseAsset(_) | Item::Module(_) => {}
        }
    }
    out
}

fn sym_json(doc: &Document, s: &Sym) -> Json {
    let full = s.full;
    // the selection range must be inside the range
    let sel = if s.sel.start >= full.start && s.sel.end <= full.end {
        s.sel
    } else {
        full
    };
    obj([
        ("name", s.name.clone().into()),
        ("detail", s.detail.clone().into()),
        ("kind", s.kind.into()),
        ("range", range_json(doc, full)),
        ("selectionRange", range_json(doc, sel)),
        (
            "children",
            Json::Arr(s.children.iter().map(|c| sym_json(doc, c)).collect()),
        ),
    ])
}

pub fn document_symbols(doc: &Document) -> Json {
    Json::Arr(
        declared_symbols(&doc.parsed.module)
            .iter()
            .map(|s| sym_json(doc, s))
            .collect(),
    )
}

/// Fuzzy match: every character of `q` appears in `name` in order (case-insensitive).
pub fn fuzzy(q: &str, name: &str) -> bool {
    let mut it = name.chars().flat_map(char::to_lowercase);
    q.chars()
        .flat_map(char::to_lowercase)
        .all(|c| it.by_ref().any(|n| n == c))
}

fn collect_symbols(
    syms: &[Sym],
    container: Option<&str>,
    q: &str,
    uri: &str,
    text: &str,
    lines: &LineIndex,
    out: &mut Vec<Json>,
) {
    for s in syms {
        if fuzzy(q, &s.name) {
            let mut o = obj([
                ("name", s.name.clone().into()),
                ("kind", s.kind.into()),
                (
                    "location",
                    obj([
                        ("uri", uri.into()),
                        ("range", range_in(text, lines, s.full)),
                    ]),
                ),
            ]);
            if let Some(c) = container {
                o.set("containerName", c.into());
            }
            out.push(o);
        }
        collect_symbols(&s.children, Some(&s.name), q, uri, text, lines, out);
    }
}

pub fn workspace_symbols(ws: &Workspace, query: &str) -> Json {
    let mut out = Vec::new();
    for d in ws.docs().filter(|d| d.kind == DocKind::Script) {
        collect_symbols(
            &declared_symbols(&d.parsed.module),
            None,
            query,
            &d.uri,
            &d.text,
            &d.lines,
            &mut out,
        );
    }
    for (uri, p) in ws.disk_scripts() {
        if let Some(text) = text_of(ws, uri) {
            let lines = LineIndex::new(&text, ws.enc);
            collect_symbols(
                &declared_symbols(&p.module),
                None,
                query,
                uri,
                &text,
                &lines,
                &mut out,
            );
        }
    }
    Json::Arr(out.into_iter().take(300).collect())
}
