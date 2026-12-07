//! The documents the editor has open, the project's interface files, and the analysis cache.
//! `Workspace` is the in-process API: the Studio links it and calls the features directly with
//! byte offsets; the protocol layer in [`crate::server`] is a thin wrapper.
use crate::semantic::{FileAnalysis, MergedInterface};
use crate::taskview::TaskView;
use crate::text::{Encoding, LineIndex, Pos};
use gobo_syntax::Parsed;
use gobo_syntax::incremental::{ReparseInfo, reparse};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocKind {
    /// A `.gobo` script.
    Script,
    /// A `.goboi` interface of the host.
    Interface,
}

impl DocKind {
    pub fn of(uri: &str, language_id: Option<&str>) -> DocKind {
        if language_id == Some("goboi") || uri.ends_with(".goboi") {
            DocKind::Interface
        } else {
            DocKind::Script
        }
    }
}

pub struct Document {
    pub uri: String,
    pub kind: DocKind,
    pub text: String,
    pub version: i32,
    pub lines: LineIndex,
    pub parsed: Parsed,
    /// What the last edit cost to re-parse.
    pub last_reparse: Option<ReparseInfo>,
    analysis: RefCell<Option<Rc<FileAnalysis>>>,
}

impl Document {
    pub fn new(uri: &str, kind: DocKind, text: String, version: i32, enc: Encoding) -> Document {
        let parsed = match kind {
            DocKind::Script => gobo_syntax::parse_module(&text),
            DocKind::Interface => gobo_syntax::parse_interface(&text),
        };
        Document {
            uri: uri.to_string(),
            kind,
            lines: LineIndex::new(&text, enc),
            text,
            version,
            parsed,
            last_reparse: None,
            analysis: RefCell::new(None),
        }
    }

    /// Replace the text (after the edits of one `didChange`) and re-parse incrementally.
    pub fn set_text(&mut self, text: String, version: i32, enc: Encoding) {
        let (parsed, info) = reparse(&self.parsed, &text, self.kind == DocKind::Interface);
        self.parsed = parsed;
        self.last_reparse = Some(info);
        self.lines = LineIndex::new(&text, enc);
        self.text = text;
        self.version = version;
        *self.analysis.borrow_mut() = None;
    }

    pub fn offset(&self, p: Pos) -> u32 {
        self.lines.offset(&self.text, p)
    }
    pub fn pos(&self, offset: u32) -> Pos {
        self.lines.pos(&self.text, offset)
    }
}

/// Where `use asset "…"` paths come from: the Studio plugs in its asset database, the stand-alone
/// server lists the files under the workspace.
pub trait AssetProvider {
    /// Every asset path that starts with `prefix` (forward slashes, relative to the project).
    fn paths(&self, prefix: &str) -> Vec<String>;
}

/// The default provider: the files under a directory (skipping `target`, `node_modules`, `.git`).
pub struct DirAssets {
    pub root: PathBuf,
    pub extensions: Vec<String>,
}

impl AssetProvider for DirAssets {
    fn paths(&self, prefix: &str) -> Vec<String> {
        let mut out = Vec::new();
        walk(&self.root, &self.root, 0, &mut |rel, ext| {
            if (self.extensions.is_empty() || self.extensions.iter().any(|e| e == ext))
                && rel.starts_with(prefix)
            {
                out.push(rel.to_string());
            }
        });
        out.sort();
        out
    }
}

pub(crate) fn walk(root: &Path, dir: &Path, depth: u32, f: &mut dyn FnMut(&str, &str)) {
    if depth > 8 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let p = e.path();
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || name == "target" || name == "node_modules" {
            continue;
        }
        if p.is_dir() {
            walk(root, &p, depth + 1, f);
        } else if let Ok(rel) = p.strip_prefix(root) {
            let rel = rel.to_string_lossy().replace('\\', "/");
            let ext = p.extension().map(|x| x.to_string_lossy().into_owned());
            f(&rel, ext.as_deref().unwrap_or(""));
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct HintConfig {
    pub types: bool,
    pub parameters: bool,
    pub mutation: bool,
    pub suspends: bool,
}

impl Default for HintConfig {
    fn default() -> Self {
        HintConfig {
            types: true,
            parameters: true,
            mutation: true,
            suspends: false,
        }
    }
}

struct NoAssets;
impl AssetProvider for NoAssets {
    fn paths(&self, _: &str) -> Vec<String> {
        Vec::new()
    }
}

pub fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let b = rest.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Ok(v) = u8::from_str_radix(&rest[i + 1..i + 3], 16)
        {
            out.push(v);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    Some(PathBuf::from(String::from_utf8_lossy(&out).into_owned()))
}

pub fn path_to_uri(p: &Path) -> String {
    let mut s = String::from("file://");
    for b in p.to_string_lossy().bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                s.push(b as char)
            }
            _ => s.push_str(&format!("%{b:02X}")),
        }
    }
    s
}

