//! Byte offsets, lines and the protocol's positions (UTF-16 code units by default, UTF-8 bytes
//! when the client offers them).
use gobo_syntax::Span;

/// A position as the protocol counts it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Pos {
    pub line: u32,
    pub character: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Encoding {
    #[default]
    Utf16,
    Utf8,
}

/// Line starts of a text, to turn offsets into positions and back in O(log n).
pub struct LineIndex {
    starts: Vec<u32>,
    enc: Encoding,
}

impl LineIndex {
    pub fn new(text: &str, enc: Encoding) -> LineIndex {
        let mut starts = vec![0u32];
        for (i, b) in text.bytes().enumerate() {
            if b == b'\n' {
                starts.push(i as u32 + 1);
            }
        }
        LineIndex { starts, enc }
    }

    pub fn line_count(&self) -> usize {
        self.starts.len()
    }

    pub fn line_start(&self, line: u32) -> u32 {
        self.starts
            .get(line as usize)
            .copied()
            .unwrap_or(*self.starts.last().unwrap())
    }

    /// The offset where `line` ends, newline included: the start of the next line, or the end of
    /// the text for the last one.
    pub fn line_end(&self, line: u32, text_len: usize) -> u32 {
        self.starts
            .get(line as usize + 1)
            .copied()
            .unwrap_or(text_len as u32)
    }

    /// The line (0-based) that holds `offset`.
    pub fn line_of(&self, offset: u32) -> u32 {
        self.starts.partition_point(|&s| s <= offset) as u32 - 1
    }

    pub fn pos(&self, text: &str, offset: u32) -> Pos {
        let offset = (offset as usize).min(text.len());
        let mut o = offset;
        while !text.is_char_boundary(o) {
            o -= 1;
        }
        let line = self.line_of(o as u32);
        let start = self.starts[line as usize] as usize;
        let seg = &text[start..o];
        let character = match self.enc {
            Encoding::Utf8 => seg.len(),
            Encoding::Utf16 => seg.chars().map(char::len_utf16).sum(),
        } as u32;
        Pos { line, character }
    }

    /// The byte offset of a position; a position past the end of its line is the end of the
    /// line, a line past the end of the text is the end of the text.
    pub fn offset(&self, text: &str, p: Pos) -> u32 {
        if p.line as usize >= self.starts.len() {
            return text.len() as u32;
        }
        let start = self.starts[p.line as usize] as usize;
        let end = self
            .starts
            .get(p.line as usize + 1)
            .map_or(text.len(), |&e| e as usize);
        let line = &text[start..end];
        let mut units = 0u32;
        for (i, c) in line.char_indices() {
            if units >= p.character {
                return (start + i) as u32;
            }
            units += match self.enc {
                Encoding::Utf8 => c.len_utf8(),
                Encoding::Utf16 => c.len_utf16(),
            } as u32;
        }
        // past the end of the line: before the newline
        let trimmed = line.trim_end_matches(['\n', '\r']).len();
        (start + trimmed) as u32
    }

    pub fn range(&self, text: &str, s: Span) -> (Pos, Pos) {
        (self.pos(text, s.start), self.pos(text, s.end))
    }
}
