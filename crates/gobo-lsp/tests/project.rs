//! L4d: a script root with a `gobo.toml` is a project. The files see each other's modules through
//! `use`, diagnostics, completion (with auto-import), go to definition, references and rename work
//! across files, and the game's `host.goboi` supplies `Transform` and its modules.
mod common;
use common::*;
use gobo_lsp::json::{Json, obj};
use gobo_lsp::workspace::path_to_uri;
use std::path::{Path, PathBuf};

const HOST: &str = "use math::{Quat, Vec3}\n\
// written by bevy_gobo
@component struct Transform { translation: Vec3, rotation: Quat, scale: Vec3 }
module math
fn lerp2(a: float, b: float) -> float
";

const BULLETS: &str = "\
use ecs::@component
/// A bullet in flight.
@component struct Bullet { vx: float = 60.0 }
enum Kind { Slow, Fast }
fn speed_boost() -> float { 2.0 }
";

const PLAYER: &str = "use math::Vec3\n\
use bullets::{Bullet, Kind, speed_boost}
use math::lerp2
use ecs::{@system, query}

@system fn fly(dt: float) {
    for (b, t) in query<mut Bullet, mut Transform>() {
        t.translation = Vec3::new(t.translation.x + b.vx * dt * speed_boost(), 0.0, 0.0)
        b.vx = lerp2(b.vx, 1.0)
    }
}

fn pick() -> Kind { Kind::Fast }
";

const FORMATION: &str = "\
use bullets::*
fn wave() -> int { 3 }
";

struct Proj {
    dir: PathBuf,
}

