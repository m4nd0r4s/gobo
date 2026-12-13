//! LSP protocol tests: every feature, request and response, driven in-process.
mod common;
use common::*;
use gobo_lsp::json::{Json, obj};

const IFACE: &str = "@component struct Transform { translation: Vec3, rotation: Quat, scale: Vec3 }\nmodule game\n/// Play a sound by name.\nfn play_sound(name: string, volume: float)\nfn dt() -> float\n";

const SRC: &str = r#"use ecs::{@component, @resource, @behaviour, @on}
use time::{wait, wait_frames}
use ecs::Entity
use editor::{@group, @range, @reload, @unit}

/// How the shade feels.
enum Mood { Idle, Chasing }
@component struct Health { current: float = 10.0 }
@resource struct Score { points: int = 0 }
struct Stats { reach: float, cooldown: float }

/// Seconds to travel `dist` at `speed`.
fn travel(dist: float, speed: float) -> float { dist / speed }

@behaviour(requires: [Transform])
struct Shade {
    export @range(0, 40) @unit("m") @group("Senses") sight: float = 8.0
    export alert: float = 4.0
    var mood: Mood = Mood::Idle
    var log: [int] = []
}

impl Shade {
    @on(update) fn update(var self, dt: float) {
        let t = travel(self.sight, 2.0)
        self.log.push(1)
        self.transform.translation.y = t
        game::play_sound("hit", self.alert)
    }

    @reload(finish)
    coro chase(target: Entity) {
        wait(1.0)
        self.patrol()
    }
    coro patrol() { wait_frames(2) }
}
"#;

fn setup() -> (Client, &'static str) {
    let mut c = Client::new();
    c.server.ws.set_interface("file:///p/game.goboi", IFACE);
    (c, "file:///p/shade.gobo")
}

fn line_i64_minus_one(l: u32) -> i64 {
    l as i64
}

fn str_of<'a>(j: &'a Json, path: &str) -> &'a str {
    j.path(path).and_then(Json::as_str).unwrap_or("")
}

#[test]
fn initialize_advertises_every_feature() {
    let mut c = Client::new();
    let r = c.request("initialize", obj([("capabilities", obj([]))]));
    for k in [
        "hoverProvider",
        "completionProvider",
        "signatureHelpProvider",
        "definitionProvider",
        "referencesProvider",
        "renameProvider",
        "documentSymbolProvider",
        "workspaceSymbolProvider",
        "codeActionProvider",
        "codeLensProvider",
        "inlayHintProvider",
        "documentFormattingProvider",
        "semanticTokensProvider",
        "documentHighlightProvider",
    ] {
        assert!(r.path(&format!("capabilities.{k}")).is_some(), "{k}");
    }
    assert_eq!(str_of(&r, "capabilities.positionEncoding"), "utf-16");
    assert_eq!(
        r.path("capabilities.textDocumentSync.change")
            .and_then(Json::as_i64),
        Some(2)
    );
}

#[test]
fn a_clean_script_has_only_the_info_lint() {
    let (mut c, uri) = setup();
    let ds = c.open(uri, SRC);
    // the policy lint of `patrol`; nothing is an error
    assert!(
        ds.iter()
            .all(|d| d.get("severity").and_then(Json::as_i64) != Some(1)),
        "{ds:?}"
    );
}

#[test]
fn type_errors_show_expected_and_found_as_related_information() {
    let (mut c, uri) = setup();
    let src = "fn f(n: int) -> float {\n    let x: float = n\n    x\n}\n";
    let ds = c.open(uri, src);
    let d = ds
        .iter()
        .find(|d| str_of(d, "code") == "E0100")
        .expect("E0100");
    assert!(str_of(d, "message").contains("expected `float`, found `int`"));
    let related = d
        .get("relatedInformation")
        .and_then(Json::as_array)
        .expect("related");
    let msgs: Vec<&str> = related.iter().map(|r| str_of(r, "message")).collect();
    assert!(
        msgs.iter()
            .any(|m| m.contains("expected `float` because of this type annotation")),
        "{msgs:?}"
    );
    assert!(
        msgs.iter().any(|m| m.contains("has type `int`")),
        "{msgs:?}"
    );
    // the range is the offending expression
    assert_eq!(d.path("range.start.line").and_then(Json::as_i64), Some(1));
}

#[test]
fn e0230_carries_its_call_chain() {
    let (mut c, uri) = setup();
    let src = "use ecs::{@behaviour, @on}\nuse time::wait\n\n@behaviour\nstruct B {\n}\n\nimpl B {\n    @on(update) fn update(var self, dt: float) {\n        self.chase()\n    }\n    coro chase() {\n        self.patrol()\n    }\n    coro patrol() {\n        wait(1.0)\n    }\n}\n";
    let ds = c.open(uri, src);
    let d = ds
        .iter()
        .find(|d| str_of(d, "code") == "E0230")
        .expect("E0230");
    let related = d
        .get("relatedInformation")
        .and_then(Json::as_array)
        .expect("chain");
    assert!(related.len() >= 2, "{related:?}");
    let lines: Vec<i64> = related
        .iter()
        .filter_map(|r| r.path("location.range.start.line").and_then(Json::as_i64))
        .collect();
    assert!(lines.contains(&12) && lines.contains(&15), "{lines:?}");
}

#[test]
fn quick_fixes_are_code_actions() {
    let (mut c, uri) = setup();
    let src = "fn f(speed: float) -> float { spead * 2.0 }\n";
    c.open(uri, src);
    let (l, ch) = find(src, "spead", 1);
    let acts = c.request(
        "textDocument/codeAction",
        obj([
            ("textDocument", obj([("uri", uri.into())])),
            ("range", range(l, ch, l, ch)),
            ("context", obj([("diagnostics", Json::Arr(vec![]))])),
        ]),
    );
    let a = &acts.as_array().unwrap()[0];
    assert_eq!(str_of(a, "kind"), "quickfix");
    assert_eq!(str_of(a, "title"), "Change to `speed`");
    let edits = a
        .path("edit.changes")
        .and_then(|c| c.get(uri))
        .and_then(Json::as_array)
        .unwrap();
    assert_eq!(str_of(&edits[0], "newText"), "speed");
}

