//! Completion. The context is read from the text before the cursor (it must work on half-written
//! code), the candidates from the file's name index, the type trace and the project's interfaces:
//! members after `.` (the receiver's type comes from the checker, with a placeholder identifier
//! when the file does not parse), `Enum::` and `ease::`, `query<` / `get<` / `has<` / `res<`,
//! `@` and `@reload(`, `on `, struct-literal fields, `use asset "` paths, and then keywords,
//! locals, fields and globals.
use crate::json::{Json, obj};
use crate::nav::{details_line, intrinsics, keywords, range_json};
use crate::resolve::{DefKind, Origin};
use crate::semantic::FileAnalysis;
use crate::workspace::{Document, Workspace};
use gobo_core::ecs::HookKind;
use gobo_syntax::Span;
use std::collections::HashSet;

mod kind {
    pub const METHOD: u32 = 2;
    pub const FUNCTION: u32 = 3;
    pub const FIELD: u32 = 5;
    pub const VARIABLE: u32 = 6;
    pub const CLASS: u32 = 7;
    pub const MODULE: u32 = 9;
    pub const PROPERTY: u32 = 10;
    pub const VALUE: u32 = 12;
    pub const ENUM: u32 = 13;
    pub const KEYWORD: u32 = 14;
    pub const FILE: u32 = 17;
    pub const ENUM_MEMBER: u32 = 20;
    pub const STRUCT: u32 = 22;
    pub const EVENT: u32 = 23;
}

struct Items {
    out: Vec<Json>,
    seen: HashSet<String>,
}

impl Items {
    fn new() -> Items {
        Items {
            out: Vec::new(),
            seen: HashSet::new(),
        }
    }
    fn add(&mut self, label: &str, k: u32, detail: &str, doc: &str, sort: &str) {
        self.add_with(label, k, detail, doc, sort, None);
    }
    fn add_with(
        &mut self,
        label: &str,
        k: u32,
        detail: &str,
        doc: &str,
        sort: &str,
        insert: Option<&str>,
    ) {
        if !self.seen.insert(format!("{label}\u{0}{k}")) {
            return;
        }
        let mut o = obj([
            ("label", label.into()),
            ("kind", k.into()),
            ("sortText", format!("{sort}{label}").into()),
        ]);
        if !detail.is_empty() {
            o.set("detail", detail.into());
        }
        if !doc.is_empty() {
            o.set(
                "documentation",
                obj([("kind", "markdown".into()), ("value", doc.into())]),
            );
        }
        if let Some(i) = insert {
            o.set("insertText", i.into());
            if i.contains("$0") || i.contains("${") {
                o.set("insertTextFormat", 2u32.into());
            }
        }
        self.out.push(o);
    }
    /// An item of another file of the project, with the edit that imports it (`use module::Name`).
    fn add_import(&mut self, label: &str, k: u32, detail: &str, doc: &str, sort: &str, edit: Json) {
        if !self.seen.insert(format!("{label}\u{0}{k}")) {
            return;
        }
        let mut o = obj([
            ("label", label.into()),
            ("kind", k.into()),
            ("sortText", format!("{sort}{label}").into()),
            ("detail", detail.into()),
            ("additionalTextEdits", Json::Arr(vec![edit])),
        ]);
        if !doc.is_empty() {
            o.set(
                "documentation",
                obj([("kind", "markdown".into()), ("value", doc.into())]),
            );
        }
        self.out.push(o);
    }
    fn with_edit(&mut self, label: &str, k: u32, detail: &str, edit: Json) {
        let mut o = obj([
            ("label", label.into()),
            ("kind", k.into()),
            ("textEdit", edit),
        ]);
        if !detail.is_empty() {
            o.set("detail", detail.into());
        }
        self.out.push(o);
    }
    /// The items sorted by `sortText` (the order of a hash map must not leak into the answer).
    fn json(mut self) -> Json {
        let key = |j: &Json| {
            j.get("sortText")
                .and_then(Json::as_str)
                .unwrap_or("")
                .to_string()
        };
        self.out.sort_by_key(key);
        obj([
            ("isIncomplete", false.into()),
            ("items", Json::Arr(self.out)),
        ])
    }
}

