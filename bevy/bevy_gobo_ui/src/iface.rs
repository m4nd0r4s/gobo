//! The interface part of the `ui` module: the types scripts see, the host-module table of the language
//! server, and the generated `<controller>__nodes` enums (the typed widget ids `@node("play")` checks).
use bevy_gobo_scene::Files;
use prism_scene::resolve::{self, SceneLoader};
use prism_scene::ui as doc;
use std::path::Path;

/// The types of the module, as `.goboi` text.
pub const TYPES: &str = r#"@module("ui") struct Widget { h: int }
@event @module("ui") struct Clicked { node: Entity }
@event @module("ui") struct Changed { node: Entity, value: float }
"#;

/// The `.ui.ron` files under `root`, as sorted asset paths.
fn documents(root: &Path) -> Vec<String> {
    fn walk(dir: &Path, rel: &str, out: &mut Vec<String>) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let path = if rel.is_empty() {
                name.clone()
            } else {
                format!("{rel}/{name}")
            };
            match e.file_type() {
                Ok(t) if t.is_dir() => walk(&e.path(), &path, out),
                Ok(_) if doc::is_ui(&name) => out.push(path),
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    walk(root, "", &mut out);
    out.sort();
    out
}

/// The name of the enum of a controller's widget ids: `hud::Hud` is `hud__Hud__nodes`.
pub fn nodes_enum(controller: &str) -> String {
    format!("{}__nodes", controller.replace("::", "__"))
}

/// `@module("ui") enum <controller>__nodes { id, .. }` for every document under `root` whose root
/// carries a controller behaviour.
pub fn interface_for(files: &Files, root: &Path) -> String {
    let mut out = String::new();
    let mut seen: Vec<String> = Vec::new();
    for rel in documents(root) {
        let Ok(scene) = SceneLoader::load(files, &rel) else {
            continue;
        };
        let flat = resolve::resolve(&scene, files).scene;
        let Some((ctl, _)) = doc::controller(&flat) else {
            continue;
        };
        let name = nodes_enum(ctl);
        if seen.contains(&name) {
            continue;
        }
        seen.push(name.clone());
        let mut ids: Vec<String> = doc::widgets(&flat)
            .into_iter()
            .map(|w| w.id.replace('.', "__"))
            .collect();
        ids.sort();
        ids.dedup();
        out.push_str(&format!("@module(\"ui\") enum {name} {{\n"));
        for id in ids {
            out.push_str(&format!("    {id},\n"));
        }
        out.push_str("}\n");
    }
    out
}
