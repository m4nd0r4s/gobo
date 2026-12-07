//! Everything the editor knows about one file at one version: the parse, the checker's
//! diagnostics, the type trace and the name index.
use crate::resolve::{self, AssetInfo, InterfaceFile, SymbolIndex};
use gobo_core::analysis::{self, Analysis};
use gobo_core::assets::AssetSchemaProvider;
use gobo_core::ty::Ty;
use gobo_syntax::{Parsed, Span};
use std::collections::HashMap;
use std::sync::OnceLock;

/// The prelude, parsed once: its declarations have docs the editor shows.
pub fn prelude() -> &'static Parsed {
    static P: OnceLock<Parsed> = OnceLock::new();
    P.get_or_init(|| gobo_syntax::parse_module(gobo_core::PRELUDE))
}

/// The interface files of the project merged into one text (the checker takes one interface),
/// with the offsets to map a span of the merge back to its file.
pub struct MergedInterface {
    pub text: String,
    pub parsed: Parsed,
    /// `(name, start, end)` of every file in `text`.
    pub files: Vec<(String, u32, u32)>,
    /// One parse per file, for the resolver (spans local to the file).
    pub per_file: Vec<Parsed>,
}

impl MergedInterface {
    pub fn new(files: &[(String, String)]) -> MergedInterface {
        let mut text = String::new();
        let mut spans = Vec::new();
        let mut per_file = Vec::new();
        for (name, t) in files {
            let start = text.len() as u32;
            text.push_str(t);
            text.push('\n');
            spans.push((name.clone(), start, text.len() as u32));
            per_file.push(gobo_syntax::parse_interface(t));
        }
        let parsed = gobo_syntax::parse_interface(&text);
        MergedInterface {
            text,
            parsed,
            files: spans,
            per_file,
        }
    }
    pub fn empty() -> MergedInterface {
        MergedInterface::new(&[])
    }
}

/// What a file knows of the project it is in (L4d).
pub struct ProjectCtx {
    /// The project's files in path order (`Origin::Project(i)` is `files[i]`).
    pub files: Vec<crate::workspace::ProjectFile>,
    /// This file's place in `files`.
    pub me: usize,
    /// The files laid end to end, this one first: spans of the project's analysis index its text.
    pub map: gobo_syntax::SourceMap,
    /// For each file of `map`, its index in `files`.
    pub map_to_file: Vec<usize>,
}

pub struct FileAnalysis {
    pub core: Analysis,
    /// The project the file is in, if it is in one.
    pub project: Option<ProjectCtx>,
    /// The version of the project's files this analysis used (0 outside a project).
    pub epoch: u64,
    pub index: SymbolIndex,
    pub ty_at: HashMap<(u32, u32), Ty>,
    /// The version of the interface set this analysis used.
    pub iface_version: u64,
    /// The `use asset` declarations of the file with the schemas the provider gave.
    pub assets: Vec<AssetInfo>,
}

impl FileAnalysis {
    pub fn build(
        parsed: &Parsed,
        iface: &MergedInterface,
        iface_version: u64,
        bodies: bool,
        schemas: Option<&dyn AssetSchemaProvider>,
    ) -> FileAnalysis {
        let interface = (!iface.files.is_empty()).then_some(&iface.parsed);
        let core = analysis::analyze_with_assets(parsed, interface, &[], bodies, schemas);
        let assets: Vec<AssetInfo> = parsed
            .module
            .items
            .iter()
            .filter_map(|i| match i {
                gobo_syntax::ast::Item::UseAsset(u) => Some(AssetInfo {
                    alias: u.alias.name.clone(),
                    path: u.path.clone(),
                    alias_span: u.alias.span,
                    path_span: u.path_span,
                    schema: schemas.and_then(|p| p.schema(&u.path).ok()),
                }),
                _ => None,
            })
            .collect();
        let ty_at: HashMap<(u32, u32), Ty> = core
            .trace
            .exprs
            .iter()
            .map(|(s, t)| ((s.start, s.end), *t))
            .collect();
        let files: Vec<InterfaceFile<'_>> = iface
            .per_file
            .iter()
            .enumerate()
            .map(|(index, p)| InterfaceFile {
                index,
                module: &p.module,
            })
            .collect();
        let index = resolve::index(
            parsed.tree.source(),
            &parsed.module,
            &prelude().module,
            &files,
            &core,
            &ty_at,
            &assets,
            &[],
            "",
            &Default::default(),
        );
        FileAnalysis {
            core,
            project: None,
            epoch: 0,
            index,
            ty_at,
            iface_version,
            assets,
        }
    }