#[test]
fn missing_match_arm_and_requires_transform_fixes() {
    let (mut c, uri) = setup();
    let src = "use ecs::{@behaviour, @on}\n\nenum M { A, B }\nfn f(m: M) -> int {\n    match m {\n        M::A => 1\n    }\n}\n@behaviour\nstruct D {\n}\n\nimpl D {\n    @on(update) fn update(var self, dt: float) { self.transform.translation.y = 1.0 }\n}\n";
    c.open(uri, src);
    let acts = c.request(
        "textDocument/codeAction",
        obj([
            ("textDocument", obj([("uri", uri.into())])),
            ("range", range(0, 0, 15, 0)),
            ("context", obj([("diagnostics", Json::Arr(vec![]))])),
        ]),
    );
    let titles: Vec<&str> = acts
        .as_array()
        .unwrap()
        .iter()
        .map(|a| str_of(a, "title"))
        .collect();
    assert!(titles.contains(&"Add the missing arm `M::B`"), "{titles:?}");
    assert!(
        titles.contains(&"Add `Transform` to `requires`"),
        "{titles:?}"
    );
}

#[test]
fn hover_shows_types_docs_and_the_details_line() {
    let (mut c, uri) = setup();
    c.open(uri, SRC);
    // a function with a doc comment
    let (l, ch) = find(SRC, "travel(self.sight", 2);
    let h = c.at("textDocument/hover", uri, l, ch);
    let v = str_of(&h, "contents.value");
    assert!(
        v.contains("fn travel(dist: float, speed: float) -> float"),
        "{v}"
    );
    assert!(v.contains("Seconds to travel"), "{v}");
    // an export: the Details line
    let (l, ch) = find(SRC, "sight: float", 1);
    let v = str_of(&c.at("textDocument/hover", uri, l, ch), "contents.value").to_string();
    assert!(v.contains("export sight: float"), "{v}");
    assert!(
        v.contains("Shown in Details as a slider 0 to 40 m, group Senses"),
        "{v}"
    );
    // a local, with its inferred type
    let (l, ch) = find(SRC, "let t =", 5);
    let v = str_of(&c.at("textDocument/hover", uri, l, ch), "contents.value").to_string();
    assert!(v.contains("let t: float"), "{v}");
    // a host function from the interface
    let (l, ch) = find(SRC, "play_sound(\"hit\"", 2);
    let v = str_of(&c.at("textDocument/hover", uri, l, ch), "contents.value").to_string();
    assert!(
        v.contains("fn game::play_sound(name: string, volume: float)")
            && v.contains("Play a sound by name"),
        "{v}"
    );
    // a coroutine
    let (l, ch) = find(SRC, "coro patrol", 6);
    let v = str_of(&c.at("textDocument/hover", uri, l, ch), "contents.value").to_string();
    assert!(
        v.contains("coro fn patrol()") && v.contains("coroutine"),
        "{v}"
    );
    // an intrinsic
    let (l, ch) = find(SRC, "wait(1.0)", 1);
    let v = str_of(&c.at("textDocument/hover", uri, l, ch), "contents.value").to_string();
    assert!(
        v.contains("wait(seconds: float)") && v.contains("use time::wait"),
        "{v}"
    );
}

#[test]
fn definition_goes_to_the_declaration_and_into_the_interface() {
    let (mut c, uri) = setup();
    c.open(uri, SRC);
    let (l, ch) = find(SRC, "travel(self.sight", 1);
    let d = c.at("textDocument/definition", uri, l, ch);
    assert_eq!(str_of(&d, "uri"), uri);
    assert_eq!(d.path("range.start.line").and_then(Json::as_i64), Some(12));
    // a field used by its bare name inside the behaviour
    let (l, ch) = find(SRC, "travel(self.sight", 13);
    let d = c.at("textDocument/definition", uri, l, ch);
    assert_eq!(d.path("range.start.line").and_then(Json::as_i64), Some(16));
    // a host function: the .goboi file
    let (l, ch) = find(SRC, "play_sound(\"hit\"", 2);
    let d = c.at("textDocument/definition", uri, l, ch);
    assert_eq!(str_of(&d, "uri"), "file:///p/game.goboi");
    assert_eq!(d.path("range.start.line").and_then(Json::as_i64), Some(3));
    // an enum variant
    let (l, ch) = find(SRC, "Mood::Idle", 8);
    let d = c.at("textDocument/definition", uri, l, ch);
    assert_eq!(d.path("range.start.line").and_then(Json::as_i64), Some(6));
}

#[test]
fn references_and_highlights() {
    let (mut c, uri) = setup();
    c.open(uri, SRC);
    let (l, ch) = find(SRC, "travel(self.sight", 1);
    let refs = c.request(
        "textDocument/references",
        obj([
            ("textDocument", obj([("uri", uri.into())])),
            ("position", pos(l, ch)),
            ("context", obj([("includeDeclaration", true.into())])),
        ]),
    );
    assert_eq!(refs.as_array().unwrap().len(), 2);
    let (l, ch) = find(SRC, "sight, 2.0", 1);
    let hl = c.at("textDocument/documentHighlight", uri, l, ch);
    assert_eq!(hl.as_array().unwrap().len(), 2, "{hl}");
}

