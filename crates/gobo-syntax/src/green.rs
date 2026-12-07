//! A hand-rolled **flat lossless tree**: one preorder `Vec<Entry>` of **12-byte** entries (nodes
//! and tokens): the start offset, the index of the first entry after the subtree, and the parent
//! index packed with the kind. Token text is not stored (it is sliced from the source the tree
//! owns) and neither is the end offset: tokens tile the source, so the end of an entry is the
//! start of the entry after its subtree (or the end of the source). Cursors ([`Node`]) are `Copy`
//! and cost two words. The builder is told the exact number of entries up front
//! ([`TreeSink::reserve`]) so nothing is over-allocated.
//!
//! Trade-off against `rowan` (measured in `docs/language-spikes.md`): smaller and faster to
//! build, O(1) parent and sibling moves, no refcounts; but it is **not persistent** (no
//! structural sharing between versions, no cheap edit): an edit means re-parse, which is the
//! plan anyway (formatter and Details write-back edit the *text* and re-parse).

use crate::parser::TreeSink;
use crate::{Span, SyntaxKind};

const NONE: u32 = u32::MAX;
/// The parent field is 24 bits: a tree has at most this many entries.
pub const MAX_ENTRIES: usize = (1 << 24) - 2;
const NO_PARENT: u32 = 0xff_ffff;

#[derive(Clone, Copy, Debug)]
struct Entry {
    start: u32,
    /// Index of the first entry after this subtree (`idx + 1` for a token).
    next: u32,
    /// `parent << 8 | kind`; `parent == NO_PARENT` for the root.
    meta: u32,
}

