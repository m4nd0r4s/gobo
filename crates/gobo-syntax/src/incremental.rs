//! Incremental re-parse over the lossless tree.
//!
//! An edit changes one contiguous range of the text. The root's children are the file's items
//! (and the trivia between them); an edit almost always lies inside one of them. [`reparse`]
//! finds the root children the edit touches, adds **one unchanged item on each side as
//! context**, parses just that text, checks that the parser *resynchronised* (the context items
//! came out as the same nodes with the same text), and splices the new entries into the old
//! array: the entries after the edit only move by two integers. Lowering is redone on the whole
//! tree (it is a small fraction of the parse), and so are the checker's passes in
//! `gobo-core`. Anything unusual (a stray `{` that swallows the next item, an unterminated
//! string, a diagnostic sitting exactly on a boundary, a file with no items) falls back to a
//! full parse, so the result is **always identical to `parse_module`**: the fuzz test
//! `incremental_matches_full_parse` checks the tree dump and the diagnostics on every edit.
use crate::green::{GreenBuilder, SyntaxTree};
use crate::{Diagnostic, MAX_SOURCE_LEN, Parsed, Span, parser};

/// What a [`reparse`] did, for the tests and the editor's status line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReparseInfo {
    /// The tree was patched (false: parsed from scratch).
    pub incremental: bool,
    /// Bytes of text that were parsed again.
    pub reparsed_bytes: usize,
    /// Why a full parse was needed, if it was.
    pub why_full: &'static str,
}

fn full(src: &str, interface: bool, why: &'static str) -> (Parsed, ReparseInfo) {
    let p = if interface {
        crate::parse_interface(src)
    } else {
        crate::parse_module(src)
    };
    (
        p,
        ReparseInfo {
            incremental: false,
            reparsed_bytes: src.len(),
            why_full: why,
        },
    )
}

struct Kid {
    idx: usize,
    span: Span,
    /// End of the code, without the trailing trivia.
    content_end: u32,
    anchor: bool,
    kind: crate::SyntaxKind,
}

