use crate::Span;
use std::fmt::Write;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Clone, Debug)]
pub struct Label {
    pub span: Span,
    pub message: String,
}

/// A machine-applicable fix: the editor's "quick fix" and the CLI's `help:` line share it.
/// Edits are `(range, replacement)` pairs against the text the diagnostic was produced from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fix {
    pub title: String,
    pub edits: Vec<(Span, String)>,
}

/// A compiler message with a stable code, a primary span, secondary labels and an optional help.
/// `labels` are the *related* locations (the call chain of `E0230`, where a type was expected);
/// `fixes` are the documented fix-its.
#[derive(Clone, Debug)]
pub struct Diagnostic {
    pub code: &'static str,
    pub severity: Severity,
    pub message: String,
    pub span: Span,
    pub labels: Vec<Label>,
    pub help: Option<String>,
    pub fixes: Vec<Fix>,
}

impl Diagnostic {
    pub fn error(code: &'static str, message: impl Into<String>, span: Span) -> Diagnostic {
        Diagnostic {
            code,
            severity: Severity::Error,
            message: message.into(),
            span,
            labels: Vec::new(),
            help: None,
            fixes: Vec::new(),
        }
    }
    /// Attach a fix-it: replace each span by its text.
    pub fn with_fix(mut self, title: impl Into<String>, edits: Vec<(Span, String)>) -> Diagnostic {
        self.fixes.push(Fix {
            title: title.into(),
            edits,
        });
        self
    }
    /// Attach the fix-it "change the highlighted name to `replacement`".
    pub fn with_rename_fix(self, replacement: &str) -> Diagnostic {
        let span = self.span;
        self.with_fix(
            format!("Change to `{replacement}`"),
            vec![(span, replacement.to_string())],
        )
    }
    pub fn with_label(mut self, span: Span, message: impl Into<String>) -> Diagnostic {
        self.labels.push(Label {
            span,
            message: message.into(),
        });
        self
    }
    pub fn with_help(mut self, help: impl Into<String>) -> Diagnostic {
        self.help = Some(help.into());
        self
    }

    /// Move every span of the diagnostic (and its labels and fixes) `by` bytes on.
    pub fn shift(&mut self, by: u32) {
        let mv = |s: &mut Span| {
            s.start += by;
            s.end += by;
        };
        mv(&mut self.span);
        for l in &mut self.labels {
            mv(&mut l.span);
        }
        for f in &mut self.fixes {
            for (s, _) in &mut f.edits {
                mv(s);
            }
        }
    }

    /// Render in a rustc-like format with the source line and a caret underline.
    pub fn render(&self, file: &str, src: &str) -> String {
        let mut out = String::new();
        let sev = match self.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
        };
        let (line, col) = line_col(src, self.span.start);
        let gutter = line.to_string().len().max(2);
        let _ = writeln!(out, "{sev}[{}]: {}", self.code, self.message);
        let _ = writeln!(out, "{:>gutter$}--> {file}:{line}:{col}", "");
        let _ = writeln!(out, "{:>gutter$} |", "");
        snippet(&mut out, src, self.span, None, gutter, '^');
        for l in &self.labels {
            snippet(&mut out, src, l.span, Some(&l.message), gutter, '-');
        }
        if let Some(h) = &self.help {
            let _ = writeln!(out, "{:>gutter$} = help: {h}", "");
        }
        out
    }
}

fn snippet(out: &mut String, src: &str, span: Span, msg: Option<&str>, gutter: usize, ch: char) {
    let (line_no, col) = line_col(src, span.start);
    let line_start = src[..span.start as usize].rfind('\n').map_or(0, |i| i + 1);
    let line_end = src[span.start as usize..]
        .find('\n')
        .map_or(src.len(), |i| span.start as usize + i);
    let text = &src[line_start..line_end];
    let width = (span.end.min(line_end as u32).saturating_sub(span.start)).max(1) as usize;
    let _ = writeln!(out, "{line_no:>gutter$} | {text}");
    let _ = write!(out, "{:>gutter$} | {}", "", " ".repeat(col - 1));
    let _ = write!(out, "{}", ch.to_string().repeat(width));
    if let Some(m) = msg {
        let _ = write!(out, " {m}");
    }
    let _ = writeln!(out);
}

/// 1-based line and column (in characters) of a byte offset.
pub fn line_col(src: &str, offset: u32) -> (usize, usize) {
    let offset = (offset as usize).min(src.len());
    let before = &src[..offset];
    let line = before.bytes().filter(|&b| b == b'\n').count() + 1;
    let line_start = before.rfind('\n').map_or(0, |i| i + 1);
    let col = src[line_start..offset].chars().count() + 1;
    (line, col)
}
