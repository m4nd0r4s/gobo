//! The swap seam: the same event stream from `gobo_syntax::parser` is fed to the hand-rolled flat
//! tree and to `rowan`, and the two must agree on the text, the number of nodes and tokens, the
//! kind of every element in preorder, every span, and the declarations extracted from them. If the
//! Studio ever needs persistent or mutable trees (L4a), a `rowan` sink replaces the flat builder
//! and this test proves the typed layer sees the same tree.
use gobo_syntax::green::{GreenBuilder, Node, SyntaxTree};
use gobo_syntax::parser::{TreeSink, parse};
use gobo_syntax::{SyntaxKind, SyntaxKind as K};
use rowan::{GreenNode, GreenNodeBuilder, Language, NodeOrToken};
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct GoboLang;
impl Language for GoboLang {
    type Kind = SyntaxKind;
    fn kind_from_raw(raw: rowan::SyntaxKind) -> SyntaxKind {
        SyntaxKind::from_u16(raw.0)
    }
    fn kind_to_raw(kind: SyntaxKind) -> rowan::SyntaxKind {
        rowan::SyntaxKind(kind as u16)
    }
}

struct RowanSink(GreenNodeBuilder<'static>);
impl TreeSink for RowanSink {
    fn start_node(&mut self, kind: SyntaxKind) {
        self.0.start_node(rowan::SyntaxKind(kind as u16));
    }
    fn token(&mut self, kind: SyntaxKind, text: &str) {
        self.0.token(rowan::SyntaxKind(kind as u16), text);
    }
    fn finish_node(&mut self) {
        self.0.finish_node();
    }
}

fn build(src: &str) -> (SyntaxTree, GreenNode) {
    let p = parse(src);
    let mut flat = GreenBuilder::new(src);
    p.build(src, &mut flat);
    let mut r = RowanSink(GreenNodeBuilder::new());
    p.build(src, &mut r);
    (flat.finish(), r.0.finish())
}

type Row = (SyntaxKind, u32, u32, bool);

/// Preorder `(kind, start, end, is_token)` of the flat tree.
fn flat_walk(n: Node<'_>, out: &mut Vec<Row>) {
    let sp = n.span();
    out.push((n.kind(), sp.start, sp.end, n.is_token()));
    if !n.is_token() {
        for c in n.children() {
            flat_walk(c, out);
        }
    }
}

fn rowan_walk(n: &rowan::SyntaxNode<GoboLang>, out: &mut Vec<Row>) {
    let r = n.text_range();
    out.push((n.kind(), r.start().into(), r.end().into(), false));
    for c in n.children_with_tokens() {
        match c {
            NodeOrToken::Node(c) => rowan_walk(&c, out),
            NodeOrToken::Token(t) => {
                let r = t.text_range();
                out.push((t.kind(), r.start().into(), r.end().into(), true));
            }
        }
    }
}

/// What a tool extracts from the declarations: the names and shapes of types, fields and fns.
fn decls_flat(tree: &SyntaxTree) -> Vec<String> {
    use gobo_syntax::typed::Item;
    let m = gobo_syntax::typed::module(tree);
    let mut out = Vec::new();
    for item in m.items() {
        match item {
            Item::Type(t) => {
                out.push(format!(
                    "{} {} attrs={}",
                    if t.is_data() { "data" } else { "struct" },
                    t.name().unwrap_or("?"),
                    t.attrs().count()
                ));
                for f in t.fields() {
                    let attrs: Vec<&str> = f.attrs().map(|a| a.text()).collect();
                    out.push(format!(
                        "  field {} export={} default={} attrs={attrs:?}",
                        f.name().unwrap_or("?"),
                        f.is_export(),
                        f.default_span().is_some()
                    ));
                }
            }
            Item::Fn(f) => out.push(format!(
                "fn {} params={}",
                f.name().unwrap_or("?"),
                f.param_count()
            )),
            // enums, traits, impls, `use` and tests are compared through the preorder dump
            Item::Validate(_) | Item::Enum(_) | Item::Other(_) => {}
        }
    }
    out
}

fn first_ident(n: &rowan::SyntaxNode<GoboLang>) -> Option<String> {
    n.children_with_tokens()
        .filter_map(|c| c.into_token())
        .find(|t| t.kind() == K::Ident)
        .map(|t| t.text().to_string())
}

/// The code of a rowan node without its leading and trailing trivia.
fn code_of(a: &rowan::SyntaxNode<GoboLang>) -> String {
    let toks: Vec<_> = a
        .descendants_with_tokens()
        .filter_map(|e| e.into_token())
        .filter(|t| !t.kind().is_trivia())
        .collect();
    let (Some(first), Some(last)) = (toks.first(), toks.last()) else {
        return String::new();
    };
    let base = a.text_range().start();
    let all = a.text().to_string();
    let lead = u32::from(first.text_range().start() - base) as usize;
    let end = u32::from(last.text_range().end() - base) as usize;
    all[lead..end].to_string()
}

/// The declared name: `behaviour Door`, `component Health` and `system regen` begin with a
/// contextual keyword (an identifier), so the name is the second identifier.
fn decl_name(n: &rowan::SyntaxNode<GoboLang>) -> String {
    let idents: Vec<String> = n
        .children_with_tokens()
        .filter_map(|c| c.into_token())
        .filter(|t| t.kind() == K::Ident)
        .map(|t| t.text().to_string())
        .collect();
    match n.kind() {
        K::BehaviourDef | K::EcsTypeDef | K::SystemDef => idents.get(1).cloned(),
        _ => idents.first().cloned(),
    }
    .unwrap_or_else(|| "?".into())
}

fn decls_rowan(green: &GreenNode) -> Vec<String> {
    let root = rowan::SyntaxNode::<GoboLang>::new_root(green.clone());
    let mut out = Vec::new();
    for n in root.children() {
        match n.kind() {
            K::StructDef | K::DataDef | K::BehaviourDef | K::EcsTypeDef => {
                let attrs = n.children().filter(|c| c.kind() == K::Attr).count();
                out.push(format!(
                    "{} {} attrs={attrs}",
                    if n.kind() == K::DataDef {
                        "data"
                    } else {
                        "struct"
                    },
                    decl_name(&n),
                ));
                for f in n.children().filter(|c| c.kind() == K::FieldDef) {
                    let attrs: Vec<String> = f
                        .children()
                        .filter(|c| c.kind() == K::Attr)
                        .map(|a| code_of(&a))
                        .collect();
                    out.push(format!(
                        "  field {} export={} default={} attrs={attrs:?}",
                        first_ident(&f).unwrap_or_else(|| "?".into()),
                        f.children_with_tokens()
                            .filter_map(|c| c.into_token())
                            .any(|t| t.kind() == K::ExportKw),
                        f.children().any(|c| c.kind() == K::DefaultValue)
                    ));
                }
            }
            K::FnDef | K::SystemDef => {
                let params = n
                    .children()
                    .find(|c| c.kind() == K::ParamList)
                    .map_or(0, |p| p.children().filter(|c| c.kind() == K::Param).count());
                out.push(format!("fn {} params={params}", decl_name(&n)));
            }
            _ => {}
        }
    }
    out
}

fn corpus() -> Vec<(String, String)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/gobo-syntax/tests/corpus");
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .expect("corpus directory")
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().is_some_and(|x| x == "gobo"))
        .collect();
    files.sort_by_key(|e| e.path());
    assert!(files.len() >= 4, "the corpus is missing");
    files
        .into_iter()
        .map(|e| {
            (
                e.file_name().to_string_lossy().into_owned(),
                std::fs::read_to_string(e.path()).unwrap(),
            )
        })
        .collect()
}

