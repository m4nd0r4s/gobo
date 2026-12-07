//! The typed layer over the lossless tree: thin wrappers that know the grammar and expose
//! **positions**, which is what the Studio needs to change a script from the Details panel
//! without moving the rest of the file ("set this export's default", "add `@was`"). The owned
//! [`crate::ast`] is for the checker (it drops positions it does not need); this layer is for
//! tools that write back. Every edit is a [`TextEdit`] against the text; the caller applies it with
//! [`crate::edit::apply_edits`] and re-parses.
use crate::Span;
use crate::SyntaxKind as K;
use crate::edit::TextEdit;
use crate::green::{Node, SyntaxTree};

pub fn module(tree: &SyntaxTree) -> Module<'_> {
    Module(tree.root())
}

#[derive(Clone, Copy)]
pub struct Module<'t>(Node<'t>);

#[derive(Clone, Copy)]
pub enum Item<'t> {
    Fn(FnDef<'t>),
    Type(TypeDef<'t>),
    Validate(Node<'t>),
    Enum(Node<'t>),
    /// A trait, impl, use or test.
    Other(Node<'t>),
}

impl<'t> Module<'t> {
    pub fn items(&self) -> impl Iterator<Item = Item<'t>> + 't {
        self.0.child_nodes().filter_map(|n| match n.kind() {
            K::FnDef | K::SystemDef => Some(Item::Fn(FnDef(n))),
            K::StructDef | K::DataDef | K::BehaviourDef | K::EcsTypeDef => {
                Some(Item::Type(TypeDef(n)))
            }
            K::ValidateDef => Some(Item::Validate(n)),
            K::EnumDef => Some(Item::Enum(n)),
            K::TraitDef | K::ImplDef | K::UseDecl | K::TestDef => Some(Item::Other(n)),
            _ => None,
        })
    }
    pub fn types(&self) -> impl Iterator<Item = TypeDef<'t>> + 't {
        self.items().filter_map(|i| match i {
            Item::Type(t) => Some(t),
            _ => None,
        })
    }
    pub fn fns(&self) -> impl Iterator<Item = FnDef<'t>> + 't {
        self.items().filter_map(|i| match i {
            Item::Fn(f) => Some(f),
            _ => None,
        })
    }
}

fn name_token<'t>(n: Node<'t>) -> Option<Node<'t>> {
    // `behaviour Door` and `component Health` start with a contextual keyword (an identifier)
    if matches!(n.kind(), K::BehaviourDef | K::EcsTypeDef | K::SystemDef) {
        return n.child_tokens().filter(|t| t.kind() == K::Ident).nth(1);
    }
    n.child_token(K::Ident)
}

/// `@name(args)`.
#[derive(Clone, Copy)]
pub struct Attr<'t>(Node<'t>);

impl<'t> Attr<'t> {
    pub fn name(&self) -> Option<&'t str> {
        self.0
            .child_tokens()
            .find(|t| t.kind() == K::Ident || t.kind().is_keyword())
            .map(|t| t.text())
    }
    /// The attribute as written, e.g. `@range(0, 180)`.
    pub fn text(&self) -> &'t str {
        let s = self.0.content_span();
        &self.0.tree_source()[s.start as usize..s.end as usize]
    }
    pub fn span(&self) -> Span {
        self.0.content_span()
    }
}

#[derive(Clone, Copy)]
pub struct TypeDef<'t>(Node<'t>);

impl<'t> TypeDef<'t> {
    pub fn is_data(&self) -> bool {
        self.0.kind() == K::DataDef
    }
    pub fn name(&self) -> Option<&'t str> {
        name_token(self.0).map(|t| t.text())
    }
    pub fn name_span(&self) -> Option<Span> {
        name_token(self.0).map(|t| t.span())
    }
    pub fn span(&self) -> Span {
        self.0.content_span()
    }
    pub fn attrs(&self) -> impl Iterator<Item = Attr<'t>> + 't {
        self.0
            .child_nodes()
            .filter(|n| n.kind() == K::Attr)
            .map(Attr)
    }
    pub fn fields(&self) -> impl Iterator<Item = FieldDef<'t>> + 't {
        self.0
            .child_nodes()
            .filter(|n| n.kind() == K::FieldDef)
            .map(FieldDef)
    }
    /// The edit that appends a field before the closing brace.
    pub fn add_field_edit(&self, text: &str) -> Option<TextEdit> {
        let close = self
            .0
            .child_tokens()
            .filter(|t| t.kind() == K::RBrace)
            .last()?;
        Some(TextEdit::insert(
            close.span().start,
            format!("    {text}\n"),
        ))
    }
}

#[derive(Clone, Copy)]
pub struct FieldDef<'t>(Node<'t>);

impl<'t> FieldDef<'t> {
    pub fn name(&self) -> Option<&'t str> {
        name_token(self.0).map(|t| t.text())
    }
    pub fn name_span(&self) -> Option<Span> {
        name_token(self.0).map(|t| t.span())
    }
    pub fn is_export(&self) -> bool {
        self.0.child_token(K::ExportKw).is_some()
    }
    pub fn attrs(&self) -> impl Iterator<Item = Attr<'t>> + 't {
        self.0
            .child_nodes()
            .filter(|n| n.kind() == K::Attr)
            .map(Attr)
    }
    pub fn ty(&self) -> Option<Node<'t>> {
        self.0.child_nodes().find(|n| {
            matches!(
                n.kind(),
                K::TypeRef | K::ListType | K::OptionType | K::TupleType | K::FnType
            )
        })
    }
    /// The span of the default expression (after `=`), if there is one.
    pub fn default_span(&self) -> Option<Span> {
        let d = self.0.child_node(K::DefaultValue)?;
        d.child_nodes().next().map(|e| e.content_span())
    }
    /// The edit that sets the default to `value` (source text), replacing the old one or adding
    /// ` = value` after the type. Nothing else in the file moves.
    pub fn set_default_edit(&self, value: &str) -> Option<TextEdit> {
        match self.default_span() {
            Some(sp) => Some(TextEdit::replace(sp, value)),
            None => {
                let end = self.ty()?.content_span().end;
                Some(TextEdit::insert(end, format!(" = {value}")))
            }
        }
    }
    /// The edit that adds an attribute (`@was("old")`): after the modifier (`export @was("old") x`),
    /// or in front of the field's code when it has none.
    pub fn add_attr_edit(&self, attr: &str) -> TextEdit {
        if let Some(m) = self
            .0
            .child_tokens()
            .find(|t| matches!(t.kind(), K::ExportKw | K::VarKw))
        {
            return TextEdit::insert(m.span().end, format!(" {attr}"));
        }
        let at = self.0.content_span().start;
        TextEdit::insert(at, format!("{attr} "))
    }
}

#[derive(Clone, Copy)]
pub struct FnDef<'t>(Node<'t>);

impl<'t> FnDef<'t> {
    pub fn name(&self) -> Option<&'t str> {
        name_token(self.0).map(|t| t.text())
    }
    pub fn name_span(&self) -> Option<Span> {
        name_token(self.0).map(|t| t.span())
    }
    pub fn span(&self) -> Span {
        self.0.content_span()
    }
    pub fn param_count(&self) -> usize {
        self.0.child_node(K::ParamList).map_or(0, |p| {
            p.child_nodes().filter(|n| n.kind() == K::Param).count()
        })
    }
}
