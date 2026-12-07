//! `use asset` in the editor (L4b): diagnostics for a missing asset or a typo in a field, hover on
//! the path, the alias and the types, completion of `alias::` and of the fields, and the
//! schemas read from `assets.schema.ron` in the project.
mod common;
use common::*;
use gobo_core::assets::TestAssets;
use gobo_lsp::json::Json;
use std::sync::Arc;

const URI: &str = "file:///p/shade.gobo";

const SRC: &str = r#"use math::Color

use asset "materials/crystal.mat.ron" as crystal
use asset "vfx/beam_hit.vfx.ron" as beam_hit

fn glow(i: crystal::Instance) -> float { i.glow }
fn make() -> crystal::Instance {
    crystal::Instance { glow: 1.0, tint: Color { r: 1.0, g: 1.0, b: 1.0, a: 1.0 } }
}
fn energy(h: beam_hit::Hit) -> float { h.energy }
"#;

fn setup() -> Client {
    let mut c = Client::new();
    c.server
        .ws
        .set_asset_schemas(Some(Arc::new(TestAssets::demo())));
    c
}

fn str_of<'a>(j: &'a Json, path: &str) -> &'a str {
    j.path(path).and_then(Json::as_str).unwrap_or("")
}

#[test]
fn a_file_that_uses_assets_has_no_diagnostics() {
    let mut c = setup();
    let ds = c.open(URI, SRC);
    assert!(ds.is_empty(), "{ds:?}");
}

#[test]
fn without_schemas_every_use_asset_says_so() {
    let mut c = Client::new();
    let ds = c.open(URI, SRC);
    assert!(codes(&ds).iter().any(|k| k == "E0241"), "{ds:?}");
}

#[test]
fn a_missing_asset_and_a_typo_in_a_field_are_diagnostics() {
    let mut c = setup();
    let src = "use asset \"materials/cristal.mat.ron\" as c\nuse asset \"materials/crystal.mat.ron\" as crystal\nfn f(i: crystal::Instance) -> float { i.glwo }\n";
    let ds = c.open(URI, src);
    let k = codes(&ds);
    assert!(k.iter().any(|k| k == "E0241"), "{ds:?}");
    assert!(k.iter().any(|k| k == "E0103"), "{ds:?}");
    let d = ds
        .iter()
        .find(|d| str_of(d, "code") == "E0103")
        .expect("E0103");
    assert!(str_of(d, "message").contains("crystal::Instance"), "{d}");
}

#[test]
fn hover_on_the_path_the_alias_and_the_types() {
    let mut c = setup();
    c.open(URI, SRC);
    // the path
    let (l, ch) = find(SRC, "materials/crystal", 3);
    let h = c.at("textDocument/hover", URI, l, ch);
    let v = str_of(&h, "contents.value");
    assert!(v.contains("struct crystal::Instance"), "{v}");
    assert!(v.contains("glow: float = 0.0"), "{v}");
    assert!(v.contains("tint: Color"), "{v}");
    // the alias
    let (l, ch) = find(SRC, "as crystal", 4);
    let v = str_of(&c.at("textDocument/hover", URI, l, ch), "contents.value").to_string();
    assert!(
        v.contains("use asset \"materials/crystal.mat.ron\" as crystal"),
        "{v}"
    );
    // the type in a signature
    let (l, ch) = find(SRC, "crystal::Instance) ->", 10);
    let v = str_of(&c.at("textDocument/hover", URI, l, ch), "contents.value").to_string();
    assert!(v.contains("struct crystal::Instance"), "{v}");
    // a field of the asset type
    let (l, ch) = find(SRC, "i.glow", 3);
    let v = str_of(&c.at("textDocument/hover", URI, l, ch), "contents.value").to_string();
    assert!(v.contains("float"), "{v}");
    // an event type
    let (l, ch) = find(SRC, "beam_hit::Hit", 11);
    let v = str_of(&c.at("textDocument/hover", URI, l, ch), "contents.value").to_string();
    assert!(
        v.contains("struct beam_hit::Hit") && v.contains("energy: float"),
        "{v}"
    );
}