    /// The analysis of a file in a project: the whole project is checked with this file first (so
    /// its spans are its own), the other files' items are declared for the editor's index.
    /// `others` are the project's other files in path order, `(index in files, parse, text)`.
    #[allow(clippy::too_many_arguments)]
    pub fn build_project(
        parsed: &Parsed,
        text: &str,
        me_file: &crate::workspace::ProjectFile,
        files: &[crate::workspace::ProjectFile],
        me: usize,
        others: &[(usize, &Parsed, &str)],
        iface: &MergedInterface,
        iface_version: u64,
        epoch: u64,
        schemas: Option<&dyn AssetSchemaProvider>,
    ) -> FileAnalysis {
        let interface = (!iface.files.is_empty()).then_some(&iface.parsed);
        // this file first, then the others in path order
        let mut order: Vec<gobo_core::ParsedFile<'_>> = vec![gobo_core::ParsedFile {
            path: &me_file.path_text,
            module: &me_file.module,
            text,
            parsed,
        }];
        let mut map_to_file = vec![me];
        for (i, p, t) in others {
            order.push(gobo_core::ParsedFile {
                path: &files[*i].path_text,
                module: &files[*i].module,
                text: t,
                parsed: p,
            });
            map_to_file.push(*i);
        }
        let iface_items: Vec<gobo_syntax::ast::Item> = interface
            .map(|p| p.module.items.clone())
            .unwrap_or_default();
        let lp = gobo_core::link_parsed(&order, &iface_items);
        let mut core = analysis::analyze_project(&lp, interface, &[], true, schemas);
        // the other files report their own problems: keep what is in this file (or has no place)
        let len = text.len() as u32;
        core.diagnostics.retain(|d| d.span.start <= len);
        for d in &mut core.diagnostics {
            d.labels.retain(|l| l.span.start <= len);
            d.fixes
                .retain(|f| f.edits.iter().all(|(s, _)| s.start <= len));
        }
        let assets: Vec<AssetInfo> = parsed
            .module
            .items
            .iter()
            .filter_map(|i| match i {
                gobo_syntax::ast::Item::UseAsset(u) => Some(AssetInfo {
                    alias: u.alias.name.clone(),
                    path: u.path.clone(),
                    alias_span: u.alias.span,
                    path_span: u.path_span,
                    schema: schemas.and_then(|p| p.schema(&u.path).ok()),
                }),
                _ => None,
            })
            .collect();
        let ty_at: HashMap<(u32, u32), Ty> = core
            .trace
            .exprs
            .iter()
            .filter(|(s, _)| s.start <= len)
            .map(|(s, t)| ((s.start, s.end), *t))
            .collect();
        let ifiles: Vec<InterfaceFile<'_>> = iface
            .per_file
            .iter()
            .enumerate()
            .map(|(index, p)| InterfaceFile {
                index,
                module: &p.module,
            })
            .collect();
        let project: Vec<resolve::ProjectDecl<'_>> = others
            .iter()
            .map(|(i, p, _)| resolve::ProjectDecl {
                index: *i,
                module: &files[*i].module,
                ast: &p.module,
            })
            .collect();
        let modules: std::collections::HashSet<String> = lp.items.keys().cloned().collect();
        let index = resolve::index(
            parsed.tree.source(),
            &parsed.module,
            &prelude().module,
            &ifiles,
            &core,
            &ty_at,
            &assets,
            &project,
            &me_file.module,
            &modules,
        );
        FileAnalysis {
            core,
            project: Some(ProjectCtx {
                files: files.to_vec(),
                me,
                map: lp.map,
                map_to_file,
            }),
            epoch,
            index,
            ty_at,
            iface_version,
            assets,
        }
    }

    /// A type name as the file writes it: the checker's `bullets::Bullet` is `Bullet` (and
    /// `[bullets::Bullet]` is `[Bullet]`) for a file of the project.
    pub fn bare_type(&self, name: &str) -> String {
        let Some(p) = &self.project else {
            return name.to_string();
        };
        let mut mods: Vec<&str> = p
            .files
            .iter()
            .map(|f| f.module.as_str())
            .filter(|m| !m.is_empty())
            .collect();
        mods.sort_by_key(|m| std::cmp::Reverse(m.len()));
        let mut out = String::with_capacity(name.len());
        let b = name.as_bytes();
        let mut i = 0;
        'outer: while i < b.len() {
            let boundary = i == 0
                || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_' || b[i - 1] == b':');
            if boundary {
                for m in &mods {
                    if name[i..].starts_with(m) && name[i + m.len()..].starts_with("::") {
                        i += m.len() + 2;
                        continue 'outer;
                    }
                }
            }
            let ch = name[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
        out
    }

    /// The name the program gives a type written as `name` here (`Door` -> `doors::Door` when
    /// the global of that name is in a module).
    pub fn qualified_type(&self, name: &str) -> String {
        match self.index.globals.get(name) {
            Some(&id) => self.index.defs[id].qualified(),
            None => name.to_string(),
        }
    }

    pub fn ty_name_at(&self, span: Span) -> Option<String> {
        self.ty_at
            .get(&(span.start, span.end))
            .map(|t| self.bare_type(&self.core.ty_name(*t)))
    }

    /// The smallest checked expression that contains `offset`, with its type.
    pub fn expr_at(&self, offset: u32) -> Option<(Span, String)> {
        self.core
            .trace
            .exprs
            .iter()
            .filter(|(s, _)| s.start <= offset && offset <= s.end && !s.is_empty())
            .min_by_key(|(s, _)| s.len())
            .map(|(s, t)| (*s, self.bare_type(&self.core.ty_name(*t))))
    }
}
