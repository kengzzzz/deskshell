//! A diff cut into rows of one height, so a list of any length draws only what is visible.

use std::fmt;

use crate::aur::review::{FileChange, Part, Row, parts};

pub const TAB: usize = 4;
/// The counts stand at the right end of a file's first row.
const COUNTS: usize = 24;
const FEWEST: usize = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum At {
    Header,
    Row(u32),
    Opened { row: u32, line: u32 },
}

/// One row on the screen: a part of a line, by its bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Line {
    pub file: u32,
    pub at: At,
    pub from: u32,
    pub to: u32,
}

#[derive(Clone, Default)]
pub struct Document {
    columns: usize,
    version: u64,
    lines: Vec<Line>,
    starts: Vec<usize>,
    opened: Vec<(u32, u32)>,
}

impl fmt::Debug for Document {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Document")
            .field("columns", &self.columns)
            .field("lines", &self.lines.len())
            .field("files", &self.starts.len())
            .finish()
    }
}

impl Document {
    pub fn new(changes: &[FileChange], columns: usize) -> Self {
        let mut document = Self { columns: columns.max(FEWEST), ..Self::default() };
        document.cut(changes);
        document
    }

    pub fn columns(&self) -> usize {
        self.columns
    }

    /// Changes with every new cut.
    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn lines(&self) -> &[Line] {
        &self.lines
    }

    pub fn start_of(&self, file: usize) -> Option<usize> {
        self.starts.get(file).copied()
    }

    /// The last row of each file, in order.
    pub fn ends(&self) -> impl Iterator<Item = usize> {
        (1..=self.starts.len()).map(|next| {
            self.starts
                .get(next)
                .map_or(self.lines.len(), |start| *start)
                - 1
        })
    }

    pub fn set_columns(&mut self, changes: &[FileChange], columns: usize) {
        let columns = columns.max(FEWEST);
        if columns != self.columns {
            self.columns = columns;
            self.cut(changes);
        }
    }

    pub fn open(&mut self, changes: &[FileChange], file: u32, row: u32) {
        if !self.opened.contains(&(file, row)) {
            self.opened.push((file, row));
            self.cut(changes);
        }
    }

    fn cut(&mut self, changes: &[FileChange]) {
        self.version += 1;
        self.lines.clear();
        self.starts.clear();
        for (file, change) in (0u32..).zip(changes) {
            self.starts.push(self.lines.len());
            let lines = &mut self.lines;
            let mut add = |at, text: &str, columns| {
                wrap(text, columns, |from, to| {
                    lines.push(Line { file, at, from: from as u32, to: to as u32 });
                });
            };
            add(
                At::Header,
                &change.name,
                self.columns - COUNTS,
            );
            for (row, content) in (0u32..).zip(&change.rows) {
                match content {
                    Row::Same(text) | Row::Added(text) | Row::Removed(text) | Row::Note(text) => {
                        add(At::Row(row), text, self.columns);
                    }
                    Row::Folded { text, .. } if self.opened.contains(&(file, row)) => {
                        for (line, text) in (0u32..).zip(text) {
                            add(At::Opened { row, line }, text, self.columns);
                        }
                    }
                    Row::Folded { .. } => add(At::Row(row), "", self.columns),
                }
            }
        }
    }
}

pub fn text_of<'a>(changes: &'a [FileChange], line: &Line) -> Option<&'a str> {
    let change = changes.get(line.file as usize)?;
    let row = |row: u32| change.rows.get(row as usize);
    match line.at {
        At::Header => Some(&change.name),
        At::Row(at) => match row(at)? {
            Row::Same(text) | Row::Added(text) | Row::Removed(text) | Row::Note(text) => Some(text),
            Row::Folded { .. } => None,
        },
        At::Opened { row: at, line } => match row(at)? {
            Row::Folded { text, .. } => text
                .get(line as usize)
                .map(String::as_str),
            _ => None,
        },
    }
}

/// `U+` and at least four hex digits.
fn code_cells(c: char) -> usize {
    let digits = (32 - u32::from(c).leading_zeros()).div_ceil(4);
    2 + digits.max(4) as usize
}

fn tab_cells(column: usize) -> usize {
    TAB - column % TAB
}

/// A character outside ASCII comes from another font, and two cells hold the widest of them.
const MARKED: usize = 2;