impl Proj {
    fn new(tag: &str) -> Proj {
        let dir = std::env::temp_dir().join(format!("gobo-lsp-proj-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("enemies")).unwrap();
        std::fs::write(dir.join("gobo.toml"), "").unwrap();
        std::fs::write(dir.join("host.goboi"), HOST).unwrap();
        std::fs::write(dir.join("bullets.gobo"), BULLETS).unwrap();
        std::fs::write(dir.join("player.gobo"), PLAYER).unwrap();
        std::fs::write(dir.join("enemies/formation.gobo"), FORMATION).unwrap();
        Proj { dir }
    }
    fn uri(&self, rel: &str) -> String {
        path_to_uri(&self.dir.join(rel))
    }
    fn client(&self) -> Client {
        let mut c = Client::new();
        c.server.ws.add_root(&self.dir);
        c
    }
}

impl Drop for Proj {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn _unused(_: &Path) {}

fn s<'a>(j: &'a Json, p: &str) -> &'a str {
    j.path(p).and_then(Json::as_str).unwrap_or("")
}

#[test]
fn files_see_each_other_and_the_host_interface() {
    let p = Proj::new("see");
    let mut c = p.client();
    for (rel, text) in [
        ("bullets.gobo", BULLETS),
        ("player.gobo", PLAYER),
        ("enemies/formation.gobo", FORMATION),
    ] {
        let ds = c.open(&p.uri(rel), text);
        assert!(ds.is_empty(), "{rel}: {ds:?}");
    }
}

#[test]
fn an_unknown_type_says_where_it_is_and_offers_the_import() {
    let p = Proj::new("import");
    let mut c = p.client();
    let text = PLAYER.replace(
        "use bullets::{Bullet, Kind, speed_boost}\n",
        "use bullets::{Kind, speed_boost}\n",
    );
    let ds = c.open(&p.uri("player.gobo"), &text);
    let d = ds
        .iter()
        .find(|d| s(d, "message").contains("cannot find type `Bullet`"))
        .unwrap_or_else(|| panic!("{ds:?}"));
    assert!(s(d, "message").contains("module `bullets`"), "{d}");
    assert!(s(d, "message").contains("use bullets::Bullet"), "{d}");
    assert!(
        !ds.iter()
            .any(|d| s(d, "message").contains("a query item is")),
        "{ds:?}"
    );
    // the quick fix inserts the import
    let (l, ch) = find(&text, "query<mut Bullet", 12);
    let acts = c.request(
        "textDocument/codeAction",
        obj([
            (
                "textDocument",
                obj([("uri", p.uri("player.gobo").as_str().into())]),
            ),
            ("range", range(l, ch, l, ch + 6)),
            (
                "context",
                obj([("diagnostics", Json::Arr(vec![d.clone()]))]),
            ),
        ]),
    );
    let acts = acts.as_array().unwrap();
    let imp = acts
        .iter()
        .find(|a| s(a, "title") == "Import `bullets::Bullet`")
        .unwrap_or_else(|| panic!("{acts:?}"));
    let edits = imp.path("edit.changes").unwrap();
    let Json::Obj(kv) = edits else { panic!() };
    let es = kv[0].1.as_array().unwrap();
    assert!(
        s(&es[0], "newText").contains("use bullets::Bullet"),
        "{imp}"
    );
}

#[test]
fn go_to_definition_and_references_cross_files() {
    let p = Proj::new("nav");
    let mut c = p.client();
    c.open(&p.uri("player.gobo"), PLAYER);
    // definition of `speed_boost` used in player.gobo is in bullets.gobo (not open)
    let (l, ch) = find(PLAYER, "speed_boost()", 2);
    let r = c.at("textDocument/definition", &p.uri("player.gobo"), l, ch);
    let loc = if let Some(a) = r.as_array() {
        a[0].clone()
    } else {
        r
    };
    assert_eq!(s(&loc, "uri"), p.uri("bullets.gobo"), "{loc}");
    assert_eq!(loc.path("range.start.line").and_then(Json::as_i64), Some(4));
    // the type of a component
    let (l, ch) = find(PLAYER, "query<mut Bullet", 12);
    let r = c.at("textDocument/definition", &p.uri("player.gobo"), l, ch);
    let loc = if let Some(a) = r.as_array() {
        a[0].clone()
    } else {
        r
    };
    assert_eq!(s(&loc, "uri"), p.uri("bullets.gobo"), "{loc}");
    // references of `Bullet` asked in bullets.gobo reach player.gobo and formation.gobo
    c.open(&p.uri("bullets.gobo"), BULLETS);
    let (l, ch) = find(BULLETS, "@component struct Bullet", 18);
    let refs = c.request(
        "textDocument/references",
        obj([
            (
                "textDocument",
                obj([("uri", p.uri("bullets.gobo").as_str().into())]),
            ),
            ("position", pos(l, ch)),
            ("context", obj([("includeDeclaration", true.into())])),
        ]),
    );
    let uris: Vec<&str> = refs
        .as_array()
        .unwrap()
        .iter()
        .map(|r| s(r, "uri"))
        .collect();
    assert!(uris.contains(&p.uri("player.gobo").as_str()), "{uris:?}");
    assert!(uris.contains(&p.uri("bullets.gobo").as_str()), "{uris:?}");
}

#[test]
fn rename_changes_every_file_of_the_project() {
    let p = Proj::new("rename");
    let mut c = p.client();
    c.open(&p.uri("bullets.gobo"), BULLETS);
    let (l, ch) = find(BULLETS, "@component struct Bullet", 18);
    let r = c.request(
        "textDocument/rename",
        obj([
            (
                "textDocument",
                obj([("uri", p.uri("bullets.gobo").as_str().into())]),
            ),
            ("position", pos(l, ch)),
            ("newName", "Shot".into()),
        ]),
    );
    let Json::Obj(kv) = r.get("changes").unwrap() else {
        panic!("{r}")
    };
    let uris: Vec<&str> = kv.iter().map(|(u, _)| u.as_str()).collect();
    assert!(uris.contains(&p.uri("bullets.gobo").as_str()), "{uris:?}");
    assert!(uris.contains(&p.uri("player.gobo").as_str()), "{uris:?}");
}

#[test]
fn completion_offers_other_modules_with_their_import() {
    let p = Proj::new("complete");
    let mut c = p.client();
    let text = "fn f() -> int {\n    wa\n}\n";
    c.open(&p.uri("main.gobo"), text);
    let (l, ch) = find(text, "wa", 2);
    let r = c.at("textDocument/completion", &p.uri("main.gobo"), l, ch);
    let items = r.get("items").and_then(Json::as_array).unwrap();
    let wave = items
        .iter()
        .find(|i| s(i, "label") == "wave")
        .unwrap_or_else(|| panic!("{:?}", labels(&r)));
    assert_eq!(s(wave, "detail"), "use enemies::formation::wave");
    let edit = &wave
        .get("additionalTextEdits")
        .and_then(Json::as_array)
        .unwrap()[0];
    assert!(
        s(edit, "newText").contains("use enemies::formation::wave"),
        "{edit}"
    );
}

#[test]
fn completion_of_a_member_of_a_type_from_another_file() {
    let p = Proj::new("members");
    let mut c = p.client();
    let text = "use bullets::Bullet\nfn f(b: Bullet) -> float {\n    b.\n}\n";
    c.open(&p.uri("main.gobo"), text);
    let (l, ch) = find(text, "b.\n", 2);
    let r = c.at("textDocument/completion", &p.uri("main.gobo"), l, ch);
    assert!(labels(&r).contains(&"vx".to_string()), "{:?}", labels(&r));
    // hover shows the type
    let (l, ch) = find(text, "b: Bullet", 3);
    let h = c.at("textDocument/hover", &p.uri("main.gobo"), l, ch);
    assert!(s(&h, "contents.value").contains("Bullet"), "{h}");
}

#[test]
fn editing_a_file_updates_the_diagnostics_of_the_others_that_are_open() {
    let p = Proj::new("live");
    let mut c = p.client();
    c.open(&p.uri("bullets.gobo"), BULLETS);
    let ds = c.open(&p.uri("player.gobo"), PLAYER);
    assert!(ds.is_empty(), "{ds:?}");
    // rename Bullet in bullets.gobo: player.gobo no longer imports a thing that exists
    c.notify(
        "textDocument/didChange",
        obj([
            (
                "textDocument",
                obj([
                    ("uri", p.uri("bullets.gobo").as_str().into()),
                    ("version", 2i64.into()),
                ]),
            ),
            (
                "contentChanges",
                Json::Arr(vec![obj([(
                    "text",
                    BULLETS.replace("Bullet", "Shot").as_str().into(),
                )])]),
            ),
        ]),
    );
    // the other open files are checked when the editor is quiet
    let late = c.server.flush_deferred();
    c.inbox.extend(late);
    let ds = c.diagnostics(&p.uri("player.gobo"));
    assert!(codes(&ds).iter().any(|k| k == "E0251"), "{ds:?}");
}

#[test]
fn a_file_outside_any_project_is_checked_alone() {
    let mut c = Client::new();
    let ds = c.open("file:///elsewhere/solo.gobo", "fn f() -> int { Bullet }\n");
    assert!(!ds.is_empty());
}
