//! Stubs for the part of a host interface an embedder does not implement.
//!
//! A game has one host interface (the `.goboi` its full build writes: every type and every module function its scripts use). A build with no window, no sound and no
//! screen (a server) implements only the functions that matter to the simulation; the scripts are the same files and still compile against the whole interface.
//! [`Stubs::read`] splits the interface text into its type declarations and its functions; `Engine::stub_rest` keeps what the engine has not got and binds every such function
//! to [`gobo_core::vm::HostEntry::Zero`]: it does nothing and gives the zero value of its result type.
use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

/// A string that lives for the rest of the process, once per text (an engine is built at every reload: the names of the stubs must not pile up).
pub fn intern(s: &str) -> &'static str {
    static NAMES: OnceLock<Mutex<HashSet<&'static str>>> = OnceLock::new();
    let mut names = NAMES.get_or_init(Default::default).lock().unwrap();
    if let Some(n) = names.get(s) {
        return n;
    }
    let n: &'static str = Box::leak(s.to_string().into_boxed_str());
    names.insert(n);
    n
}

/// One function of a module, as the interface text declares it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StubFn {
    pub module: String,
    pub name: String,
    /// Everything after the name: `(a: float) -> bool`.
    pub signature: String,
    pub doc: String,
}

/// A type declaration (`struct`, `enum`, `data`, `event`, ..) with its doc comment and attributes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StubType {
    pub name: String,
    pub text: String,
}

/// An interface text, cut into its parts.
#[derive(Clone, Debug, Default)]
pub struct Stubs {
    pub types: Vec<StubType>,
    pub fns: Vec<StubFn>,
}

/// The name a declaration line introduces (`@component @module("x") struct Name {` is `Name`), if it is a type declaration.
pub fn declared_name(line: &str) -> Option<&str> {
    let mut rest = line.trim_start();
    // attributes: `@name` or `@name("..")`, each followed by a space
    while rest.starts_with('@') {
        let mut depth = 0i32;
        let mut end = rest.len();
        for (i, c) in rest.char_indices() {
            match c {
                '(' => depth += 1,
                ')' => depth -= 1,
                ' ' if depth == 0 => {
                    end = i;
                    break;
                }
                _ => {}
            }
        }
        rest = rest[end..].trim_start();
    }
    let rest = rest.strip_prefix("pub ").unwrap_or(rest);
    for kw in ["struct ", "enum ", "data ", "union "] {
        if let Some(r) = rest.strip_prefix(kw) {
            let end = r
                .find(|c: char| !(c.is_alphanumeric() || c == '_'))
                .unwrap_or(r.len());
            return (end > 0).then(|| &r[..end]);
        }
    }
    None
}

/// The names of the types and modules an interface text declares.
pub fn declared(text: &str) -> (HashSet<String>, HashSet<String>) {
    let (mut types, mut modules) = (HashSet::new(), HashSet::new());
    for line in text.lines() {
        if let Some(m) = line.strip_prefix("module ") {
            modules.insert(m.trim().to_string());
        } else if let Some(n) = declared_name(line) {
            types.insert(n.to_string());
        }
    }
    (types, modules)
}

impl Stubs {
    pub fn read(text: &str) -> Stubs {
        let mut out = Stubs::default();
        let mut module: Option<String> = None;
        let mut doc = String::new();
        // a type under way: its text so far and the brace depth
        let mut open: Option<(String, String, i32)> = None;
        for line in text.lines() {
            if let Some((name, body, depth)) = open.as_mut() {
                body.push_str(line);
                body.push('\n');
                *depth += brace_delta(line);
                if *depth <= 0 {
                    out.types.push(StubType {
                        name: std::mem::take(name),
                        text: std::mem::take(body),
                    });
                    open = None;
                }
                continue;
            }
            let t = line.trim();
            if let Some(m) = t.strip_prefix("module ") {
                module = Some(m.trim().to_string());
                doc.clear();
                continue;
            }
            if t.starts_with("///") {
                doc.push_str(t.trim_start_matches('/').trim());
                doc.push('\n');
                continue;
            }
            if t.is_empty() || t.starts_with("//") {
                continue;
            }
            if let Some(m) = &module {
                if let Some(rest) = t.strip_prefix("fn ") {
                    let end = rest
                        .find(|c: char| !(c.is_alphanumeric() || c == '_'))
                        .unwrap_or(rest.len());
                    out.fns.push(StubFn {
                        module: m.clone(),
                        name: rest[..end].to_string(),
                        signature: rest[end..].to_string(),
                        doc: std::mem::take(&mut doc),
                    });
                }
                doc.clear();
                continue;
            }
            // before the first `module`: types
            let Some(name) = declared_name(t) else {
                doc.clear();
                continue;
            };
            let mut body = String::new();
            for d in doc.lines() {
                body.push_str("/// ");
                body.push_str(d);
                body.push('\n');
            }
            doc.clear();
            body.push_str(line);
            body.push('\n');
            let depth = brace_delta(line);
            if depth <= 0 {
                out.types.push(StubType {
                    name: name.to_string(),
                    text: body,
                });
            } else {
                open = Some((name.to_string(), body, depth));
            }
        }
        out
    }
}

fn brace_delta(line: &str) -> i32 {
    let mut depth = 0;
    let mut in_str = false;
    let mut prev = ' ';
    for c in line.chars() {
        match c {
            '"' if prev != '\\' => in_str = !in_str,
            '{' if !in_str => depth += 1,
            '}' if !in_str => depth -= 1,
            _ => {}
        }
        prev = c;
    }
    depth
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = r#"// comment
@component @module("bevy") struct Transform {
    translation: Vec3 = Vec3::new(0.0, 0.0, 0.0),
}
/// A handle.
@module("ui") struct Widget { h: int }
@module("audio") enum Bus {
    Master,
    Sfx,
}
module ui
/// Is the UI on screen already?
fn is_drawn() -> bool
fn press(w: Widget, label: string)
module audio
fn play(sound: Asset<Audio>, volume: float, pitch: float)
"#;

    #[test]
    fn it_cuts_the_types_and_the_functions() {
        let s = Stubs::read(TEXT);
        let names: Vec<&str> = s.types.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["Transform", "Widget", "Bus"]);
        assert!(s.types[1].text.starts_with("/// A handle.\n@module"));
        assert!(s.types[2].text.contains("Sfx"));
        assert_eq!(s.fns.len(), 3);
        assert_eq!(s.fns[0].module, "ui");
        assert_eq!(s.fns[0].name, "is_drawn");
        assert_eq!(s.fns[0].signature, "() -> bool");
        assert_eq!(s.fns[0].doc, "Is the UI on screen already?\n");
        assert_eq!(s.fns[1].signature, "(w: Widget, label: string)");
        assert_eq!(s.fns[2].module, "audio");
    }

    #[test]
    fn it_names_what_a_text_declares() {
        let (types, modules) = declared(TEXT);
        assert!(types.contains("Transform") && types.contains("Bus") && types.contains("Widget"));
        assert!(modules.contains("ui") && modules.contains("audio"));
    }
}