fn wrap(text: &str, columns: usize, mut row: impl FnMut(usize, usize)) {
    let (mut from, mut at, mut column) = (0, 0, 0);
    for part in parts(text) {
        let mut take = |cells: usize, bytes: usize| {
            if column + cells > columns {
                row(from, at);
                from = at;
                column = 0;
            }
            column += cells;
            at += bytes;
        };
        match part {
            Part::Plain(run) => {
                for byte in run.bytes() {
                    let cells = if byte == b'\t' { TAB } else { 1 };
                    take(cells, 1);
                }
            }
            Part::Marked(run) => take(MARKED, run.len()),
            Part::Code(c) => take(code_cells(c), c.len_utf8()),
        }
    }
    row(from, at);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Piece<'a> {
    Plain(&'a str),
    Marked(&'a str),
    Code(char),
}

/// Hands out the pieces of one row with the first cell and the number of cells of each. `ends` says
/// that the line ends here, since only there white space is marked.
pub fn place<'a>(row: &'a str, ends: bool, mut piece: impl FnMut(usize, usize, Piece<'a>)) {
    let mut column = 0;
    for part in parts(row) {
        match part {
            Part::Marked(" ") if !ends => {
                piece(column, 1, Piece::Plain(" "));
                column += 1;
            }
            Part::Marked("\t") if !ends => column += tab_cells(column),
            Part::Plain(run) => {
                for (index, run) in run.split('\t').enumerate() {
                    if index > 0 {
                        column += tab_cells(column);
                    }
                    if !run.is_empty() {
                        piece(column, run.len(), Piece::Plain(run));
                        column += run.len();
                    }
                }
            }
            Part::Marked(run) => {
                piece(column, MARKED, Piece::Marked(run));
                column += MARKED;
            }
            Part::Code(c) => {
                let cells = code_cells(c);
                piece(column, cells, Piece::Code(c));
                column += cells;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cut(text: &str, columns: usize) -> Vec<&str> {
        let mut rows = Vec::new();
        wrap(text, columns, |from, to| rows.push(&text[from..to]));
        rows
    }

    fn change(name: &str, rows: Vec<Row>) -> FileChange {
        FileChange { name: name.to_owned(), rows, ..FileChange::default() }
    }

    #[test]
    fn a_line_wraps_by_character_and_loses_none() {
        assert_eq!(cut("", 10), [""]);
        assert_eq!(cut("0123456789", 10), ["0123456789"]);
        assert_eq!(cut("0123456789a", 10), ["0123456789", "a"]);
        assert_eq!(
            cut("ab cd ef gh", 4),
            ["ab c", "d ef", " gh"],
            "not at a word"
        );
        let odd = "x\u{202e}y\u{e9}\tz\u{200b}  ";
        for columns in 8..30 {
            assert_eq!(cut(odd, columns).concat(), odd);
        }
    }

    #[test]
    fn no_piece_leaves_its_row() {
        let odd = "a\t\tb\u{202e}\u{e9}\u{4e00}cd\tefg \u{e0041}h   ".repeat(9);
        for columns in 12..60 {
            let mut rows = cut(&odd, columns).into_iter().peekable();
            while let Some(row) = rows.next() {
                let ends = rows.peek().is_none();
                let mut next = 0;
                place(row, ends, |column, cells, _| {
                    assert!(column >= next, "pieces overlap");
                    next = column + cells;
                    assert!(next <= columns, "{next} of {columns}: {row:?}");
                });
            }
        }
    }

    #[test]
    fn a_line_of_4_mib_is_cut_once_and_whole() {
        let changes = [change(
            "one-line",
            vec![Row::Added("x".repeat(4 << 20))],
        )];
        let document = Document::new(&changes, 100);
        assert_eq!(
            document.lines().len(),
            1 + (4usize << 20).div_ceil(100)
        );
        let last = document.lines().last().unwrap();
        assert_eq!(last.to, 4 << 20);
    }

    #[test]
    fn a_fold_is_one_row_until_it_opens() {
        let text: Vec<_> = (0..5).map(|n| format!("line {n}")).collect();
        let changes = [
            change(
                "PKGBUILD",
                vec![
                    Row::Folded { lines: 5, text },
                    Row::Added(String::from("new")),
                ],
            ),
            change("empty", Vec::new()),
        ];
        let mut document = Document::new(&changes, 100);
        assert_eq!(document.lines().len(), 4);
        assert_eq!(document.ends().collect::<Vec<_>>(), [2, 3]);
        assert_eq!(document.start_of(1), Some(3));
        let before = document.version();
        document.open(&changes, 0, 0);
        assert_ne!(document.version(), before);
        assert_eq!(document.lines().len(), 8);
        assert_eq!(document.ends().collect::<Vec<_>>(), [6, 7]);
        let texts: Vec<_> = document
            .lines()
            .iter()
            .filter_map(|line| text_of(&changes, line))
            .collect();
        assert_eq!(
            texts,
            ["PKGBUILD", "line 0", "line 1", "line 2", "line 3", "line 4", "new", "empty"]
        );
    }

    #[test]
    fn white_space_is_marked_only_at_the_end_of_the_line() {
        let marked = |row, ends| {
            let mut count = 0;
            place(row, ends, |_, _, piece| {
                count += usize::from(matches!(piece, Piece::Marked(_)));
            });
            count
        };
        assert_eq!(marked("ab  ", true), 2);
        assert_eq!(marked("ab  ", false), 0);
        assert_eq!(marked("a b", true), 0);
    }
}
