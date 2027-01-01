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
    // a web build: the documents are in the mounted pack, not on a disk
    if gobo_core::vfs::is_mounted()
        && let Ok(files) = gobo_core::vfs::list_files(root)
    {
        out = files
            .iter()
            .filter_map(|p| p.strip_prefix(root).ok())
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .filter(|p| doc::is_ui(p.rsplit('/').next().unwrap_or(p)))
            .collect();
    }
    if out.is_empty() {
        walk(root, "", &mut out);
    }
    out.sort();
    out
}

/// Can `id` be written as a Gobo name (one identifier token, not a keyword)?
pub fn is_plain_name(id: &str) -> bool {
    use gobo_core::syntax::{SyntaxKind, lexer::lex};
    let mut diags = Vec::new();
    let toks = lex(id, &mut diags);
    diags.is_empty()
        && matches!(&toks[..], [one, eof] if one.kind == SyntaxKind::Ident && eof.kind == SyntaxKind::Eof && one.span.len() as usize == id.len())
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
        // an id that starts with `_` is decoration (the pixels of a flame, the ticks of a ruler): it is not a variant, so a big page
        // stays under the 255 variants of an enum; an id that is not a plain Gobo name (a keyword such as `continue`, a dash) cannot be one: it is left
        // out (a script still finds it with `ui::find("continue")`), so that one document does not break every script
        let mut ids: Vec<String> = doc::widgets(&flat)
            .into_iter()
            .map(|w| w.id.replace('.', "__"))
            .filter(|id| is_plain_name(id) && !id.starts_with('_'))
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

#[cfg(test)]
mod tests {
    use super::is_plain_name;

    #[test]
    fn a_keyword_or_a_dashed_id_is_not_a_plain_name() {
        assert!(is_plain_name("play"));
        assert!(is_plain_name("card_soldier_label"));
        assert!(is_plain_name("continue_run"));
        assert!(!is_plain_name("continue"));
        assert!(!is_plain_name("if"));
        assert!(!is_plain_name("fn"));
        assert!(!is_plain_name("main-menu"));
        assert!(!is_plain_name("2nd"));
        assert!(!is_plain_name(""));
    }
}