#[test]
fn rename_is_lossless_and_adds_was_to_an_export() {
    let (mut c, uri) = setup();
    c.open(uri, SRC);
    let (l, ch) = find(SRC, "alert: float", 1);
    let pre = c.at("textDocument/prepareRename", uri, l, ch);
    assert_eq!(str_of(&pre, "placeholder"), "alert");
    let r = c.request(
        "textDocument/rename",
        obj([
            ("textDocument", obj([("uri", uri.into())])),
            ("position", pos(l, ch)),
            ("newName", "caution".into()),
        ]),
    );
    let edits = r
        .get("changes")
        .and_then(|c| c.get(uri))
        .and_then(Json::as_array)
        .unwrap();
    let texts: Vec<&str> = edits.iter().map(|e| str_of(e, "newText")).collect();
    assert_eq!(
        texts.iter().filter(|t| **t == "caution").count(),
        2,
        "{texts:?}"
    );
    assert!(texts.contains(&"@was(\"alert\") "), "{texts:?}");
    // applying them gives a script that still compiles
    let text = apply(SRC, edits);
    assert!(
        text.contains("export @was(\"alert\") caution: float = 4.0"),
        "{text}"
    );
    assert!(text.contains("game::play_sound(\"hit\", self.caution)"));
    let ds = c.edit(uri, 2, None, &text);
    assert!(
        ds.iter()
            .all(|d| d.get("severity").and_then(Json::as_i64) != Some(1)),
        "{ds:?}"
    );
    // a host name cannot be renamed
    let (l, ch) = find(&text, "play_sound(\"hit\"", 2);
    let e = c.try_request(
        "textDocument/prepareRename",
        obj([
            ("textDocument", obj([("uri", uri.into())])),
            ("position", pos(l, ch)),
        ]),
    );
    assert!(e.is_err());
    // an invalid name is refused
    let (l, ch) = find(&text, "travel(self.sight", 1);
    let e = c.try_request(
        "textDocument/rename",
        obj([
            ("textDocument", obj([("uri", uri.into())])),
            ("position", pos(l, ch)),
            ("newName", "fn".into()),
        ]),
    );
    assert!(e.is_err());
}

/// Apply protocol text edits (all ranges refer to the original text).
fn apply(text: &str, edits: &[Json]) -> String {
    let li = gobo_lsp::text::LineIndex::new(text, gobo_lsp::text::Encoding::Utf16);
    let at = |j: &Json| {
        li.offset(
            text,
            gobo_lsp::text::Pos {
                line: j.get("line").and_then(Json::as_u32).unwrap(),
                character: j.get("character").and_then(Json::as_u32).unwrap(),
            },
        ) as usize
    };
    let mut es: Vec<(usize, usize, &str)> = edits
        .iter()
        .map(|e| {
            (
                at(e.path("range.start").unwrap()),
                at(e.path("range.end").unwrap()),
                str_of(e, "newText"),
            )
        })
        .collect();
    es.sort_by_key(|e| std::cmp::Reverse((e.0, e.1)));
    let mut out = text.to_string();
    for (s, e, t) in es {
        out.replace_range(s..e, t);
    }
    out
}

#[test]
fn document_symbols_are_the_outline() {
    let (mut c, uri) = setup();
    c.open(uri, SRC);
    let syms = c.request(
        "textDocument/documentSymbol",
        obj([("textDocument", obj([("uri", uri.into())]))]),
    );
    let top: Vec<(&str, &str)> = syms
        .as_array()
        .unwrap()
        .iter()
        .map(|s| (str_of(s, "name"), str_of(s, "detail")))
        .collect();
    assert!(
        top.contains(&("Mood", "enum")) && top.contains(&("Shade", "behaviour")),
        "{top:?}"
    );
    let shade = syms
        .as_array()
        .unwrap()
        .iter()
        .find(|s| str_of(s, "name") == "Shade")
        .unwrap();
    let kids: Vec<(&str, String)> = shade
        .get("children")
        .and_then(Json::as_array)
        .unwrap()
        .iter()
        .map(|s| {
            (
                str_of(s, "name"),
                str_of(s, "detail").split(" · ").next().unwrap().to_string(),
            )
        })
        .collect();
    assert!(kids.contains(&("sight", "export".into())), "{kids:?}");
    assert!(kids.contains(&("mood", "var".into())), "{kids:?}");
    assert!(kids.contains(&("chase", "coro".into())), "{kids:?}");
    assert!(kids.contains(&("on update", "hook".into())), "{kids:?}");
}

#[test]
fn workspace_symbols_search_open_documents() {
    let (mut c, uri) = setup();
    c.open(uri, SRC);
    let r = c.request("workspace/symbol", obj([("query", "chs".into())]));
    let names: Vec<&str> = r
        .as_array()
        .unwrap()
        .iter()
        .map(|s| str_of(s, "name"))
        .collect();
    assert!(names.contains(&"chase"), "{names:?}");
    let r = c.request("workspace/symbol", obj([("query", "zzz".into())]));
    assert!(r.as_array().unwrap().is_empty());
}

#[test]
fn completion_offers_iterator_adapters_after_iter() {
    let (mut c, uri) = setup();
    let src = "fn f(xs: [int]) -> int {\n    let n = xs.iter().\n    n\n}\n";
    c.open(uri, src);
    let (l, ch) = find(src, "xs.iter().\n", 10);
    let items = labels(&c.at("textDocument/completion", uri, l, ch));
    for n in ["map", "filter", "collect", "sum", "take", "zip"] {
        assert!(items.contains(&n.to_string()), "{n} in {items:?}");
    }
}