#[test]
fn flat_tree_and_rowan_agree_on_the_corpus() {
    for (name, src) in corpus() {
        let (flat, green) = build(&src);
        // the text
        let root = rowan::SyntaxNode::<GoboLang>::new_root(green.clone());
        assert_eq!(flat.text_from_tokens(), src, "{name}: flat text");
        assert_eq!(root.text().to_string(), src, "{name}: rowan text");
        // preorder kinds and spans, node and token counts
        let (mut a, mut b) = (Vec::new(), Vec::new());
        flat_walk(flat.root(), &mut a);
        rowan_walk(&root, &mut b);
        assert_eq!(a.len(), b.len(), "{name}: entry counts");
        assert_eq!(flat.len(), a.len(), "{name}: flat len");
        for (i, (x, y)) in a.iter().zip(&b).enumerate() {
            assert_eq!(x, y, "{name}: element {i} differs (flat vs rowan)");
        }
        // declaration extraction
        assert_eq!(
            decls_flat(&flat),
            decls_rowan(&green),
            "{name}: declarations"
        );
    }
}

#[test]
fn the_extraction_is_not_vacuous() {
    let (_, src) = corpus()
        .into_iter()
        .find(|(n, _)| n == "weapon.gobo")
        .unwrap();
    let (flat, _) = build(&src);
    let d = decls_flat(&flat);
    assert!(d[0].starts_with("data WeaponStats"), "{d:?}");
    assert!(
        d.iter()
            .any(|l| l.contains("field damage export=true default=true attrs=[")),
        "{d:?}"
    );
    assert!(
        d.iter().any(|l| l.contains("field internal export=false")),
        "{d:?}"
    );
}
