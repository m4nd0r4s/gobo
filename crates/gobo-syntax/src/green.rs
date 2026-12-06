//! A hand-rolled **flat lossless tree**: one preorder `Vec<Entry>` of 20-byte entries (nodes and
//! tokens), with absolute offsets, a parent index and a subtree-end index. Token text is not
//! stored: it is sliced from the source the tree owns. Cursors ([`Node`]) are `Copy` and cost
//! two words.
//!
//! Trade-off against `rowan` (measured in `docs/language-spikes.md`): smaller and faster to
//! build, O(1) parent and sibling moves, no refcounts; but it is **not persistent** (no
//! structural sharing between versions, no cheap edit): an edit means re-parse, which is the
//! plan anyway (formatter and Details write-back edit the *text* and re-parse).

use crate::parser::TreeSink;
use crate::{Span, SyntaxKind};

const NONE: u32 = u32::MAX;

#[derive(Clone, Copy, Debug)]
struct Entry {
    start: u32,
    end: u32,
    parent: u32,
    /// Index of the first entry after this subtree (`idx + 1` for a token).
    next: u32,
    kind: SyntaxKind,
}

pub struct SyntaxTree {
    src: Box<str>,
    entries: Vec<Entry>,
}

pub struct GreenBuilder {
    src: Box<str>,
    entries: Vec<Entry>,
    open: Vec<u32>,
    offset: u32,
}

impl GreenBuilder {
    pub fn new(src: &str) -> GreenBuilder {
        GreenBuilder {
            src: src.into(),
            entries: Vec::with_capacity(src.len() / 2 + 8),
            open: Vec::with_capacity(32),
            offset: 0,
        }
    }
    pub fn finish(self) -> SyntaxTree {
        assert!(self.open.is_empty(), "unbalanced tree events");
        SyntaxTree {
            src: self.src,
            entries: self.entries,
        }
    }
}

impl TreeSink for GreenBuilder {
    fn start_node(&mut self, kind: SyntaxKind) {
        let idx = self.entries.len() as u32;
        let parent = self.open.last().copied().unwrap_or(NONE);
        self.entries.push(Entry {
            start: self.offset,
            end: self.offset,
            parent,
            next: NONE,
            kind,
        });
        self.open.push(idx);
    }
    fn token(&mut self, kind: SyntaxKind, text: &str) {
        let idx = self.entries.len() as u32;
        let parent = self.open.last().copied().unwrap_or(NONE);
        let end = self.offset + text.len() as u32;
        self.entries.push(Entry {
            start: self.offset,
            end,
            parent,
            next: idx + 1,
            kind,
        });
        self.offset = end;
    }
    fn finish_node(&mut self) {
        let idx = self.open.pop().expect("finish without start");
        let next = self.entries.len() as u32;
        let e = &mut self.entries[idx as usize];
        e.end = self.offset;
        e.next = next;
    }
}

impl SyntaxTree {
    pub fn root(&self) -> Node<'_> {
        Node { tree: self, idx: 0 }
    }
    pub fn source(&self) -> &str {
        &self.src
    }
    /// Number of nodes plus tokens.
    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
    /// Heap bytes owned by the tree (source copy included).
    pub fn heap_bytes(&self) -> usize {
        self.src.len() + self.entries.capacity() * std::mem::size_of::<Entry>()
    }
    /// The deepest token that contains `offset` (the token to its left at a boundary is not
    /// considered: this is the token *starting at or covering* the offset).
    pub fn token_at(&self, offset: u32) -> Option<Node<'_>> {
        let i = self.entries.partition_point(|e| e.start <= offset);
        (0..i).rev().find_map(|j| {
            let e = &self.entries[j];
            (e.kind.is_token() && e.start <= offset && offset < e.end).then_some(Node {
                tree: self,
                idx: j as u32,
            })
        })
    }
    /// Reconstruct the text by concatenating all tokens: used to assert losslessness.
    pub fn text_from_tokens(&self) -> String {
        let mut s = String::with_capacity(self.src.len());
        for e in &self.entries {
            if e.kind.is_token() {
                s.push_str(&self.src[e.start as usize..e.end as usize]);
            }
        }
        s
    }
    /// Indented debug dump (`Kind@start..end` and token text).
    pub fn debug_dump(&self) -> String {
        fn go(n: Node<'_>, depth: usize, out: &mut String) {
            use std::fmt::Write;
            let sp = n.span();
            if n.is_token() {
                let _ = writeln!(
                    out,
                    "{:indent$}{:?}@{}..{} {:?}",
                    "",
                    n.kind(),
                    sp.start,
                    sp.end,
                    n.text(),
                    indent = depth * 2
                );
            } else {
                let _ = writeln!(
                    out,
                    "{:indent$}{:?}@{}..{}",
                    "",
                    n.kind(),
                    sp.start,
                    sp.end,
                    indent = depth * 2
                );
                for c in n.children() {
                    go(c, depth + 1, out);
                }
            }
        }
        let mut s = String::new();
        go(self.root(), 0, &mut s);
        s
    }
}

/// A cheap `Copy` cursor over a node or a token.
#[derive(Clone, Copy)]
pub struct Node<'t> {
    tree: &'t SyntaxTree,
    idx: u32,
}

impl<'t> Node<'t> {
    fn e(&self) -> &'t Entry {
        &self.tree.entries[self.idx as usize]
    }
    pub fn kind(&self) -> SyntaxKind {
        self.e().kind
    }
    pub fn is_token(&self) -> bool {
        self.e().kind.is_token()
    }
    pub fn span(&self) -> Span {
        Span::new(self.e().start, self.e().end)
    }
    pub fn text(&self) -> &'t str {
        &self.tree.src[self.e().start as usize..self.e().end as usize]
    }
    pub fn parent(&self) -> Option<Node<'t>> {
        let p = self.e().parent;
        (p != NONE).then_some(Node {
            tree: self.tree,
            idx: p,
        })
    }
    /// Children (nodes and tokens, trivia included), in order.
    pub fn children(&self) -> Children<'t> {
        let e = self.e();
        Children {
            tree: self.tree,
            at: if e.kind.is_token() {
                e.next
            } else {
                self.idx + 1
            },
            end: e.next,
        }
    }
    /// Child **nodes** only.
    pub fn child_nodes(&self) -> impl Iterator<Item = Node<'t>> + 't {
        self.children().filter(|c| !c.is_token())
    }
    /// Non-trivia child tokens.
    pub fn child_tokens(&self) -> impl Iterator<Item = Node<'t>> + 't {
        self.children()
            .filter(|c| c.is_token() && !c.kind().is_trivia())
    }
    pub fn child_token(&self, kind: SyntaxKind) -> Option<Node<'t>> {
        self.children().find(|c| c.kind() == kind)
    }
    pub fn child_node(&self, kind: SyntaxKind) -> Option<Node<'t>> {
        self.children().find(|c| c.kind() == kind)
    }
    pub fn next_sibling(&self) -> Option<Node<'t>> {
        let p = self.parent()?;
        let n = self.e().next;
        (n < p.e().next).then_some(Node {
            tree: self.tree,
            idx: n,
        })
    }
}

pub struct Children<'t> {
    tree: &'t SyntaxTree,
    at: u32,
    end: u32,
}

impl<'t> Iterator for Children<'t> {
    type Item = Node<'t>;
    fn next(&mut self) -> Option<Node<'t>> {
        if self.at >= self.end {
            return None;
        }
        let n = Node {
            tree: self.tree,
            idx: self.at,
        };
        self.at = self.tree.entries[self.at as usize].next;
        Some(n)
    }
}