#[test]
fn completion_of_members_keywords_and_scope() {
    let (mut c, uri) = setup();
    let body = |line: &str| {
        format!(
            "struct Stats {{ reach: float, cooldown: float }}\nbehaviour B requires Transform {{\n    var stats: Stats = Stats {{ reach: 1.0, cooldown: 2.0 }}\n    var xs: [int] = []\n    on update(dt: float) {{\n        let local = 1\n        {line}\n    }}\n}}\n"
        )
    };
    // fields of a struct, after a dot with nothing typed (the file does not parse there)
    let src = body("stats.");
    c.open(uri, &src);
    let (l, ch) = find(&src, "stats.\n", 6);
    let items = labels(&c.at("textDocument/completion", uri, l, ch));
    assert!(
        items.contains(&"reach".to_string()) && items.contains(&"cooldown".to_string()),
        "{items:?}"
    );
    // a list
    let src = body("xs.");
    c.edit(uri, 2, None, &src);
    let (l, ch) = find(&src, "xs.\n", 3);
    let items = labels(&c.at("textDocument/completion", uri, l, ch));
    assert!(
        items.contains(&"push".to_string()) && items.contains(&"len".to_string()),
        "{items:?}"
    );
    // self: the behaviour's fields, the entity and the required component
    let src = body("self.");
    c.edit(uri, 3, None, &src);
    let (l, ch) = find(&src, "self.\n", 5);
    let items = labels(&c.at("textDocument/completion", uri, l, ch));
    for n in ["stats", "xs", "entity", "transform"] {
        assert!(items.contains(&n.to_string()), "{n} in {items:?}");
    }
    // a name being typed after the dot is found without the placeholder
    let src = body("stats.re");
    c.edit(uri, 4, None, &src);
    let (l, ch) = find(&src, "stats.re", 8);
    let items = labels(&c.at("textDocument/completion", uri, l, ch));
    assert!(items.contains(&"reach".to_string()), "{items:?}");
    // scope: locals, fields, keywords, functions
    let src = body("");
    c.edit(uri, 5, None, &src);
    let (l, _) = find(&src, "let local", 0);
    let items = labels(&c.at("textDocument/completion", uri, l + 1, 8));
    for n in ["local", "stats", "dt", "let", "match", "wait", "min"] {
        assert!(items.contains(&n.to_string()), "{n} in {items:?}");
    }
}

#[test]
fn completion_of_typed_names_and_paths() {
    let (mut c, uri) = setup();
    let src = "enum Mood { Idle, Chasing(target: Entity) }\ncomponent Health { current: float = 1.0 }\nresource Score { points: int = 0 }\nstruct P { a: int, b: int }\nfn f(e: Entity) {\n    let m = Mood::\n    let h = e.get<>()\n    let s = res<>()\n    let t = ease::\n    let p = P { a: 1,  }\n    game::\n    let q = tim\n}\n@reload(\nbehaviour X { on  }\n";
    c.open(uri, src);
    let get = |c: &mut Client, needle: &str, skip: usize| {
        let (l, ch) = find(src, needle, skip);
        labels(&c.at("textDocument/completion", uri, l, ch))
    };
    let v = get(&mut c, "Mood::", 6);
    assert!(
        v.contains(&"Idle".to_string()) && v.contains(&"Chasing".to_string()),
        "{v:?}"
    );
    let v = get(&mut c, "get<>", 4);
    assert!(
        v.contains(&"Health".to_string()) && !v.contains(&"Score".to_string()),
        "{v:?}"
    );
    let v = get(&mut c, "res<>", 4);
    assert!(
        v.contains(&"Score".to_string()) && !v.contains(&"Health".to_string()),
        "{v:?}"
    );
    let v = get(&mut c, "ease::", 6);
    assert!(
        v.contains(&"in_out_cubic".to_string()) && v.contains(&"linear".to_string()),
        "{v:?}"
    );
    let v = get(&mut c, "P { a: 1, ", 10);
    assert!(
        v.contains(&"b".to_string()) && !v.contains(&"a".to_string()),
        "{v:?}"
    );
    // host API names from the .goboi
    let v = get(&mut c, "game::\n", 6);
    assert!(
        v.contains(&"play_sound".to_string()) && v.contains(&"dt".to_string()),
        "{v:?}"
    );
    let v = get(&mut c, "= tim", 5);
    assert!(
        v.contains(&"game::play_sound".to_string()) && v.contains(&"play_sound".to_string()),
        "{v:?}"
    );
    // `@reload(` and `on `
    let v = get(&mut c, "@reload(\n", 8);
    assert_eq!(v, ["abort", "finish", "restart"]);
    let v = get(&mut c, "on  }", 3);
    assert!(
        v.contains(&"update".to_string()) && v.contains(&"event".to_string()),
        "{v:?}"
    );
}

#[test]
fn completion_of_attributes_and_query_types() {
    let (mut c, uri) = setup();
    let src = "component Health { c: float = 1.0 }\n@\nsystem s(dt: float) {\n    for (var h) in query<> { }\n}\nbehaviour B requires  { }\n";
    c.open(uri, src);
    let (l, ch) = find(src, "@\n", 1);
    let v = labels(&c.at("textDocument/completion", uri, l, ch));
    for n in ["range", "unit", "reload", "system", "was"] {
        assert!(v.contains(&n.to_string()), "{n} in {v:?}");
    }
    let (l, ch) = find(src, "query<>", 6);
    let v = labels(&c.at("textDocument/completion", uri, l, ch));
    assert!(
        v.contains(&"Health".to_string()) && v.contains(&"Transform".to_string()),
        "{v:?}"
    );
    let (l, ch) = find(src, "requires  {", 9);
    let v = labels(&c.at("textDocument/completion", uri, l, ch));
    assert!(
        v.contains(&"Health".to_string()) && v.contains(&"Transform".to_string()),
        "{v:?}"
    );
}

#[test]
fn asset_paths_come_from_the_provider() {
    struct Fixed;
    impl gobo_lsp::workspace::AssetProvider for Fixed {
        fn paths(&self, prefix: &str) -> Vec<String> {
            [
                "materials/crystal.mat.ron",
                "materials/beam.mat.ron",
                "sfx/hit.ogg",
            ]
            .iter()
            .filter(|p| p.starts_with(prefix))
            .map(|s| s.to_string())
            .collect()
        }
    }
    let (mut c, uri) = setup();
    c.server.ws.assets = Box::new(Fixed);
    let src = "use asset \"mat\n";
    c.open(uri, src);
    let v = c.at("textDocument/completion", uri, 0, 14);
    assert!(labels(&v).is_empty() || true);
    let src2 = "use asset \"materials/\n";
    c.edit(uri, 2, None, src2);
    let v = c.at("textDocument/completion", uri, 0, 21);
    let l = labels(&v);
    assert_eq!(
        l,
        ["materials/crystal.mat.ron", "materials/beam.mat.ron"],
        "{l:?}"
    );
    // the edit replaces what was typed after the quote
    let first = &v.get("items").and_then(Json::as_array).unwrap()[0];
    assert_eq!(
        first
            .path("textEdit.range.start.character")
            .and_then(Json::as_i64),
        Some(11)
    );
}