/// Re-parse `new_src`, reusing `old` (the parse of the previous text) where it can.
pub fn reparse(old: &Parsed, new_src: &str, interface: bool) -> (Parsed, ReparseInfo) {
    let old_src = old.tree.source();
    if new_src.len() > MAX_SOURCE_LEN || old_src.len() > MAX_SOURCE_LEN {
        return full(new_src, interface, "too large");
    }
    if old_src == new_src {
        return full(new_src, interface, "unchanged");
    }
    // the edit: the text between the common prefix and the common suffix
    let (ob, nb) = (old_src.as_bytes(), new_src.as_bytes());
    let mut p = ob.iter().zip(nb).take_while(|(a, b)| a == b).count();
    let max_suffix = ob.len().min(nb.len()) - p;
    let mut s = ob
        .iter()
        .rev()
        .zip(nb.iter().rev())
        .take(max_suffix)
        .take_while(|(a, b)| a == b)
        .count();
    // keep the edit on character boundaries of both texts
    while p > 0 && !(old_src.is_char_boundary(p) && new_src.is_char_boundary(p)) {
        p -= 1;
    }
    while s > 0
        && !(old_src.is_char_boundary(ob.len() - s) && new_src.is_char_boundary(nb.len() - s))
    {
        s -= 1;
    }
    let (edit_lo, edit_hi_old) = (p as u32, (ob.len() - s) as u32);
    let delta = nb.len() as i64 - ob.len() as i64;

    let kids: Vec<Kid> = old
        .tree
        .root()
        .children()
        .map(|c| Kid {
            idx: c.index(),
            span: c.span(),
            content_end: c.content_span().end,
            anchor: !c.kind().is_trivia(),
            kind: c.kind(),
        })
        .collect();
    if !kids.iter().any(|k| k.anchor) {
        return full(new_src, interface, "no items");
    }
    // the children the edit touches (a child that merely touches it counts)
    let Some(lo) = kids
        .iter()
        .position(|k| k.span.end >= edit_lo && k.span.start <= edit_hi_old)
    else {
        return full(new_src, interface, "edit outside the tree");
    };
    let hi = kids
        .iter()
        .rposition(|k| k.span.start <= edit_hi_old && k.span.end >= edit_lo)
        .unwrap_or(lo);
    // A diagnostic of an item names the token that follows it ("found `fn`"), so the item before
    // the edit is parsed again too; the one before that is the context.
    let lo = kids[..lo].iter().rposition(|k| k.anchor).unwrap_or(lo);
    // one anchor of context on each side
    let prev = kids[..lo].iter().rposition(|k| k.anchor);
    let next = kids[hi + 1..]
        .iter()
        .position(|k| k.anchor)
        .map(|i| hi + 1 + i);
    let first_replaced = prev.map_or(0, |i| i + 1);
    let attempt = |next: Option<usize>| -> Result<(Parsed, ReparseInfo), &'static str> {
        let region_start = prev.map_or(0, |i| kids[i].span.start);
        let old_region_end = next.map_or(ob.len() as u32, |i| kids[i].content_end);
        let new_region_end = (old_region_end as i64 + delta) as u32;
        if new_region_end < region_start || (new_region_end as usize) > nb.len() {
            return Err("region");
        }
        let s0 = kids
            .get(first_replaced)
            .map_or(old_src.len() as u32, |k| k.span.start);
        let s1 = next.map_or(old_src.len() as u32, |i| kids[i].span.start);
        // parser diagnostics belong to the item whose parse emitted them (`item_marks`); the
        // lexer's belong to a position, and one sitting on a boundary cannot be assigned
        let on_boundary = |d: &Diagnostic| d.span.start == s0 || d.span.start == s1;
        let old_lexer = &old.parse_diagnostics[..old.lexer_diagnostics];
        let old_parser = &old.parse_diagnostics[old.lexer_diagnostics..];
        let old_anchors = kids.iter().filter(|k| k.anchor).count();
        if old.item_marks.len() != old_anchors || old_lexer.iter().any(on_boundary) {
            return Err("marks");
        }

        // the lexer must start the region in a clean state (no string interpolation left open)
        if old
            .tree
            .open_strings_before(kids.get(first_replaced).map_or(old.tree.len(), |k| k.idx))
            != 0
        {
            return Err("open string");
        }
        // ... and the text after the region must have been lexed from a clean state in the old
        // tree too (an unclosed interpolation can run across item boundaries)
        if let Some(ni) = next {
            let after = kids.get(ni + 1).map_or(old.tree.len(), |k| k.idx);
            if old.tree.open_strings_before(after) != 0 {
                return Err("open string");
            }
        }
        let region = &new_src[region_start as usize..new_region_end as usize];
        let mp = parser::parse_with(region, interface);
        // a string or an interpolation that is still open at the end of the region would read on
        // into the text after it: only a balanced region lexes the same inside the file
        let strings = |k: crate::SyntaxKind| mp.tokens.iter().filter(|t| t.kind == k).count();
        if strings(crate::SyntaxKind::StrBegin) != strings(crate::SyntaxKind::StrEnd)
            || mp.diagnostics.iter().any(|d| d.code == "E0012")
        {
            return Err("open string");
        }
        let mut b = GreenBuilder::new(region);
        mp.build(region, &mut b);
        let mini = b.finish();
        let mkids: Vec<Kid> = mini
            .root()
            .children()
            .map(|c| Kid {
                idx: c.index(),
                span: c.span(),
                content_end: c.content_span().end,
                anchor: !c.kind().is_trivia(),
                kind: c.kind(),
            })
            .collect();
        let m_anchors: Vec<usize> = (0..mkids.len()).filter(|&i| mkids[i].anchor).collect();
        // the context anchors must have come out as the same nodes with the same text
        let same = |o: &Kid, m: &Kid, shift: i64| -> bool {
            o.kind == m.kind
                && old.tree.same_subtree(o.idx, &mini, m.idx)
                && old_src[o.span.start as usize..o.content_end as usize]
                    == region[m.span.start as usize..m.content_end as usize]
                && (o.span.start as i64 + shift) == (m.span.start as i64 + region_start as i64)
        };
        let (m_prev, m_next) = match (prev, next) {
            (Some(_), Some(_)) if m_anchors.len() >= 2 => {
                (Some(m_anchors[0]), Some(*m_anchors.last().unwrap()))
            }
            (Some(_), None) if !m_anchors.is_empty() => (Some(m_anchors[0]), None),
            (None, Some(_)) if !m_anchors.is_empty() => (None, Some(*m_anchors.last().unwrap())),
            (None, None) => (None, None),
            _ => return Err("resync"),
        };
        if let (Some(pi), Some(mi)) = (prev, m_prev)
            && !same(&kids[pi], &mkids[mi], 0)
        {
            return Err("resync");
        }
        // whether an item follows the previous one decides where its trailing comment goes
        if prev.is_some() && next.is_none() {
            let old_follows = kids[first_replaced..].iter().any(|k| k.anchor);
            let new_follows = m_anchors.len() > 1;
            if old_follows != new_follows {
                return Err("trivia");
            }
        }
        if let (Some(ni), Some(mi)) = (next, m_next)
            && !same(&kids[ni], &mkids[mi], delta)
        {
            return Err("resync");
        }
        // the replaced entries: old [i0, i1), new [c0, c1) of the mini tree
        let i0 = kids.get(first_replaced).map_or(old.tree.len(), |k| k.idx);
        let i1 = next.map_or(old.tree.len(), |i| kids[i].idx);
        let c0 = m_prev.map_or(1, |mi| {
            mkids
                .get(mi + 1)
                .map_or(mini.len(), |k| k.idx)
                .min(mini.len())
        });
        let c1 = m_next.map_or(mini.len(), |mi| mkids[mi].idx);
        if c0 > c1 {
            return Err("resync");
        }
        // the diagnostics: the parser's, patched
        let mini_s0 = s0 - region_start; // where the replaced text begins in the region
        let mini_s1 = m_next.map_or(region.len() as u32, |mi| mkids[mi].span.start);
        let (mini_lexer, mini_parser) = mp.diagnostics.split_at(mp.lexer_diags);
        if mini_lexer
            .iter()
            .any(|d| d.span.start == mini_s0 || d.span.start == mini_s1)
            || mp.item_marks.len() != m_anchors.len()
        {
            return Err("marks");
        }
        let shift_diag = |d: &Diagnostic, by: i64| -> Diagnostic {
            let mut d = d.clone();
            let mv = |sp: Span| {
                Span::new(
                    (sp.start as i64 + by) as u32,
                    (sp.end as i64 + by).max(sp.start as i64 + by) as u32,
                )
            };
            d.span = mv(d.span);
            for l in &mut d.labels {
                l.span = mv(l.span);
            }
            d
        };
        // anchor ordinals: the first replaced item and the context item, in the old and mini trees
        let ord = |kid: usize| kids[..kid].iter().filter(|k| k.anchor).count();
        let (fa, na) = (ord(first_replaced), next.map(ord));
        let mfa = usize::from(prev.is_some());
        let mna = m_next.map(|mi| m_anchors.iter().position(|&a| a == mi).unwrap_or(0));
        let mark = |marks: &[usize], i: Option<usize>, len: usize| i.map_or(len, |i| marks[i]);
        // the lexer's, by position
        let mut lexer: Vec<Diagnostic> = Vec::new();
        lexer.extend(old_lexer.iter().filter(|d| d.span.start < s0).cloned());
        lexer.extend(
            mini_lexer
                .iter()
                .filter(|d| d.span.start >= mini_s0 && d.span.start < mini_s1)
                .map(|d| shift_diag(d, region_start as i64)),
        );
        lexer.extend(
            old_lexer
                .iter()
                .filter(|d| d.span.start >= s1)
                .map(|d| shift_diag(d, delta)),
        );
        // the parser's, by the item that emitted them
        let keep_head = mark(
            &old.item_marks,
            Some(fa).filter(|&f| f < old_anchors),
            old_parser.len(),
        );
        let (mini_from, mini_to) = (
            mp.item_marks.get(mfa).copied().unwrap_or(mini_parser.len()),
            mark(&mp.item_marks, mna, mini_parser.len()),
        );
        let tail_from = mark(&old.item_marks, na, old_parser.len());
        let mut parser_diags: Vec<Diagnostic> = Vec::new();
        parser_diags.extend(old_parser[..keep_head].iter().cloned());
        let mid_start = parser_diags.len();
        parser_diags.extend(
            mini_parser[mini_from..mini_to.max(mini_from)]
                .iter()
                .map(|d| shift_diag(d, region_start as i64)),
        );
        let mid_len = parser_diags.len() - mid_start;
        parser_diags.extend(old_parser[tail_from..].iter().map(|d| shift_diag(d, delta)));
        // the item marks of the new tree
        let mut marks: Vec<usize> = old.item_marks[..fa.min(old_anchors)].to_vec();
        let mini_end = na.map_or(m_anchors.len(), |_| mna.unwrap_or(m_anchors.len()));
        marks.extend(
            (mfa..mini_end).map(|i| mid_start + mp.item_marks[i].saturating_sub(mini_from)),
        );
        let tail_anchor = na.unwrap_or(old_anchors);
        marks.extend(
            old.item_marks[tail_anchor..]
                .iter()
                .map(|m| mid_start + mid_len + m.saturating_sub(tail_from)),
        );
        let lexer_count = lexer.len();
        let mut diags = lexer;
        diags.extend(parser_diags);
        let tree = old
            .tree
            .spliced(new_src, (i0, i1), &mini, (c0, c1), region_start, delta);
        let parsed = crate::finish(tree, diags, lexer_count, marks, interface);
        Ok((
            parsed,
            ReparseInfo {
                incremental: true,
                reparsed_bytes: region.len(),
                why_full: "",
            },
        ))
    };
    // the context after the edit first; if the parser did not resynchronise on it (an unclosed
    // `{` swallowed the next items), everything after the edit is parsed again, the prefix is kept
    match attempt(next) {
        Ok(r) => r,
        Err(_) if next.is_some() => match attempt(None) {
            Ok(r) => r,
            Err(why) => full(new_src, interface, why),
        },
        Err(why) => full(new_src, interface, why),
    }
}

#[doc(hidden)]
pub fn tree_matches(a: &SyntaxTree, b: &SyntaxTree) -> bool {
    a.debug_dump() == b.debug_dump()
}