fn is_ident(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

pub fn snake_case(s: &str) -> String {
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if c.is_uppercase() {
            if i > 0 {
                out.push('_');
            }
            out.extend(c.to_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

fn def_kind_to_item(k: DefKind) -> u32 {
    match k {
        DefKind::Function | DefKind::Coro | DefKind::HostFn | DefKind::System => kind::FUNCTION,
        DefKind::Method | DefKind::CoroMethod => kind::METHOD,
        DefKind::Struct
        | DefKind::Data
        | DefKind::Component
        | DefKind::Event
        | DefKind::Message
        | DefKind::Resource => kind::STRUCT,
        DefKind::Enum => kind::ENUM,
        DefKind::Variant => kind::ENUM_MEMBER,
        DefKind::Trait | DefKind::Behaviour | DefKind::TypeParam => kind::CLASS,
        DefKind::Export | DefKind::State | DefKind::Field => kind::FIELD,
        DefKind::Hook => kind::EVENT,
        DefKind::Module => kind::MODULE,
        DefKind::Param | DefKind::SelfParam | DefKind::Local | DefKind::Test => kind::VARIABLE,
    }
}

const BUILTIN_TYPES: &[&str] = &[
    "int", "float", "bool", "string", "Vec3", "Entity", "Option", "Result", "Map", "Set", "Asset",
];

/// The key the prelude's `impl` blocks of a built-in type are filed under (`[]` for lists, `?` for options).
pub fn method_owner(ty: &str) -> Option<&'static str> {
    let t = ty.trim();
    if t.starts_with('[') {
        Some("[]")
    } else if t.ends_with('?') {
        Some("?")
    } else {
        None
    }
}

/// Methods the language itself gives its own types: the ones the checker builds in (the in-place list
/// methods, `len`, the map and set methods). The rest (`map`, `first`, `trim`, `unwrap_or`, ..) are
/// `impl` blocks of the prelude and come from the index.
fn builtin_members(ty: &str) -> Vec<(&'static str, &'static str)> {
    let t = ty.trim();
    if t.starts_with('[') {
        vec![
            ("len", "fn len() -> int"),
            ("iter", "fn iter() -> Iter<T>"),
            ("push", "fn push(x: T)"),
            ("pop", "fn pop() -> T?"),
            ("insert", "fn insert(i: int, x: T)"),
            ("remove", "fn remove(i: int) -> T"),
            ("clear", "fn clear()"),
            ("truncate", "fn truncate(n: int)"),
            ("sort", "fn sort()"),
            ("sort_by", "fn sort_by(key: fn(T) -> K)"),
            ("reverse", "fn reverse()"),
        ]
    } else if t == "string" {
        vec![
            ("len", "fn len() -> int"),
            ("iter", "fn iter() -> Iter<string>"),
        ]
    } else if t.ends_with('?') {
        vec![
            ("is_some", "fn is_some() -> bool"),
            ("is_none", "fn is_none() -> bool"),
            ("unwrap", "fn unwrap() -> T"),
        ]
    } else if t.starts_with("Map<") {
        vec![
            ("len", "fn len() -> int"),
            ("keys", "fn keys() -> [K]"),
            ("values", "fn values() -> [V]"),
            ("iter", "fn iter() -> Iter<(K, V)>"),
            ("contains", "fn contains(k: K) -> bool"),
            ("get", "fn get(k: K) -> V?"),
            ("insert", "fn insert(k: K, v: V)"),
            ("remove", "fn remove(k: K)"),
        ]
    } else if t.starts_with("Set<") {
        vec![
            ("len", "fn len() -> int"),
            ("to_list", "fn to_list() -> [T]"),
            ("iter", "fn iter() -> Iter<T>"),
            ("contains", "fn contains(x: T) -> bool"),
            ("insert", "fn insert(x: T)"),
            ("remove", "fn remove(x: T)"),
        ]
    } else if t.starts_with("Result<") {
        vec![
            ("is_ok", "fn is_ok() -> bool"),
            ("is_err", "fn is_err() -> bool"),
            ("unwrap", "fn unwrap() -> T"),
            ("unwrap_or", "fn unwrap_or(default: T) -> T"),
        ]
    } else if t == "Vec3" {
        vec![
            ("x", "float"),
            ("y", "float"),
            ("z", "float"),
            ("xy", "Vec2"),
            ("xz", "Vec2"),
            ("yz", "Vec2"),
            ("length", "fn length() -> float"),
            ("dot", "fn dot(o: Vec3) -> float"),
        ]
    } else {
        vec![]
    }
}

struct Cx<'a> {
    ws: &'a Workspace,
    doc: &'a Document,
    a: &'a FileAnalysis,
    offset: u32,
    /// The identifier being typed.
    typed: &'a str,
    before: &'a str,
}

pub fn complete(ws: &Workspace, doc: &Document, offset: u32) -> Json {
    let Some(a) = ws.analysis(&doc.uri) else {
        return Items::new().json();
    };
    let text = &doc.text;
    let offset = offset.min(text.len() as u32);
    let b = text.as_bytes();
    let mut ws_ = offset as usize;
    while ws_ > 0 && is_ident(b[ws_ - 1]) {
        ws_ -= 1;
    }
    let cx = Cx {
        ws,
        doc,
        a: &a,
        offset,
        typed: &text[ws_..offset as usize],
        before: &text[..ws_],
    };
    let mut it = Items::new();
    let line_start = text[..offset as usize].rfind('\n').map_or(0, |i| i + 1);
    let line_prefix = &text[line_start..offset as usize];
    // 1. a string: `use asset "..."`
    if let Some(q) = asset_prefix(line_prefix) {
        let start = (line_start + q) as u32;
        let typed_path = &text[start as usize..offset as usize];
        for p in ws.assets.paths(typed_path) {
            let edit = obj([
                ("range", range_json(doc, Span::new(start, offset))),
                ("newText", p.clone().into()),
            ]);
            it.with_edit(&p, kind::FILE, "asset", edit);
        }
        return it.json();
    }
    // 2. attributes
    if line_prefix
        .trim_end_matches(|c: char| c.is_alphanumeric() || c == '_')
        .ends_with("@reload(")
    {
        for (n, d) in [
            (
                "restart",
                "discard the frames and start again (locals are lost, fields kept)",
            ),
            (
                "finish",
                "run to completion on the code the task started with",
            ),
            ("abort", "cancel the task"),
        ] {
            it.add(n, kind::ENUM_MEMBER, "@reload policy", d, "0");
        }
        return it.json();
    }
    if cx.before.ends_with('@') {
        // the attributes of the host modules, with the `use` that imports them
        let sc = gobo_core::hostgate::scan(&doc.parsed);
        for m in gobo_core::hostmod::modules() {
            for at in m.attrs {
                let detail = format!("@{} ({})", at.name, m.name);
                let doc_text = format!("`{}`\n\n{}", at.usage, at.doc);
                if sc.visible(m, at.name) {
                    it.add(at.name, kind::PROPERTY, &detail, &doc_text, "1");
                } else {
                    let parent = at.companion_of.unwrap_or(at.name);
                    let (sp, text) = gobo_core::hostgate::use_edit(
                        text,
                        sc.uses_end,
                        &format!("use {}::@{parent}", m.name),
                    );
                    let edit = obj([("range", range_json(doc, sp)), ("newText", text.into())]);
                    it.add_import(at.name, kind::PROPERTY, &detail, &doc_text, "2", edit);
                }
            }
        }
        return it.json();
    }
    // 2a. the arguments of `@system(..)` and `@behaviour(..)`: schedules, labels, system names
    {
        let t = line_prefix.trim_start();
        let sys = t.starts_with("@system(") || t.contains(" @system(");
        let beh = t.starts_with("@behaviour(") || t.contains(" @behaviour(");
        if (sys || beh) && !t.contains(')') {
            let inside_list = t.rfind('[').is_some_and(|i| {
                !t[i..].contains(']')
                    && (t[..i].ends_with("after: ")
                        || t[..i].ends_with("before: ")
                        || t[..i].ends_with("after:")
                        || t[..i].ends_with("before:")
                        || t[..i].contains("after")
                        || t[..i].contains("before"))
            });
            if inside_list {
                for d in &cx.a.index.defs {
                    if d.kind == DefKind::System || d.kind == DefKind::Behaviour {
                        it.add(&d.name, kind::FUNCTION, "system or behaviour", "", "0");
                    }
                }
                return it.json();
            }
            if t.contains("requires:") && t.rfind('[').is_some_and(|i| !t[i..].contains(']')) {
                components(&cx, &mut it, true, false);
                return it.json();
            }
            if sys {
                for sname in [
                    "First",
                    "PreUpdate",
                    "Update",
                    "PostUpdate",
                    "FixedUpdate",
                    "Last",
                ] {
                    it.add(sname, kind::ENUM_MEMBER, "schedule", "", "0");
                }
                it.add(
                    "after: [",
                    kind::PROPERTY,
                    "run after these systems",
                    "",
                    "1",
                );
                it.add(
                    "before: [",
                    kind::PROPERTY,
                    "run before these systems",
                    "",
                    "1",
                );
            } else {
                it.add(
                    "requires: [",
                    kind::PROPERTY,
                    "components the entity must have",
                    "",
                    "0",
                );
                it.add(
                    "after: [",
                    kind::PROPERTY,
                    "run after these behaviours",
                    "",
                    "1",
                );
                it.add(
                    "before: [",
                    kind::PROPERTY,
                    "run before these behaviours",
                    "",
                    "1",
                );
            }
            return it.json();
        }
    }
    // 2b. `use ` and `use ecs::`: the host modules and their items
    if let Some(rest) = line_prefix.trim_start().strip_prefix("use ") {
        let rest = rest.trim_start_matches(['{', ' ']);
        let rest = rest
            .rsplit(',')
            .next()
            .unwrap_or(rest)
            .trim_start_matches(['{', ' ']);
        if let Some((module, _)) = rest.split_once("::")
            && let Some(m) = gobo_core::hostmod::module(module.trim())
        {
            for f in m.fns {
                it.add(f.name, kind::FUNCTION, f.signature, f.doc, "0");
            }
            for at in m.attrs.iter().filter(|a| a.companion_of.is_none()) {
                it.add(
                    &format!("@{}", at.name),
                    kind::PROPERTY,
                    &format!("@{}", at.name),
                    &format!("`{}`\n\n{}", at.usage, at.doc),
                    "0",
                );
            }
            for t in m.types {
                it.add(t, kind::STRUCT, "type", "", "0");
            }
            it.add("*", kind::KEYWORD, "everything", "", "9");
            return it.json();
        }
        if !rest.contains("::") && !rest.contains('{') {
            for m in gobo_core::hostmod::modules() {
                it.add(m.name, kind::MODULE, "host module", m.doc, "1");
            }
        }
    }
    // 3. hook names after `on `
    let trimmed = line_prefix.trim_start();
    if (trimmed.starts_with("on ") || trimmed.contains(" on ")) && !trimmed.contains('(') {
        let doc_of = |k: &str| match k {
            "start" => "runs once when the behaviour is added",
            "update" => "runs every frame",
            "fixed_update" => "runs in the fixed-step stage",
            "late_update" => "runs after every `on update`",
            "enable" => "the behaviour was enabled",
            "disable" => "the behaviour was disabled (its tasks pause)",
            "destroy" => "the entity is going away",
            "event" => "a typed event arrived: `on event(e: Interacted)`",
            "message" => "a typed message arrived",
            "change" => "a component changed: `on change(h: Health, of: owner)`",
            "reload" => "the script was hot-reloaded",
            "edit" => "an export was edited in Details: `on edit(field: int)`",
            _ => "",
        };
        for k in [
            HookKind::Start,
            HookKind::Update,
            HookKind::FixedUpdate,
            HookKind::LateUpdate,
            HookKind::Enable,
            HookKind::Disable,
            HookKind::Destroy,
            HookKind::Event,
            HookKind::Message,
            HookKind::Change,
            HookKind::Reload,
            HookKind::Edit,
        ] {
            it.add(k.name(), kind::EVENT, "hook", doc_of(k.name()), "0");
        }
        return it.json();
    }
    // 4. members after a dot
    let head = cx.before.trim_end();
    if head.ends_with('.') && !head.ends_with("..") {
        members(&cx, &mut it, head.len() as u32 - 1);
        return it.json();
    }
    // 5. `Name::`
    if head.ends_with("::") && cx.before.len() == head.len() {
        let path = &head[..head.len() - 2];
        let name_start = path
            .char_indices()
            .rev()
            .take_while(|(_, c)| c.is_alphanumeric() || *c == '_')
            .last()
            .map_or(path.len(), |(i, _)| i);
        paths(&cx, &mut it, &path[name_start..]);
        return it.json();
    }
    // 6. type arguments of query<..>, get<..>, has<..>, res<..>
    if let Some(open) = unmatched(line_prefix, b'<', b'>') {
        let word: String = line_prefix[..open]
            .chars()
            .rev()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        match word.as_str() {
            "query" => {
                components(&cx, &mut it, true, true);
                it.add("mut ", kind::KEYWORD, "mutable access", "", "0");
                it.add("Entity", kind::STRUCT, "the row's entity", "", "0");
                return it.json();
            }
            "get" | "has" | "removed" => {
                components(&cx, &mut it, true, false);
                return it.json();
            }
            "res" => {
                components(&cx, &mut it, false, true);
                return it.json();
            }
            _ => {}
        }
    }
    if head.ends_with("requires")
        || (line_prefix.trim_start().starts_with("behaviour") && line_prefix.contains("requires"))
        || (head.ends_with(',') && line_prefix.contains(" requires "))
    {
        components(&cx, &mut it, true, false);
        return it.json();
    }
    // 7. types after `:`, `->` and `as`
    if head.ends_with("->")
        || head.ends_with(" as")
        || (head.ends_with(':') && !head.ends_with("::"))
    {
        types(&cx, &mut it);
        return it.json();
    }
    // 8. fields of a struct literal
    if let Some(items) = struct_fields(&cx) {
        return items.json();
    }
    // 8b. the functions of the host modules, with their import
    {
        let sc = gobo_core::hostgate::scan(&doc.parsed);
        for m in gobo_core::hostmod::modules() {
            for f in m.fns {
                if !f.name.starts_with(cx.typed) || cx.typed.is_empty() {
                    continue;
                }
                let detail = f.signature.to_string();
                if sc.visible(m, f.name) {
                    it.add(f.name, kind::FUNCTION, &detail, f.doc, "1");
                } else {
                    let (sp, t) = gobo_core::hostgate::use_edit(
                        text,
                        sc.uses_end,
                        &format!("use {}::{}", m.name, f.name),
                    );
                    let edit = obj([("range", range_json(doc, sp)), ("newText", t.into())]);
                    it.add_import(f.name, kind::FUNCTION, &detail, f.doc, "2", edit);
                }
            }
        }
    }
    // 9. everything in scope
    scope(&cx, &mut it);
    it.json()
}

/// Where a `use asset "` string starts (the offset after the quote in the line), if the cursor is
/// inside one.
fn asset_prefix(line: &str) -> Option<usize> {
    let t = line.trim_start();
    let rest = t.strip_prefix("use asset")?;
    let q = rest.find('"')?;
    let after = &rest[q + 1..];
    if after.contains('"') {
        return None;
    }
    Some(line.len() - after.len())
}

/// The index of the innermost `open` that is not closed before the end of `s`.
fn unmatched(s: &str, open: u8, close: u8) -> Option<usize> {
    let mut depth = 0i32;
    for (i, c) in s.bytes().enumerate().collect::<Vec<_>>().into_iter().rev() {
        if c == close && !(close == b'>' && i > 0 && s.as_bytes()[i - 1] == b'-') {
            depth += 1;
        } else if c == open {
            if depth == 0 {
                return Some(i);
            }
            depth -= 1;
        }
    }
    None
}

fn components(cx: &Cx<'_>, it: &mut Items, comps: bool, res: bool) {
    for d in &cx.a.index.defs {
        let ok = match d.kind {
            DefKind::Component => comps,
            DefKind::Resource => res,
            // a host component or resource declared in an interface: `@component struct Transform`
            DefKind::Struct if matches!(d.origin, Origin::Interface(_)) => {
                (comps && d.attrs.iter().any(|a| a.starts_with("@component")))
                    || (res && d.attrs.iter().any(|a| a.starts_with("@resource")))
            }
            _ => false,
        };
        if ok && d.parent.is_none() {
            match cx.import_edit(d) {
                Some(edit) => it.add_import(
                    &d.name,
                    kind::STRUCT,
                    &format!("use {}::{}", d.module, d.name),
                    &d.doc,
                    "1",
                    edit,
                ),
                None => it.add(&d.name, kind::STRUCT, d.kind.tag(), &d.doc, "0"),
            }
        }
    }
}

fn types(cx: &Cx<'_>, it: &mut Items) {
    for n in BUILTIN_TYPES {
        it.add(n, kind::CLASS, "builtin type", "", "1");
    }
    for d in &cx.a.index.defs {
        if d.kind.is_type() && d.parent.is_none() && !matches!(d.kind, DefKind::TypeParam) {
            match cx.import_edit(d) {
                Some(edit) => it.add_import(
                    &d.name,
                    def_kind_to_item(d.kind),
                    &format!("use {}::{}", d.module, d.name),
                    &d.doc,
                    "1",
                    edit,
                ),
                None => it.add(&d.name, def_kind_to_item(d.kind), d.kind.tag(), &d.doc, "0"),
            }
        }
    }
}

fn paths(cx: &Cx<'_>, it: &mut Items, head: &str) {
    let ix = &cx.a.index;
    if head == "ease" {
        for ((en, v), _) in ix.variants.iter().filter(|((e, _), _)| e == "Ease") {
            let _ = en;
            it.add(
                &snake_case(v),
                kind::ENUM_MEMBER,
                "Ease",
                "an easing curve for `tween` and `animate`",
                "0",
            );
        }
        return;
    }
    for ((en, v), id) in &ix.variants {
        if en == head {
            let d = &ix.defs[*id];
            it.add(v, kind::ENUM_MEMBER, &d.detail, &d.doc, "0");
        }
    }
    // a state enum (`@state`, `@substate`, `@computed`) is given these by the `state` pass
    if let Some(d) = ix
        .defs
        .iter()
        .find(|d| d.kind == DefKind::Enum && d.name == head && d.parent.is_none())
    {
        let attr = |n: &str| d.attrs.iter().any(|a| a.starts_with(n));
        if attr("@state") || attr("@substate") || attr("@computed") {
            let computed = attr("@computed");
            let items: [(&str, &str, &str, bool); 5] = [
                (
                    "current",
                    "fn current() -> Self",
                    "The state now (while a substate or computed state does not exist: its first variant).",
                    true,
                ),
                (
                    "active",
                    "fn active() -> Self?",
                    "The state now, `none` while a substate or computed state does not exist.",
                    true,
                ),
                (
                    "exists",
                    "fn exists() -> bool",
                    "Does the state exist (a substate only while its parent matches, a computed state while its rule gives a variant).",
                    true,
                ),
                (
                    "set",
                    "fn set(next: Self)",
                    "Ask for the next state; it takes effect at the start of the next frame.",
                    !computed,
                ),
                (
                    "entered_state",
                    "fn entered_state() -> Self?",
                    "The state entered this frame (what `@on(enter(..))` matches).",
                    true,
                ),
            ];
            for (name, detail, doc, on) in items {
                if on {
                    it.add(name, kind::FUNCTION, detail, doc, "1");
                }
            }
        }
    }
    for ((ty, m), id) in &ix.methods {
        if ty == head {
            let d = &ix.defs[*id];
            if d.kind == DefKind::Function {
                it.add(m, kind::FUNCTION, &d.detail, &d.doc, "1");
            }
        }
    }
    // `bullets::`: the items of a module of the project, and its submodules
    for d in &ix.defs {
        if matches!(d.origin, Origin::User | Origin::Project(_))
            && d.parent.is_none()
            && !d.module.is_empty()
            && (d.module == head || d.module.rsplit("::").next() == Some(head))
            && d.kind != DefKind::Module
        {
            it.add(&d.name, def_kind_to_item(d.kind), d.kind.tag(), &d.doc, "0");
        }
    }
    if let Some(p) = &cx.a.project {
        let sub = format!("{head}::");
        for f in &p.files {
            if let Some(rest) = f.module.strip_prefix(&sub) {
                let seg = rest.split("::").next().unwrap_or(rest);
                it.add(seg, kind::MODULE, "module", "", "1");
            }
        }
    }
    let prefix = format!("{head}::");
    // `crystal::`: the types an asset's schema made
    for (q, id) in &ix.asset_types {
        if let Some(n) = q.strip_prefix(&prefix) {
            let d = &ix.defs[*id];
            it.add(n, kind::STRUCT, "asset type", &d.doc, "0");
        }
    }
    for (q, id) in &ix.host_qualified {
        // `state::__set` and its kin are the host's half of the module, not its vocabulary
        if let Some(n) = q.strip_prefix(&prefix)
            && !n.starts_with("__")
        {
            let d = &ix.defs[*id];
            it.add(n, kind::FUNCTION, &d.detail, &d.doc, "0");
        }
    }
    // the functions a module's registry entry documents (`state::set`, `state::is`, ..): the
    // lowering gives them their meaning, so the host's interface does not list them
    if let Some(m) = gobo_core::hostmod::module(head) {
        for f in m.fns.iter().filter(|f| !f.generic) {
            it.add(f.name, kind::FUNCTION, f.signature, f.doc, "0");
        }
    }
}

/// `before_dot`: the offset of the `.`.
fn members(cx: &Cx<'_>, it: &mut Items, dot: u32) {
    let ty = receiver_type(cx, dot);
    let Some(ty) = ty else {
        return;
    };
    let name = cx.a.bare_type(ty.trim_end_matches('?'));
    let ix = &cx.a.index;
    for ((owner, f), id) in &ix.fields {
        if *owner == name {
            let d = &ix.defs[*id];
            let mut doc = d.doc.clone();
            if d.kind == DefKind::Export {
                doc.push_str(&format!("\n\n{}", details_line(&d.detail, &d.attrs)));
            }
            it.add(
                f,
                kind::FIELD,
                d.detail.split_once(": ").map_or("", |(_, t)| t),
                &doc,
                "0",
            );
        }
    }
    // the prelude's `impl<T> [T]` and `impl<T> T?` blocks are keyed `[]` and `?`
    let builtin_owner = method_owner(&ty);
    for ((owner, m), id) in &ix.methods {
        let d = &ix.defs[*id];
        if (*owner == name || builtin_owner.is_some_and(|o| *owner == o))
            && matches!(d.kind, DefKind::Method | DefKind::CoroMethod)
            && !m.contains("__")
        {
            it.add(m, kind::METHOD, &d.detail, &d.doc, "1");
        }
    }
    // a behaviour instance: `entity` and the required components
    if let Some(b) = cx.a.core.hir.ecs.behaviour(&cx.a.qualified_type(&name)) {
        it.add(
            "entity",
            kind::FIELD,
            "Entity",
            "the entity this behaviour is on",
            "0",
        );
        for r in &b.requires {
            it.add(&snake_case(r), kind::FIELD, r, "a required component", "0");
        }
    }
    if ty == "Entity" {
        // the methods the host module `ecs` declares on `Entity`
        for m in gobo_core::hostmod::modules()
            .into_iter()
            .flat_map(|m| m.methods)
        {
            if m.ty != "Entity" {
                continue;
            }
            let snippet = match m.name {
                "get" | "has" | "remove" => Some(format!("{}<$0>()", m.name)),
                "despawn" | "is_alive" => Some(format!("{}()", m.name)),
                _ => Some(format!("{}($0)", m.name)),
            };
            it.add_with(
                m.name,
                kind::METHOD,
                m.signature,
                m.doc,
                "1",
                snippet.as_deref(),
            );
        }
    }
    if ty.starts_with("Iter<") {
        for (n, sig, doc) in gobo_core::check::iter::ITER_METHODS {
            it.add(n, kind::METHOD, &format!("fn {sig}"), doc, "1");
        }
    }
    for (m, sig) in builtin_members(&ty) {
        let is_field = !sig.starts_with("fn");
        it.add(
            m,
            if is_field { kind::FIELD } else { kind::METHOD },
            sig,
            "",
            "2",
        );
    }
}

/// The type of the expression that ends at the dot, from the trace; when the file does not
/// parse there (`x.` with nothing after it) a placeholder name is inserted and the file is
/// analysed again.
fn receiver_type(cx: &Cx<'_>, dot: u32) -> Option<String> {
    let find = |a: &FileAnalysis| -> Option<String> {
        a.core
            .trace
            .exprs
            .iter()
            .filter(|(s, _)| s.end == dot && !s.is_empty())
            .max_by_key(|(s, _)| s.len())
            .map(|(_, t)| a.core.ty_name(*t))
    };
    if !cx.typed.is_empty()
        && let Some(t) = find(cx.a)
    {
        return Some(t);
    }
    // a placeholder after the dot
    if let Some(t) = placeholder_type(cx, dot) {
        return Some(t);
    }
    // the file does not parse around here: follow the written chain `a.b.c` through the
    // declared types of the names in scope
    chain_type(cx, dot)
}

fn placeholder_type(cx: &Cx<'_>, dot: u32) -> Option<String> {
    let find = |a: &FileAnalysis| -> Option<String> {
        a.core
            .trace
            .exprs
            .iter()
            .filter(|(s, _)| s.end == dot && !s.is_empty())
            .max_by_key(|(s, _)| s.len())
            .map(|(_, t)| a.core.ty_name(*t))
    };
    let mut patched = cx.doc.text.clone();
    patched.insert_str(cx.offset as usize, "__c");
    let (parsed, _) = gobo_syntax::incremental::reparse(&cx.doc.parsed, &patched, false);
    let a = cx.ws.analysis_patched(cx.doc, &parsed, &patched);
    find(&a)
}

/// The type of `a.b.c` before the dot from declarations only: the first name is a local or a
/// field of the enclosing behaviour (or `self`), the rest are struct fields.
fn chain_type(cx: &Cx<'_>, dot: u32) -> Option<String> {
    let text = &cx.doc.text[..dot as usize];
    let start = text
        .char_indices()
        .rev()
        .take_while(|(_, c)| c.is_alphanumeric() || *c == '_' || *c == '.')
        .last()
        .map_or(text.len(), |(i, _)| i);
    let chain = &text[start..];
    let mut parts = chain.split('.');
    let first = parts.next()?;
    let ix = &cx.a.index;
    let off = cx.offset;
    let behaviour = ix.defs.iter().enumerate().find(|(_, b)| {
        b.origin == Origin::User
            && b.kind == DefKind::Behaviour
            && b.full.start <= off
            && off <= b.full.end
    });
    let type_of_detail = |d: &str| d.split_once(": ").map(|(_, t)| t.trim().to_string());
    let mut ty = if first == "self" {
        behaviour?.1.name.clone()
    } else {
        let local = ix.defs.iter().rev().find(|d| {
            d.name == first
                && d.kind.is_local()
                && d.scope.is_some_and(|s| s.start <= off && off <= s.end)
        });
        let def = match local {
            Some(d) => d,
            None => {
                let (bid, _) = behaviour?;
                ix.defs.iter().find(|d| {
                    d.name == first
                        && d.parent == Some(bid)
                        && matches!(d.kind, DefKind::Export | DefKind::State)
                })?
            }
        };
        type_of_detail(&def.detail)?
    };
    for p in parts {
        let owner = ty.trim_end_matches('?').to_string();
        let id = ix.fields.get(&(owner, p.to_string()))?;
        ty = type_of_detail(&ix.defs[*id].detail)?;
    }
    Some(ty)
}

fn struct_fields(cx: &Cx<'_>) -> Option<Items> {
    let text = &cx.doc.text;
    let upto = &text[..cx.offset as usize];
    let open = unmatched(upto, b'{', b'}')?;
    let head = upto[..open].trim_end();
    let name_start = head
        .char_indices()
        .rev()
        .take_while(|(_, c)| c.is_alphanumeric() || *c == '_' || *c == ':')
        .last()
        .map_or(head.len(), |(i, _)| i);
    let name = &head[name_start..];
    let last = name.rsplit("::").next().unwrap_or(name);
    if last.is_empty() || !last.chars().next().is_some_and(char::is_uppercase) {
        return None;
    }
    let ix = &cx.a.index;
    let key = match name.rsplit_once("::") {
        Some((e, v)) => format!("{}::{v}", e.rsplit("::").next().unwrap_or(e)),
        None => name.to_string(),
    };
    let fields: Vec<(&String, &usize)> = ix
        .fields
        .iter()
        .filter(|((o, _), _)| *o == key)
        .map(|((_, f), id)| (f, id))
        .collect();
    if fields.is_empty() {
        return None;
    }
    // names already given in this literal
    let body = &upto[open + 1..];
    let given: HashSet<&str> = body
        .split([',', '\n'])
        .filter_map(|p| p.split_once(':').map(|(n, _)| n.trim()))
        .collect();
    let mut it = Items::new();
    for (f, id) in fields {
        if !given.contains(f.as_str()) {
            let d = &ix.defs[*id];
            it.add_with(
                f,
                kind::FIELD,
                d.detail.split_once(": ").map_or("", |(_, t)| t),
                &d.doc,
                "0",
                Some(&format!("{f}: ")),
            );
        }
    }
    Some(it)
}

impl Cx<'_> {
    /// The edit that imports `module::name` into this file, if the item is in another file of the
    /// project and this file does not see it yet (no `use` of it, no glob of its module).
    fn import_edit(&self, d: &crate::resolve::Def) -> Option<Json> {
        if !matches!(d.origin, Origin::Project(_)) || d.module.is_empty() {
            return None;
        }
        use gobo_syntax::ast::Item;
        let mut last_use: Option<u32> = None;
        for it in &self.doc.parsed.module.items {
            let Item::Use(u) = it else { continue };
            last_use = Some(u.span.end);
            let path = u
                .path
                .iter()
                .map(|p| p.name.as_str())
                .collect::<Vec<_>>()
                .join("::");
            if path == d.module && (u.glob || u.names.iter().any(|n| n.name == d.name)) {
                return None;
            }
        }
        let line = format!("use {}::{}", d.module, d.name);
        let (at, text) = match last_use {
            Some(end) => (end, format!("\n{line}")),
            None => (0, format!("{line}\n")),
        };
        Some(obj([
            ("range", range_json(self.doc, Span::new(at, at))),
            ("newText", text.into()),
        ]))
    }
}

fn scope(cx: &Cx<'_>, it: &mut Items) {
    let ix = &cx.a.index;
    let off = cx.offset;
    for d in &ix.defs {
        if d.origin == Origin::User
            && d.kind.is_local()
            && d.kind != DefKind::TypeParam
            && d.scope.is_some_and(|s| s.start <= off && off <= s.end)
            && d.name != "self"
        {
            it.add(&d.name, kind::VARIABLE, &d.detail, "", "0");
        } else if d.kind == DefKind::SelfParam
            && d.scope.is_some_and(|s| s.start <= off && off <= s.end)
        {
            it.add("self", kind::VARIABLE, &d.detail, "the instance", "0");
        }
    }
    // the fields and methods of the behaviour the cursor is in
    for (bid, b) in ix.defs.iter().enumerate() {
        if b.origin == Origin::User
            && b.kind == DefKind::Behaviour
            && b.full.start <= off
            && off <= b.full.end
        {
            for d in ix.defs.iter().filter(|d| d.parent == Some(bid)) {
                match d.kind {
                    DefKind::Export | DefKind::State => {
                        it.add(&d.name, kind::FIELD, &d.detail, &d.doc, "1")
                    }
                    DefKind::Method | DefKind::CoroMethod | DefKind::Function => {
                        it.add(&d.name, kind::METHOD, &d.detail, &d.doc, "1")
                    }
                    _ => {}
                }
            }
        }
    }
    for (name, id) in &ix.globals {
        let d = &ix.defs[*id];
        let sort = if d.origin == Origin::User { "2" } else { "3" };
        match cx.import_edit(d) {
            Some(edit) => it.add_import(
                name,
                def_kind_to_item(d.kind),
                &format!("use {}::{}", d.module, d.name),
                &d.doc,
                "3",
                edit,
            ),
            None => it.add(name, def_kind_to_item(d.kind), &d.detail, &d.doc, sort),
        }
    }
    // the modules of the project (`bullets::`, `enemies::`)
    if let Some(p) = &cx.a.project {
        for f in &p.files {
            if let Some(seg) = f.module.split("::").next().filter(|s| !s.is_empty()) {
                it.add(seg, kind::MODULE, "module", "", "2");
            }
        }
    }
    for (q, id) in &ix.host_qualified {
        let d = &ix.defs[*id];
        it.add(q, kind::FUNCTION, &d.detail, &d.doc, "2");
        // `log::info` is only ever written qualified (the checker has no bare `info`)
        if q.starts_with("log::") && matches!(d.origin, Origin::Builtin) {
            continue;
        }
        if let Some((_, bare)) = q.rsplit_once("::") {
            let unique = ix
                .host_qualified
                .keys()
                .filter(|k| k.rsplit("::").next() == Some(bare))
                .count()
                == 1;
            if unique {
                it.add(bare, kind::FUNCTION, &d.detail, &d.doc, "2");
            }
        }
    }
    for (w, sig, doc) in intrinsics() {
        if !matches!(w, "race" | "all" | "wait_until") {
            it.add(w, kind::FUNCTION, sig, doc, "3");
        }
    }
    for t in BUILTIN_TYPES {
        it.add(t, kind::CLASS, "builtin type", "", "4");
    }
    for k in keywords() {
        it.add(k, kind::KEYWORD, "", "", "9");
    }
    it.add("Some", kind::FUNCTION, "fn Some(x: T) -> T?", "", "3");
    it.add("none", kind::VALUE, "T?", "no value", "3");
    it.add("Ok", kind::FUNCTION, "fn Ok(x: T) -> Result<T, E>", "", "3");
    it.add(
        "Err",
        kind::FUNCTION,
        "fn Err(e: E) -> Result<T, E>",
        "",
        "3",
    );
}