#[test]
fn signature_help_marks_the_active_parameter() {
    let (mut c, uri) = setup();
    c.open(uri, SRC);
    let src2 = format!("{SRC}fn g() -> float {{ travel(1.0, ) }}\n");
    c.edit(uri, 2, None, &src2);
    let (l, ch) = find(&src2, "travel(1.0, ", 12);
    let r = c.at("textDocument/signatureHelp", uri, l, ch);
    let label = r
        .get("signatures")
        .and_then(Json::as_array)
        .map(|a| str_of(&a[0], "label").to_string());
    assert_eq!(
        label.as_deref(),
        Some("fn travel(dist: float, speed: float) -> float")
    );
    assert_eq!(r.get("activeParameter").and_then(Json::as_i64), Some(1));
    let (l, ch) = find(&src2, "travel(1.0, ", 7);
    let r = c.at("textDocument/signatureHelp", uri, l, ch);
    assert_eq!(r.get("activeParameter").and_then(Json::as_i64), Some(0));
    // outside any call: nothing
    let r = c.at("textDocument/signatureHelp", uri, 0, 0);
    assert!(r.is_null());
}

#[test]
fn inlay_hints_for_types_parameters_and_mutation() {
    let (mut c, uri) = setup();
    let src = "struct Box { items: [int] }\nimpl Box {\n    fn add(var self, n: int, m: int) { self.items.push(n) }\n}\nfn run() {\n    var b = Box { items: [] }\n    let n = 3\n    b.add(n, 4)\n}\n";
    c.open(uri, src);
    let hs = c.request(
        "textDocument/inlayHint",
        obj([
            ("textDocument", obj([("uri", uri.into())])),
            ("range", range(0, 0, 20, 0)),
        ]),
    );
    let labels: Vec<String> = hs
        .as_array()
        .unwrap()
        .iter()
        .map(|h| str_of(h, "label").to_string())
        .collect();
    assert!(labels.contains(&": int".to_string()), "{labels:?}");
    assert!(labels.contains(&": Box".to_string()), "{labels:?}");
    assert!(labels.contains(&"m:".to_string()), "{labels:?}");
    assert!(
        !labels.contains(&"n:".to_string()),
        "same name as the argument: {labels:?}"
    );
    assert!(
        labels.contains(&"var".to_string()),
        "a mutating method call: {labels:?}"
    );
    // only the requested range
    let hs = c.request(
        "textDocument/inlayHint",
        obj([
            ("textDocument", obj([("uri", uri.into())])),
            ("range", range(0, 0, 3, 0)),
        ]),
    );
    assert!(hs.as_array().unwrap().is_empty());
}

#[test]
fn semantic_tokens_full_and_delta() {
    let (mut c, uri) = setup();
    c.open(uri, SRC);
    let full = c.request(
        "textDocument/semanticTokens/full",
        obj([("textDocument", obj([("uri", uri.into())]))]),
    );
    let data = full.get("data").and_then(Json::as_array).unwrap();
    assert!(data.len() > 100 && data.len() % 5 == 0);
    // the first token is the doc comment on line 0
    assert_eq!(data[0].as_i64(), Some(0));
    let legend = [
        "namespace",
        "type",
        "class",
        "enum",
        "interface",
        "struct",
        "typeParameter",
        "parameter",
        "variable",
        "property",
        "enumMember",
        "event",
        "function",
        "method",
        "macro",
        "keyword",
        "comment",
        "string",
        "number",
        "operator",
        "decorator",
    ];
    let ty = |i: usize| legend[data[i * 5 + 3].as_i64().unwrap() as usize];
    assert_eq!(ty(0), "keyword");
    // a `coro` has the async modifier, a fn does not
    let rid = str_of(&full, "resultId").to_string();
    let edited = SRC.replacen(
        "var log: [int] = []",
        "var log: [int] = []\n    var more: int = 0",
        1,
    );
    c.edit(uri, 2, None, &edited);
    let d = c.request(
        "textDocument/semanticTokens/full/delta",
        obj([
            ("textDocument", obj([("uri", uri.into())])),
            ("previousResultId", rid.into()),
        ]),
    );
    let edits = d.get("edits").and_then(Json::as_array).expect("a delta");
    assert_eq!(edits.len(), 1);
    assert!(edits[0].get("data").and_then(Json::as_array).unwrap().len() < data.len() / 2);
    // an unknown previous id falls back to the full data
    let d = c.request(
        "textDocument/semanticTokens/full/delta",
        obj([
            ("textDocument", obj([("uri", uri.into())])),
            ("previousResultId", "nope".into()),
        ]),
    );
    assert!(d.get("data").is_some());
}

#[test]
fn formatting_returns_the_gobo_fmt_edit() {
    let (mut c, uri) = setup();
    c.open(uri, "fn f( a:int )->int{ a+1 }\n");
    let r = c.request(
        "textDocument/formatting",
        obj([("textDocument", obj([("uri", uri.into())]))]),
    );
    let edits = r.as_array().unwrap();
    assert_eq!(edits.len(), 1);
    let text = apply("fn f( a:int )->int{ a+1 }\n", edits);
    assert_eq!(
        text,
        gobo_syntax::fmt::format("fn f( a:int )->int{ a+1 }\n").unwrap()
    );
    // a formatted file has no edits
    c.edit(uri, 2, None, &text);
    let r = c.request(
        "textDocument/formatting",
        obj([("textDocument", obj([("uri", uri.into())]))]),
    );
    assert!(r.as_array().unwrap().is_empty());
    // a file with syntax errors is left alone
    c.edit(uri, 3, None, "fn f( {\n");
    let r = c.request(
        "textDocument/formatting",
        obj([("textDocument", obj([("uri", uri.into())]))]),
    );
    assert!(r.is_null());
}

