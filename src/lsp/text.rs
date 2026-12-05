//! Positions (ADR 0078 D2). Helix counts a line from 1 and a column in Unicode scalar values
//! from 1 (a tab is one column); LSP counts both from 0 and a column in UTF-16 code units. Both
//! end a line at `\n`, `\r\n` or a lone `\r`. This is the one place the two are converted:
//! nothing else in the server does arithmetic on a column.

/// An LSP position: a 0-based line and a 0-based UTF-16 offset in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
pub struct Pos {
    pub line: u32,
    pub character: u32,
}

/// A document's lines, for converting between byte offsets, Helix positions and LSP positions.
pub struct LineIndex {
    /// The byte offset each line starts at; `starts[0]` is 0.
    starts: Vec<usize>,
    /// The byte offset each line's text ends at (before its line ending).
    ends: Vec<usize>,
    /// Whether the text is all ASCII, when every column is a byte and the arithmetic is direct.
    ascii: bool,
}

impl LineIndex {
    pub fn new(text: &str) -> LineIndex {
        let b = text.as_bytes();
        let (mut starts, mut ends) = (vec![0], Vec::new());
        let mut i = 0;
        while i < b.len() {
            match b[i] {
                b'\n' => {
                    ends.push(i);
                    starts.push(i + 1);
                }
                b'\r' => {
                    ends.push(i);
                    if i + 1 < b.len() && b[i + 1] == b'\n' {
                        i += 1;
                    }
                    starts.push(i + 1);
                }
                _ => {}
            }
            i += 1;
        }
        ends.push(b.len());
        LineIndex { starts, ends, ascii: text.is_ascii() }
    }

    /// How many lines the text has (a final line ending starts one more, empty, line).
    pub fn lines(&self) -> usize {
        self.starts.len()
    }