pub struct Workspace {
    pub enc: Encoding,
    docs: BTreeMap<String, Document>,
    /// Interface texts by name: the files of the workspace, replaced by an open document's text,
    /// plus the ones the host registered in memory.
    iface_disk: BTreeMap<String, String>,
    iface_memory: BTreeMap<String, String>,
    iface_version: u64,
    merged: RefCell<Option<Rc<MergedInterface>>>,
    /// `.gobo` files of the workspace that are not open (for workspace symbols).
    disk_scripts: BTreeMap<String, Parsed>,
    pub roots: Vec<PathBuf>,
    pub assets: Box<dyn AssetProvider>,
    /// What `use asset "path" as name` makes of an asset (its schema): the Studio plugs in the
    /// asset database (`prism_gobo`), the stand-alone server reads `assets.schema.ron`.
    pub schemas: Option<std::sync::Arc<dyn gobo_core::assets::AssetSchemaProvider>>,
    /// What the running game reports (the debugger's and the Studio's task list).
    pub tasks: TaskView,
    /// Rename of an export or variant adds `@was("old")`.
    pub rename_adds_was: bool,
    /// Inlay hints the client asked for.
    pub hints: HintConfig,
}

impl Default for Workspace {
    fn default() -> Self {
        Workspace::new()
    }
}

impl Workspace {
    pub fn new() -> Workspace {
        Workspace {
            enc: Encoding::Utf16,
            docs: BTreeMap::new(),
            iface_disk: BTreeMap::new(),
            iface_memory: BTreeMap::new(),
            iface_version: 1,
            merged: RefCell::new(None),
            disk_scripts: BTreeMap::new(),
            roots: Vec::new(),
            assets: Box::new(NoAssets),
            schemas: None,
            tasks: TaskView::default(),
            rename_adds_was: true,
            hints: HintConfig::default(),
        }
    }

    // ---- documents ------------------------------------------------------------------------

    pub fn open(&mut self, uri: &str, language_id: Option<&str>, text: String, version: i32) {
        let kind = DocKind::of(uri, language_id);
        let d = Document::new(uri, kind, text, version, self.enc);
        if kind == DocKind::Interface {
            self.bump_interfaces();
        }
        self.docs.insert(uri.to_string(), d);
        self.disk_scripts.remove(uri);
    }

    pub fn change(&mut self, uri: &str, version: i32, text: String) {
        let enc = self.enc;
        let mut was_iface = false;
        if let Some(d) = self.docs.get_mut(uri) {
            was_iface = d.kind == DocKind::Interface;
            d.set_text(text, version, enc);
        }
        if was_iface {
            self.bump_interfaces();
        }
    }

    pub fn close(&mut self, uri: &str) {
        if let Some(d) = self.docs.remove(uri) {
            if d.kind == DocKind::Interface {
                self.bump_interfaces();
            } else if let Some(p) = uri_to_path(uri)
                && let Ok(t) = std::fs::read_to_string(&p)
            {
                self.disk_scripts
                    .insert(uri.to_string(), gobo_syntax::parse_module(&t));
            }
        }
    }

    pub fn doc(&self, uri: &str) -> Option<&Document> {
        self.docs.get(uri)
    }
    pub fn docs(&self) -> impl Iterator<Item = &Document> {
        self.docs.values()
    }
    pub fn disk_scripts(&self) -> impl Iterator<Item = (&String, &Parsed)> {
        self.disk_scripts.iter()
    }

    // ---- interfaces -----------------------------------------------------------------------

    fn bump_interfaces(&mut self) {
        self.iface_version += 1;
        *self.merged.borrow_mut() = None;
    }

    /// Register a `.goboi` text under a name (the Studio generates them from its registry).
    pub fn set_interface(&mut self, name: &str, text: &str) {
        self.iface_memory.insert(name.to_string(), text.to_string());
        self.bump_interfaces();
    }
    pub fn remove_interface(&mut self, name: &str) {
        self.iface_memory.remove(name);
        self.bump_interfaces();
    }

