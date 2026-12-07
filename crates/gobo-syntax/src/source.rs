//! The source files of one program laid end to end.
//!
//! A project is several `.gobo` files; the checker and the compiler see one flat list of items
//! whose spans are offsets into the **concatenation** of the files (each followed by a newline).
//! [`SourceMap`] owns that text and says which file an offset belongs to, so a diagnostic, a
//! backtrace line or a breakpoint can name `file:line:col`. A single source is a map of one file
//! and offsets are then plain offsets into it.
use crate::{Diagnostic, Span};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceFile {
    /// The path as the user gave it (what messages print).
    pub path: String,
    /// The module the file defines: `""` for a lone script, `bullets`, `enemies::formation`.
    pub module: String,
    /// Offset of the file's first byte in the concatenation.
    pub start: u32,
    /// Length in bytes (the newline after it is not counted).
    pub len: u32,
}

impl SourceFile {
    pub fn end(&self) -> u32 {
        self.start + self.len
    }
}

#[derive(Clone, Debug, Default)]
pub struct SourceMap {
    text: String,
    files: Vec<SourceFile>,
}

impl SourceMap {
    /// A map of one file (offsets are the file's own).
    pub fn single(path: &str, src: &str) -> SourceMap {
        let mut m = SourceMap::default();
        m.push(path, "", src);
        m.text.pop();
        m
    }

    /// Append a file; returns its index. Each file is followed by a newline.
    pub fn push(&mut self, path: &str, module: &str, src: &str) -> usize {
        let start = self.text.len() as u32;
        self.text.push_str(src);
        self.text.push('\n');
        self.files.push(SourceFile {
            path: path.to_string(),
            module: module.to_string(),
            start,
            len: src.len() as u32,
        });
        self.files.len() - 1
    }

    /// The concatenated text (what spans index).
    pub fn text(&self) -> &str {
        &self.text
    }
    pub fn files(&self) -> &[SourceFile] {
        &self.files
    }
    pub fn is_single(&self) -> bool {
        self.files.len() <= 1
    }
    /// The text of file `i` alone.
    pub fn file_text(&self, i: usize) -> &str {
        let f = &self.files[i];
        &self.text[f.start as usize..f.end() as usize]
    }

    /// The file an offset falls in (the last one for an offset past the end, such as generated
    /// code), and the offset inside it.
    pub fn locate(&self, offset: u32) -> (usize, u32) {
        if self.files.is_empty() {
            return (0, offset);
        }
        let i = self
            .files
            .partition_point(|f| f.start <= offset)
            .saturating_sub(1);
        let f = &self.files[i];
        (i, offset.saturating_sub(f.start).min(f.len))
    }

    /// Does `span` lie inside file `i`?
    pub fn in_file(&self, i: usize, span: Span) -> bool {
        let f = &self.files[i];
        span.start >= f.start && span.start <= f.end()
    }

    /// `(file path, line, column)` of an offset, lines and columns 1-based.
    pub fn line_col(&self, offset: u32) -> (&str, usize, usize) {
        if self.files.is_empty() {
            return ("", 1, 1);
        }
        let (i, local) = self.locate(offset);
        let (l, c) = crate::diag::line_col(self.file_text(i), local);
        (self.files[i].path.as_str(), l, c)
    }

    /// The span relative to its file.
    pub fn local(&self, span: Span) -> (usize, Span) {
        let (i, s) = self.locate(span.start);
        let f = &self.files[i.min(self.files.len().saturating_sub(1))];
        let e = span.end.saturating_sub(f.start).min(f.len).max(s);
        (i, Span::new(s, e))
    }

    /// Render a diagnostic against the file it is in; its labels may be in other files.
    pub fn render(&self, d: &Diagnostic) -> String {
        if self.files.is_empty() {
            return d.render("", "");
        }
        let (i, span) = self.local(d.span);
        let mut local = d.clone();
        local.span = span;
        local.labels.retain(|l| self.locate(l.span.start).0 == i);
        for l in &mut local.labels {
            l.span = self.local(l.span).1;
        }
        let mut out = local.render(&self.files[i].path, self.file_text(i));
        for l in &d.labels {
            let (j, s) = self.local(l.span);
            if j != i {
                let (line, col) = crate::diag::line_col(self.file_text(j), s.start);
                out.push_str(&format!(
                    "   = note: {} ({}:{line}:{col})\n",
                    l.message, self.files[j].path
                ));
            }
        }
        out
    }

    /// Render every diagnostic.
    pub fn render_all(&self, diags: &[Diagnostic]) -> String {
        diags
            .iter()
            .map(|d| self.render(d))
            .collect::<Vec<_>>()
            .join("\n")
    }
}