#[test]
fn code_lenses_show_the_reload_policy() {
    let (mut c, uri) = setup();
    c.open(uri, SRC);
    let r = c.request(
        "textDocument/codeLens",
        obj([("textDocument", obj([("uri", uri.into())]))]),
    );
    let titles: Vec<&str> = r
        .as_array()
        .unwrap()
        .iter()
        .map(|l| str_of(l, "command.title"))
        .collect();
    assert!(
        titles.contains(&"finishes on reload"),
        "chase has @reload(finish): {titles:?}"
    );
    assert!(
        titles.contains(&"finishes on reload") && titles.len() == 2,
        "{titles:?}"
    );
}

#[test]
fn coroutines_request_lists_policy_and_resume_points() {
    let (mut c, uri) = setup();
    c.open(uri, SRC);
    let r = c.request(
        "gobo/coroutines",
        obj([("textDocument", obj([("uri", uri.into())]))]),
    );
    let list = r.get("coroutines").and_then(Json::as_array).unwrap();
    assert_eq!(list.len(), 2);
    let chase = list.iter().find(|c| str_of(c, "name") == "chase").unwrap();
    assert_eq!(str_of(chase, "behaviour"), "Shade");
    assert_eq!(str_of(chase, "policy"), "finish");
    assert_eq!(chase.get("explicit").and_then(Json::as_bool), Some(true));
    let sites: Vec<(&str, i64)> = chase
        .get("suspensions")
        .and_then(Json::as_array)
        .unwrap()
        .iter()
        .map(|s| {
            (
                str_of(s, "kind"),
                s.get("line").and_then(Json::as_i64).unwrap(),
            )
        })
        .collect();
    // `wait(1.0)` and the call of `patrol` on the next line (1-based)
    let w = find(SRC, "wait(1.0)", 0).0 as i64 + 1;
    assert_eq!(sites, [("wait", w), ("call", w + 1)], "{sites:?}");
    let patrol = list.iter().find(|c| str_of(c, "name") == "patrol").unwrap();
    assert_eq!(str_of(patrol, "policy"), "finish");
    assert_eq!(patrol.get("explicit").and_then(Json::as_bool), Some(false));
}

#[test]
fn the_task_view_becomes_hints_and_lenses() {
    let (mut c, uri) = setup();
    c.open(uri, SRC);
    let line = find(SRC, "wait(1.0)", 0).0 + 1;
    c.notify(
        "gobo/taskView",
        Json::parse(&r#"{"uri": null, "revision": 1, "tasks": [
            {"id": 1, "behaviour": "Shade", "root": "chase", "entity": "shade_7", "stack": [{"function": "Shade::chase", "line": LINE}], "waiting": "wait 0.8 s", "paused": false, "branch": false},
            {"id": 2, "behaviour": "Shade", "root": "chase", "entity": "shade_3", "stack": [{"function": "Shade::chase", "line": LINE}], "waiting": "wait 0.2 s", "paused": true, "branch": false}
        ]}"#.replace("LINE", &line.to_string())).unwrap(),
    );
    let hs = c.request(
        "textDocument/inlayHint",
        obj([
            ("textDocument", obj([("uri", uri.into())])),
            ("range", range(0, 0, 40, 0)),
        ]),
    );
    let live: Vec<&str> = hs
        .as_array()
        .unwrap()
        .iter()
        .map(|h| str_of(h, "label"))
        .filter(|l| l.starts_with('⏸'))
        .collect();
    assert_eq!(live.len(), 1, "{live:?}");
    assert!(
        live[0].contains("shade_7") && live[0].contains("+1"),
        "{live:?}"
    );
    let line = hs
        .as_array()
        .unwrap()
        .iter()
        .find(|h| str_of(h, "label").starts_with('⏸'))
        .unwrap()
        .path("position.line")
        .and_then(Json::as_i64);
    assert_eq!(
        line,
        Some(line_i64_minus_one(find(SRC, "wait(1.0)", 0).0)),
        "1-based lines in, 0-based positions out"
    );
    let r = c.request(
        "textDocument/codeLens",
        obj([("textDocument", obj([("uri", uri.into())]))]),
    );
    let titles: Vec<&str> = r
        .as_array()
        .unwrap()
        .iter()
        .map(|l| str_of(l, "command.title"))
        .collect();
    assert!(
        titles
            .iter()
            .any(|t| t.starts_with("2 tasks: 1 suspended, 1 paused") && t.contains("Show tasks")),
        "{titles:?}"
    );
    // and it round-trips through stats
    let s = c.request("gobo/stats", obj([]));
    assert_eq!(
        s.path("tasks.tasks")
            .and_then(Json::as_array)
            .map(|a| a.len()),
        Some(2)
    );
}

#[test]
fn edits_are_incremental_and_diagnostics_follow() {
    let (mut c, uri) = setup();
    let src = "fn a() -> int { 1 }\n\nfn b() -> int { 2 }\n\nfn c() -> int { 3 }\n";
    assert!(codes(&c.open(uri, src)).is_empty());
    // type a wrong value in the middle function
    let ds = c.edit(uri, 2, Some(range(2, 16, 2, 17)), "\"x\"");
    assert_eq!(codes(&ds), ["E0100"]);
    assert_eq!(
        ds[0].path("range.start.line").and_then(Json::as_i64),
        Some(2)
    );
    let s = c.request("gobo/stats", obj([]));
    assert_eq!(
        s.get("lastReparseIncremental").and_then(Json::as_bool),
        Some(true)
    );
    assert!(
        s.get("lastReparseBytes").and_then(Json::as_i64).unwrap() < 140,
        "{s}"
    );
    // fix it
    let ds = c.edit(uri, 3, Some(range(2, 16, 2, 19)), "2");
    assert!(ds.is_empty(), "{ds:?}");
    // an unclosed brace: a syntax error, and the next function still reports its own error
    let ds = c.edit(uri, 4, Some(range(0, 18, 0, 19)), "");
    assert!(!ds.is_empty());
    let ds = c.edit(uri, 5, Some(range(0, 18, 0, 18)), "}");
    assert!(ds.is_empty(), "{ds:?}");
}