    /// The text of 0-based line `line`, without its ending.
    pub fn line_text<'a>(&self, text: &'a str, line: usize) -> &'a str {
        match (self.starts.get(line), self.ends.get(line)) {
            (Some(&s), Some(&e)) => &text[s..e],
            _ => "",
        }
    }

    /// The byte offset of an LSP position, clamped into its line (a column past the end is the
    /// end; a position inside a surrogate pair is the character's start).
    pub fn offset(&self, text: &str, p: Pos) -> usize {
        let line = p.line as usize;
        if line >= self.starts.len() {
            return text.len();
        }
        let (s, e) = (self.starts[line], self.ends[line]);
        if self.ascii {
            return (s + p.character as usize).min(e);
        }
        let mut units = 0u32;
        for (i, c) in text[s..e].char_indices() {
            let w = c.len_utf16() as u32;
            if units + w > p.character {
                return s + i;
            }
            units += w;
        }
        e
    }

    /// The LSP position of a byte offset (which must fall on a character boundary).
    pub fn pos(&self, text: &str, offset: usize) -> Pos {
        let offset = offset.min(text.len());
        let line = match self.starts.binary_search(&offset) {
            Ok(l) => l,
            Err(l) => l - 1,
        };
        let s = self.starts[line];
        let upto = offset.min(self.ends[line]);
        let character = if self.ascii { upto - s } else { text[s..upto].chars().map(char::len_utf16).sum() };
        Pos { line: line as u32, character: character as u32 }
    }

    /// The byte offset of a Helix position: 1-based `line`, 1-based `col` in characters.
    pub fn offset_of_helix(&self, text: &str, line: usize, col: usize) -> usize {
        let Some(l) = line.checked_sub(1).filter(|l| *l < self.starts.len()) else { return text.len() };
        let (s, e) = (self.starts[l], self.ends[l]);
        let skip = col.saturating_sub(1);
        if self.ascii {
            return (s + skip).min(e);
        }
        text[s..e].char_indices().nth(skip).map(|(i, _)| s + i).unwrap_or(e)
    }

    /// The LSP position of a Helix position.
    pub fn pos_of_helix(&self, text: &str, line: usize, col: usize) -> Pos {
        self.pos(text, self.offset_of_helix(text, line, col))
    }

    /// The Helix position (1-based line, 1-based character column) of a byte offset.
    pub fn helix_of_offset(&self, text: &str, offset: usize) -> (usize, usize) {
        let offset = offset.min(text.len());
        let line = match self.starts.binary_search(&offset) {
            Ok(l) => l,
            Err(l) => l - 1,
        };
        let s = self.starts[line];
        let upto = offset.min(self.ends[line]);
        let col = if self.ascii { upto - s } else { text[s..upto].chars().count() };
        (line + 1, col + 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(text: &str) {
        let ix = LineIndex::new(text);
        for (off, _) in text.char_indices().chain(std::iter::once((text.len(), ' '))) {
            let p = ix.pos(text, off);
            // A position inside a line ending maps to the end of its line, not back to itself.
            let back = ix.offset(text, p);
            if !matches!(text.as_bytes().get(off), Some(b'\r' | b'\n')) {
                assert_eq!(back, off, "{text:?} at {off}: {p:?}");
            }
            let (l, c) = ix.helix_of_offset(text, off);
            assert_eq!(ix.pos_of_helix(text, l, c), p, "{text:?} at {off}");
        }
    }

    #[test]
    fn ascii_lines_and_columns() {
        let t = "x = 1\nfn f(a) = a\n";
        let ix = LineIndex::new(t);
        assert_eq!(ix.lines(), 3);
        assert_eq!(ix.pos(t, 7), Pos { line: 1, character: 1 });
        assert_eq!(ix.pos_of_helix(t, 2, 4), Pos { line: 1, character: 3 });
        assert_eq!(ix.offset(t, Pos { line: 1, character: 99 }), 17);
        assert_eq!(ix.line_text(t, 1), "fn f(a) = a");
        round_trip(t);
    }

    /// A tab is one column to the lexer and one UTF-16 unit to LSP: the same number.
    #[test]
    fn tabs_are_one_column() {
        let t = "\tx = 1\n\t\ty";
        let ix = LineIndex::new(t);
        assert_eq!(ix.pos_of_helix(t, 1, 2), Pos { line: 0, character: 1 });
        assert_eq!(ix.pos_of_helix(t, 2, 3), Pos { line: 1, character: 2 });
        let toks = crate::lexer::lex(t).unwrap();
        assert_eq!((toks[0].line, toks[0].col), (1, 2));
        round_trip(t);
    }

    /// `\r\n` and a lone `\r` both end a line, as they do for the lexer and for LSP.
    #[test]
    fn crlf_and_lone_cr() {
        let t = "a = 1\r\nb = 2\rc = 3\n";
        let ix = LineIndex::new(t);
        assert_eq!(ix.lines(), 4);
        assert_eq!(ix.line_text(t, 0), "a = 1");
        assert_eq!(ix.line_text(t, 1), "b = 2");
        assert_eq!(ix.line_text(t, 2), "c = 3");
        assert_eq!(ix.pos_of_helix(t, 3, 1), Pos { line: 2, character: 0 });
        assert_eq!(ix.offset(t, Pos { line: 2, character: 0 }), 13);
        // The lexer agrees about which line `c` is on.
        let toks = crate::lexer::lex(t).unwrap();
        let c = toks.iter().find(|k| matches!(&k.tok, crate::token::Tok::Ident(n) if n == "c")).unwrap();
        assert_eq!((c.line, c.col), (3, 1));
        // A column past the end of a CRLF line stops before the `\r`.
        assert_eq!(ix.offset(t, Pos { line: 0, character: 40 }), 5);
        round_trip(t);
    }

    /// An emoji outside the Basic Multilingual Plane is one column to Helix and two UTF-16
    /// units to LSP; a name after it is where both say it is.
    #[test]
    fn emoji_are_two_utf16_units() {
        let t = "s = \"🧬🧬\" + x\n";
        let ix = LineIndex::new(t);
        let toks = crate::lexer::lex(t).unwrap();
        let x = toks.iter().find(|k| matches!(&k.tok, crate::token::Tok::Ident(n) if n == "x")).unwrap();
        assert_eq!((x.line, x.col), (1, 12));
        assert_eq!(ix.pos_of_helix(t, x.line, x.col), Pos { line: 0, character: 13 });
        assert_eq!(ix.offset(t, Pos { line: 0, character: 13 }), x.start);
        // A position between the two halves of a surrogate pair is the emoji's start.
        assert_eq!(ix.offset(t, Pos { line: 0, character: 6 }), 5);
        round_trip(t);
    }

    /// A combining mark is its own scalar value: one column each, one UTF-16 unit each.
    #[test]
    fn combining_marks_and_two_byte_characters() {
        let t = "é = \"e\u{301}\"\nñ";
        let ix = LineIndex::new(t);
        assert_eq!(ix.pos_of_helix(t, 1, 9), Pos { line: 0, character: 8 });
        assert_eq!(ix.helix_of_offset(t, t.len()), (2, 2));
        round_trip(t);
    }

    #[test]
    fn empty_and_trailing() {
        round_trip("");
        round_trip("\n\n");
        round_trip("x");
        let ix = LineIndex::new("");
        assert_eq!(ix.pos("", 0), Pos { line: 0, character: 0 });
        assert_eq!(ix.offset("", Pos { line: 5, character: 5 }), 0);
    }
}