    /// Add a project folder: read its `.goboi` files and index its `.gobo` files.
    pub fn add_root(&mut self, root: &Path) {
        self.roots.push(root.to_path_buf());
        let mut found: Vec<(String, String)> = Vec::new();
        let mut scripts: Vec<(String, String)> = Vec::new();
        walk(root, root, 0, &mut |rel, ext| {
            let p = root.join(rel);
            match ext {
                "goboi" => {
                    if let Ok(t) = std::fs::read_to_string(&p) {
                        found.push((path_to_uri(&p), t));
                    }
                }
                "gobo" => {
                    if let Ok(t) = std::fs::read_to_string(&p) {
                        scripts.push((path_to_uri(&p), t));
                    }
                }
                _ => {}
            }
        });
        for (uri, t) in found {
            self.iface_disk.insert(uri, t);
        }
        for (uri, t) in scripts {
            if !self.docs.contains_key(&uri) {
                self.disk_scripts.insert(uri, gobo_syntax::parse_module(&t));
            }
        }
        self.bump_interfaces();
    }

    /// Re-read a file the client says changed on disk.
    pub fn file_changed(&mut self, uri: &str, deleted: bool) {
        let Some(path) = uri_to_path(uri) else { return };
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        let text = if deleted {
            None
        } else {
            std::fs::read_to_string(&path).ok()
        };
        match ext {
            "goboi" => {
                match text {
                    Some(t) => self.iface_disk.insert(uri.to_string(), t),
                    None => self.iface_disk.remove(uri),
                };
                self.bump_interfaces();
            }
            "gobo" if !self.docs.contains_key(uri) => match text {
                Some(t) => {
                    self.disk_scripts
                        .insert(uri.to_string(), gobo_syntax::parse_module(&t));
                }
                None => {
                    self.disk_scripts.remove(uri);
                }
            },
            _ => {}
        }
    }

    /// The merged interface of the project: disk files (an open document replaces its file),
    /// then the ones registered in memory.
    pub fn interface(&self) -> Rc<MergedInterface> {
        if let Some(m) = self.merged.borrow().as_ref() {
            return m.clone();
        }
        let mut files: BTreeMap<String, String> = self.iface_disk.clone();
        for d in self.docs.values() {
            if d.kind == DocKind::Interface {
                files.insert(d.uri.clone(), d.text.clone());
            }
        }
        for (n, t) in &self.iface_memory {
            files.insert(n.clone(), t.clone());
        }
        let files: Vec<(String, String)> = files.into_iter().collect();
        let m = Rc::new(MergedInterface::new(&files));
        *self.merged.borrow_mut() = Some(m.clone());
        m
    }

    pub fn interface_version(&self) -> u64 {
        self.iface_version
    }

    // ---- analysis -------------------------------------------------------------------------

    /// The analysis of a script at its current text (cached until the next edit).
    pub fn analysis(&self, uri: &str) -> Option<Rc<FileAnalysis>> {
        let d = self.docs.get(uri)?;
        if d.kind != DocKind::Script {
            return None;
        }
        if let Some(a) = d.analysis.borrow().as_ref()
            && a.iface_version == self.iface_version
        {
            return Some(a.clone());
        }
        let iface = self.interface();
        let a = Rc::new(FileAnalysis::build(
            &d.parsed,
            &iface,
            self.iface_version,
            true,
            self.schemas.as_deref(),
        ));
        *d.analysis.borrow_mut() = Some(a.clone());
        Some(a)
    }

    /// Plug in the schemas of `use asset` (or remove them with `None`); every open script is
    /// analysed again.
    pub fn set_asset_schemas(
        &mut self,
        p: Option<std::sync::Arc<dyn gobo_core::assets::AssetSchemaProvider>>,
    ) {
        self.schemas = p;
        self.bump_interfaces();
    }

    /// Read `assets.schema.ron` from the project roots (the first that has one) and use it as
    /// the schema provider. Returns what happened, for the log.
    pub fn load_asset_schemas(&mut self) -> Option<Result<usize, String>> {
        for r in self.roots.clone() {
            for candidate in [
                r.join("assets.schema.ron"),
                r.join("assets").join("assets.schema.ron"),
            ] {
                if candidate.is_file() {
                    return Some(match gobo_core::assets::RonAssets::from_file(&candidate) {
                        Ok(a) => {
                            let n = a.len();
                            self.set_asset_schemas(Some(std::sync::Arc::new(a)));
                            Ok(n)
                        }
                        Err(e) => Err(e),
                    });
                }
            }
        }
        None
    }

    /// The uri of the i-th interface file of the merge.
    pub fn interface_uri(&self, file: usize) -> Option<String> {
        self.interface().files.get(file).map(|f| f.0.clone())
    }
}