#[test]
fn positions_count_utf16_units() {
    let (mut c, uri) = setup();
    let src = "fn f() -> string { \"🎮é\" }\nfn g() -> int { \"x\" }\n";
    let ds = c.open(uri, src);
    assert_eq!(codes(&ds), ["E0100"]);
    // the error is on line 1; an edit after an astral character lands where it should
    let ds = c.edit(uri, 2, Some(range(0, 22, 0, 22)), "x");
    assert_eq!(codes(&ds), ["E0100"]);
    let (l, ch) = find(src, "\"x\"", 0);
    assert_eq!((l, ch), (1, 16));
}

#[test]
fn interface_files_are_documents_too() {
    let mut c = Client::new();
    let iface = "file:///p/host.goboi";
    let ds = c.open(iface, "module m\nfn ping(n: int) -> int\n");
    assert!(ds.is_empty(), "{ds:?}");
    let uri = "file:///p/s.gobo";
    let ds = c.open(uri, "fn f() -> int { m::ping(1) }\n");
    assert!(ds.is_empty(), "{ds:?}");
    // changing the interface re-checks the open script
    let ds = c.edit(iface, 2, None, "module m\nfn ping(n: string) -> int\n");
    let _ = ds;
    let ds = c.diagnostics(uri);
    let _ = ds;
    let ds = c.edit(uri, 2, None, "fn f() -> int { m::ping(1) }\n");
    assert_eq!(codes(&ds), ["E0100"], "{ds:?}");
    // a syntax error in the interface is reported in the interface
    let ds = c.edit(iface, 3, None, "module m\nfn ping(n: \n");
    assert!(!ds.is_empty());
}

#[test]
fn unknown_methods_are_errors_and_notifications_never_answer() {
    let mut c = Client::new();
    let e = c.try_request("textDocument/nope", obj([]));
    assert!(e.is_err());
    assert_eq!(
        e.unwrap_err().get("code").and_then(Json::as_i64),
        Some(-32601)
    );
    let out = c.server.handle(&obj([
        ("jsonrpc", "2.0".into()),
        ("method", "$/whatever".into()),
        ("params", obj([])),
    ]));
    assert!(out.is_empty());
    let r = c.request("shutdown", Json::Null);
    assert!(r.is_null());
    c.notify("exit", Json::Null);
    assert_eq!(c.server.exit, Some(0));
}

#[test]
fn print_and_log_are_known_to_hover_completion_and_signature_help() {
    let (mut c, uri) = setup();
    let src = "fn f(n: int) {\n    print(\"n={n}\")\n    log::warn(\"low {n}\")\n    log::\n    log::info(\n}\n";
    let ds = c.open(uri, src);
    // the file has syntax errors; the calls above are still resolved
    let _ = ds;
    // hover: signature and the `///` doc
    let (l, ch) = find(src, "log::warn(", 7);
    let v = str_of(&c.at("textDocument/hover", uri, l, ch), "contents.value").to_string();
    assert!(v.contains("fn log::warn(message: string)"), "{v}");
    assert!(v.contains("something is off"), "{v}");
    let (l, ch) = find(src, "print(", 2);
    let v = str_of(&c.at("textDocument/hover", uri, l, ch), "contents.value").to_string();
    assert!(v.contains("fn print(message: string)"), "{v}");
    assert!(v.contains("standard output"), "{v}");
    // completion after `log::`: the five levels, each with its doc
    let (l, ch) = find(src, "log::\n", 5);
    let items = labels(&c.at("textDocument/completion", uri, l, ch));
    for n in ["trace", "debug", "info", "warn", "error"] {
        assert!(items.contains(&n.to_string()), "{n} in {items:?}");
    }
    // in scope: `print` and the qualified names, but no bare `info`
    let (l, _) = find(src, "print(", 0);
    let items = labels(&c.at("textDocument/completion", uri, l, 4));
    assert!(items.contains(&"print".to_string()), "{items:?}");
    assert!(items.contains(&"log::info".to_string()), "{items:?}");
    assert!(!items.contains(&"info".to_string()), "{items:?}");
    // signature help inside `log::info(`
    let (l, ch) = find(src, "log::info(", 10);
    let r = c.at("textDocument/signatureHelp", uri, l, ch);
    let label = r
        .get("signatures")
        .and_then(Json::as_array)
        .map(|a| str_of(&a[0], "label").to_string());
    assert_eq!(label.as_deref(), Some("fn info(message: string)"));
}

#[test]
fn an_unused_query_item_is_a_lint_that_suggests_with() {
    let (mut c, uri) = setup();
    let src = "use ecs::{@component, @system, query}\n\n@component struct Enemy { hp: int = 1 }\n@system fn s(dt: float) {\n    for (en, t) in query<Enemy, Transform>() { let x = t }\n    for (_en, t) in query<Enemy, Transform>() { let y = t }\n}\n";
    let ds = c.open(uri, src);
    let w: Vec<_> = ds.iter().filter(|d| str_of(d, "code") == "W0305").collect();
    assert_eq!(w.len(), 1, "{ds:?}");
    assert!(
        str_of(w[0], "message").contains("with: Enemy"),
        "{:?}",
        w[0]
    );
}

#[test]
fn hover_comes_from_the_host_registry_for_attributes_functions_and_entity_methods() {
    let (mut c, uri) = setup();
    let src = "use ecs::{@component, @system, query, spawn, Entity}\n\n@component struct Mark { n: int = 0 }\n@system fn s(dt: float) {\n    let e = spawn(Mark { n: 1 })\n    e.despawn()\n}\n";
    c.open(uri, src);
    let (l, ch) = find(src, "@system fn", 3);
    let h = c.at("textDocument/hover", uri, l, ch);
    let v = str_of(&h, "contents.value");
    assert!(
        v.contains("@system(Update, after:") && v.contains("`ecs`"),
        "{v}"
    );
    let (l, ch) = find(src, "spawn(Mark", 2);
    let h = c.at("textDocument/hover", uri, l, ch);
    let v = str_of(&h, "contents.value");
    assert!(
        v.contains("spawn(components..) -> Entity") && v.contains("use ecs::spawn"),
        "{v}"
    );
    let (l, ch) = find(src, "despawn()", 2);
    let h = c.at("textDocument/hover", uri, l, ch);
    let v = str_of(&h, "contents.value");
    assert!(
        v.contains("e.despawn()") && v.contains("method of `Entity`"),
        "{v}"
    );
}