#[test]
fn completion_of_the_alias_types_the_fields_and_the_paths() {
    let mut c = setup();
    let src = "use asset \"vfx/\" as v\nuse asset \"materials/crystal.mat.ron\" as crystal\nfn f(i: crystal::Instance) {\n    let a = crystal::\n    let b = crystal::Instance {  }\n    let g = i.\n}\n";
    c.open(URI, src);
    let (l, ch) = find(src, "crystal::\n", 9);
    let v = labels(&c.at("textDocument/completion", URI, l, ch));
    assert!(
        v.contains(&"Instance".to_string()) && v.contains(&"Params".to_string()),
        "{v:?}"
    );
    assert!(!v.contains(&"Hit".to_string()), "{v:?}");
    // the fields a literal still needs
    let (l, ch) = find(src, "Instance {  }", 11);
    let v = labels(&c.at("textDocument/completion", URI, l, ch));
    assert!(
        v.contains(&"glow".to_string()) && v.contains(&"tint".to_string()),
        "{v:?}"
    );
    // members after a dot
    let (l, ch) = find(src, "i.\n", 2);
    let v = labels(&c.at("textDocument/completion", URI, l, ch));
    assert!(
        v.contains(&"glow".to_string()) && v.contains(&"tint".to_string()),
        "{v:?}"
    );
}

#[test]
fn schemas_are_read_from_the_project_and_reloaded_when_the_file_changes() {
    let dir = std::env::temp_dir().join(format!("gobo-lsp-assets-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let schema = dir.join("assets.schema.ron");
    std::fs::write(
        &schema,
        r#"(assets: { "m/a.mat.ron": (kind: "material", instance: [(name: "glow", ty: "float")]) })"#,
    )
    .unwrap();
    let mut c = Client::new();
    let root = gobo_lsp::workspace::path_to_uri(&dir);
    c.request(
        "initialize",
        gobo_lsp::json::obj([
            ("capabilities", gobo_lsp::json::obj([])),
            ("rootUri", root.as_str().into()),
        ]),
    );
    let src = "use asset \"m/a.mat.ron\" as a\nfn f(i: a::Instance) -> float { i.glow }\n";
    let uri = format!("{root}/s.gobo");
    let ds = c.open(&uri, src);
    assert!(ds.is_empty(), "{ds:?}");
    // the field is renamed in the schema: the script is wrong at once
    std::fs::write(
        &schema,
        r#"(assets: { "m/a.mat.ron": (kind: "material", instance: [(name: "shine", ty: "float")]) })"#,
    )
    .unwrap();
    c.notify(
        "workspace/didChangeWatchedFiles",
        gobo_lsp::json::obj([(
            "changes",
            Json::Arr(vec![gobo_lsp::json::obj([
                ("uri", gobo_lsp::workspace::path_to_uri(&schema).into()),
                ("type", 2u32.into()),
            ])]),
        )]),
    );
    let ds = c.diagnostics(&uri);
    assert!(codes(&ds).iter().any(|k| k == "E0103"), "{ds:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn every_test_has_run_and_debug_lenses() {
    let mut c = Client::new();
    let src = "use time::wait\nuse editor::@test\n\n@test(\"adds\") fn adds() { assert_eq(1 + 1, 2) }\n@test coro fn waits() {\n    wait(0.5)\n}\nfn plain() {}\n";
    c.open(URI, src);
    let lenses = c.request(
        "textDocument/codeLens",
        gobo_lsp::json::obj([("textDocument", gobo_lsp::json::obj([("uri", URI.into())]))]),
    );
    let items = lenses.as_array().unwrap();
    let cmds: Vec<(String, String)> = items
        .iter()
        .filter_map(|l| {
            let cmd = l.get("command")?;
            let args = cmd.get("arguments")?.as_array()?;
            Some((
                cmd.get("command")?.as_str()?.to_string(),
                args.get(1)?.as_str()?.to_string(),
            ))
        })
        .filter(|(c, _)| c.starts_with("gobo.runTest") || c.starts_with("gobo.debugTest"))
        .collect();
    for name in ["adds", "waits"] {
        assert!(
            cmds.contains(&("gobo.runTest".to_string(), name.to_string())),
            "{cmds:?}"
        );
        assert!(
            cmds.contains(&("gobo.debugTest".to_string(), name.to_string())),
            "{cmds:?}"
        );
    }
    assert_eq!(cmds.len(), 4, "{cmds:?}");
    // the titles the editor shows
    let titles: Vec<&str> = items
        .iter()
        .filter_map(|l| l.path("command.title").and_then(Json::as_str))
        .collect();
    assert!(
        titles.contains(&"Run test") && titles.contains(&"Debug test"),
        "{titles:?}"
    );
}
