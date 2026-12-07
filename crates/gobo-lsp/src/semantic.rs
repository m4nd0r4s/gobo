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

pub struct FileAnalysis {
    pub core: Analysis,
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
        );
        FileAnalysis {
            core,
            index,
            ty_at,
            iface_version,
            assets,
        }
    }

    pub fn ty_name_at(&self, span: Span) -> Option<String> {
        self.ty_at
            .get(&(span.start, span.end))
            .map(|t| self.core.ty_name(*t))
    }

    /// The smallest checked expression that contains `offset`, with its type.
    pub fn expr_at(&self, offset: u32) -> Option<(Span, String)> {
        self.core
            .trace
            .exprs
            .iter()
            .filter(|(s, _)| s.start <= offset && offset <= s.end && !s.is_empty())
            .min_by_key(|(s, _)| s.len())
            .map(|(s, t)| (*s, self.core.ty_name(*t)))
    }
}