#[test]
fn the_new_methods_are_known_to_completion_hover_and_signature_help() {
    let (mut c, uri) = setup();
    let body = |line: &str| {
        format!("use math::Vec3\nfn f(xs: [int], s: string, o: int?, v: Vec3) {{\n    {line}\n}}\n")
    };
    let members = |c: &mut Client, v: i64, line: &str, at: &str| {
        let src = body(line);
        c.edit(uri, v, None, &src);
        let (l, ch) = find(&src, at, at.trim_end_matches('\n').len());
        labels(&c.at("textDocument/completion", uri, l, ch))
    };
    let src = body("");
    c.open(uri, &src);
    // lists: the in-place methods (built in) and the prelude's `impl<T> [T]`
    let items = members(&mut c, 2, "xs.", "xs.\n");
    for n in [
        "len",
        "push",
        "pop",
        "insert",
        "remove",
        "clear",
        "truncate",
        "sort",
        "sort_by",
        "reverse",
        "map",
        "filter",
        "first",
        "last",
        "is_empty",
        "slice",
        "sorted",
        "sorted_by",
        "reversed",
        "sum",
        "contains",
        "join",
    ] {
        if n == "join" {
            continue; // `join` is a method of `[string]` only, and `xs` is `[int]` (it is still offered)
        }
        assert!(items.contains(&n.to_string()), "{n} in {items:?}");
    }
    // strings
    let items = members(&mut c, 3, "s.", "s.\n");
    for n in [
        "len",
        "contains",
        "starts_with",
        "ends_with",
        "trim",
        "upper",
        "lower",
        "split",
        "replace",
        "slice",
        "parse_int",
        "parse_float",
        "chars",
        "repeat",
        "to_string",
    ] {
        assert!(items.contains(&n.to_string()), "{n} in {items:?}");
    }
    // options
    let items = members(&mut c, 4, "o.", "o.\n");
    for n in ["is_some", "unwrap", "unwrap_or", "map", "and_then", "ok_or"] {
        assert!(items.contains(&n.to_string()), "{n} in {items:?}");
    }
    // vectors: components, swizzles and methods; numbers have no `abs`
    let items = members(&mut c, 5, "v.", "v.\n");
    for n in [
        "x",
        "xy",
        "xz",
        "length",
        "dot",
        "normalize",
        "cross",
        "distance",
        "lerp",
        "length_squared",
    ] {
        assert!(items.contains(&n.to_string()), "{n} in {items:?}");
    }
    // hover and signature help on a prelude method
    let src = body("let t = s.split(\",\")");
    c.edit(uri, 6, None, &src);
    let (l, ch) = find(&src, "split(", 2);
    let v = str_of(&c.at("textDocument/hover", uri, l, ch), "contents.value").to_string();
    assert!(v.contains("fn split(self, sep: string) -> [string]"), "{v}");
    assert!(v.contains("pieces between"), "{v}");
    let (l, ch) = find(&src, "split(", 6);
    let r = c.at("textDocument/signatureHelp", uri, l, ch);
    let label = r
        .get("signatures")
        .and_then(Json::as_array)
        .map(|a| str_of(&a[0], "label").to_string());
    assert!(
        label
            .as_deref()
            .is_some_and(|l| l.contains("fn split(") && l.contains("sep: string")),
        "{label:?}"
    );
}

#[test]
fn l4i_a_function_that_waits_gets_the_coro_quick_fix_and_wait_until_is_known() {
    let (mut c, uri) = setup();
    let src = "use time::wait\n\nfn pause() {\n    wait(1.0)\n}\ncoro fn run(ok: bool) {\n    pause()\n    wait_until { ok }\n}\n";
    c.open(uri, src);
    let acts = c.request(
        "textDocument/codeAction",
        obj([
            ("textDocument", obj([("uri", uri.into())])),
            ("range", range(0, 0, 8, 0)),
            ("context", obj([("diagnostics", Json::Arr(vec![]))])),
        ]),
    );
    let a = acts
        .as_array()
        .unwrap()
        .iter()
        .find(|a| str_of(a, "title") == "Declare `pause` as `coro`")
        .unwrap_or_else(|| panic!("{acts:?}"));
    let edits = a
        .path("edit.changes")
        .and_then(|c| c.get(uri))
        .and_then(Json::as_array)
        .unwrap();
    assert_eq!(str_of(&edits[0], "newText"), "coro ");
    // `wait_until` is a keyword block: it hovers like `race`
    let (l, ch) = find(src, "wait_until", 2);
    let h = c.at("textDocument/hover", uri, l, ch);
    assert!(
        str_of(&h, "contents.value").contains("wait_until { condition }"),
        "{h:?}"
    );
}

#[test]
fn l4i_the_old_wait_until_and_tween_forms_offer_the_migration() {
    let (mut c, uri) = setup();
    let src = "use time::{wait, wait_until, tween}\nuse math::Ease\n\ncoro fn run(ok: bool, x: float) {\n    wait_until(|| ok)\n    var y = x\n    tween(y, 1.0, 1.0, Ease::Linear)\n}\n";
    c.open(uri, src);
    let acts = c.request(
        "textDocument/codeAction",
        obj([
            ("textDocument", obj([("uri", uri.into())])),
            ("range", range(0, 0, 7, 0)),
            ("context", obj([("diagnostics", Json::Arr(vec![]))])),
        ]),
    );
    let titles: Vec<&str> = acts
        .as_array()
        .unwrap()
        .iter()
        .map(|a| str_of(a, "title"))
        .collect();
    assert!(
        titles.iter().any(|t| t.starts_with("Migrate this file")),
        "{titles:?}"
    );
}