impl Entry {
    fn new(start: u32, next: u32, parent: u32, kind: SyntaxKind) -> Entry {
        let parent = if parent == NONE { NO_PARENT } else { parent };
        Entry {
            start,
            next,
            meta: parent << 8 | kind as u32,
        }
    }
    fn kind(&self) -> SyntaxKind {
        SyntaxKind::from_u16((self.meta & 0xff) as u16)
    }
    fn parent(&self) -> u32 {
        match self.meta >> 8 {
            NO_PARENT => NONE,
            p => p,
        }
    }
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
            entries: Vec::new(),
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
    fn reserve(&mut self, entries: usize) {
        self.entries.reserve_exact(entries.min(MAX_ENTRIES));
    }
    fn start_node(&mut self, kind: SyntaxKind) {
        let idx = self.entries.len() as u32;
        let parent = self.open.last().copied().unwrap_or(NONE);
        self.entries
            .push(Entry::new(self.offset, NONE, parent, kind));
        self.open.push(idx);
    }
    fn token(&mut self, kind: SyntaxKind, text: &str) {
        let idx = self.entries.len() as u32;
        let parent = self.open.last().copied().unwrap_or(NONE);
        self.entries
            .push(Entry::new(self.offset, idx + 1, parent, kind));
        self.offset += text.len() as u32;
    }
    fn finish_node(&mut self) {
        let idx = self.open.pop().expect("finish without start");
        self.entries[idx as usize].next = self.entries.len() as u32;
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
            let n = Node {
                tree: self,
                idx: j as u32,
            };
            let sp = n.span();
            (n.kind().is_token() && sp.start <= offset && offset < sp.end).then_some(n)
        })
    }
    /// `StrBegin` tokens minus `StrEnd` tokens among the entries before `upto`: zero when no
    /// string interpolation is open there, so the lexer starts clean at that point.
    pub(crate) fn open_strings_before(&self, upto: usize) -> i64 {
        self.entries[..upto.min(self.entries.len())]
            .iter()
            .map(|e| match e.kind() {
                SyntaxKind::StrBegin => 1,
                SyntaxKind::StrEnd => -1,
                _ => 0,
            })
            .sum()
    }

    /// Whether the subtree at `idx` of this tree has exactly the shape of the one at `other_idx`
    /// of `other`: the same kinds, the same nesting and the same token lengths.
    pub(crate) fn same_subtree(&self, idx: usize, other: &SyntaxTree, other_idx: usize) -> bool {
        let (a, b) = (&self.entries[idx], &other.entries[other_idx]);
        let (la, lb) = (a.next as usize - idx, b.next as usize - other_idx);
        if la != lb || a.kind() != b.kind() {
            return false;
        }
        (0..la).all(|j| {
            let (x, y) = (&self.entries[idx + j], &other.entries[other_idx + j]);
            let rel = |e: &Entry, base: &Entry, at: usize| {
                (
                    e.kind(),
                    e.start - base.start,
                    e.next as usize - at,
                    if j == 0 {
                        0
                    } else {
                        e.parent() as usize - at + j
                    },
                )
            };
            rel(x, a, idx) == rel(y, b, other_idx)
        })
    }

    /// A new tree for `new_src` that keeps this tree's entries outside `old` (a range of entry
    /// indices of the root's children) and takes `new` (entry indices of `mini`, a tree built from
    /// the text that starts at byte `base` of `new_src`) in their place. Entries after the range
    /// are moved by `byte_delta` bytes and by the difference in entry count.
    /// The caller guarantees that both ranges are whole root children.
    pub(crate) fn spliced(
        &self,
        new_src: &str,
        old: (usize, usize),
        mini: &SyntaxTree,
        new: (usize, usize),
        base: u32,
        byte_delta: i64,
    ) -> SyntaxTree {
        let (i0, i1) = old;
        let (c0, c1) = new;
        let entry_delta = (c1 - c0) as i64 - (i1 - i0) as i64;
        let mut entries = Vec::with_capacity((self.entries.len() as i64 + entry_delta) as usize);
        entries.extend_from_slice(&self.entries[..i0]);
        for e in &mini.entries[c0..c1] {
            let p = e.parent();
            let parent = if p == 0 { 0 } else { p - c0 as u32 + i0 as u32 };
            entries.push(Entry::new(
                e.start + base,
                e.next - c0 as u32 + i0 as u32,
                parent,
                e.kind(),
            ));
        }
        for e in &self.entries[i1..] {
            let p = e.parent();
            let parent = if p == 0 {
                0
            } else {
                (p as i64 + entry_delta) as u32
            };
            entries.push(Entry::new(
                (e.start as i64 + byte_delta) as u32,
                (e.next as i64 + entry_delta) as u32,
                parent,
                e.kind(),
            ));
        }
        // the root covers everything
        let len = entries.len() as u32;
        if let Some(r) = entries.first_mut() {
            r.next = len;
        }
        SyntaxTree {
            src: new_src.into(),
            entries,
        }
    }

    /// End offset of entry `idx`: the start of the entry after its subtree.
    fn end_of(&self, idx: usize) -> u32 {
        let e = &self.entries[idx];
        let after = if e.kind().is_token() {
            idx + 1
        } else {
            e.next as usize
        };
        self.entries
            .get(after)
            .map_or(self.src.len() as u32, |n| n.start)
    }
    /// Reconstruct the text by concatenating all tokens: used to assert losslessness.
    pub fn text_from_tokens(&self) -> String {
        let mut s = String::with_capacity(self.src.len());
        for (i, e) in self.entries.iter().enumerate() {
            if e.kind().is_token() {
                s.push_str(&self.src[e.start as usize..self.end_of(i) as usize]);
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
        self.e().kind()
    }
    /// The entry index of this node in the tree's preorder array (stable until the next edit).
    pub fn index(&self) -> usize {
        self.idx as usize
    }
    pub fn is_token(&self) -> bool {
        self.kind().is_token()
    }
    pub fn span(&self) -> Span {
        Span::new(self.e().start, self.tree.end_of(self.idx as usize))
    }
    pub fn text(&self) -> &'t str {
        let sp = self.span();
        &self.tree.src[sp.start as usize..sp.end as usize]
    }
    /// The span without leading and trailing trivia (the tree puts whitespace and comments
    /// inside the node that is open when they are flushed).
    pub fn content_span(&self) -> Span {
        let after = if self.is_token() {
            self.idx as usize + 1
        } else {
            self.e().next as usize
        };
        let t = self.tree;
        let tok = |i: usize| {
            let e = &t.entries[i];
            (e.kind().is_token() && !e.kind().is_trivia()).then_some(i)
        };
        let first = (self.idx as usize..after).find_map(tok);
        let last = (self.idx as usize..after).rev().find_map(tok);
        match (first, last) {
            (Some(f), Some(l)) => Span::new(t.entries[f].start, t.end_of(l)),
            _ => {
                let s = self.e().start;
                Span::new(s, s)
            }
        }
    }
    /// The source text the tree was built from.
    pub fn tree_source(&self) -> &'t str {
        &self.tree.src
    }
    pub fn parent(&self) -> Option<Node<'t>> {
        let p = self.e().parent();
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
            at: if e.kind().is_token() {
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
