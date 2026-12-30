//! A diff cut into rows of one height, so a list of any length draws only what is visible.

use std::borrow::Cow;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};

use deskshell_pacman::review::{FileChange, Part, Row, parts};

pub const TAB: usize = 4;
/// One count for all documents, so two of them never have the same version.
static VERSION: AtomicU64 = AtomicU64::new(1);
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

    /// Another one for every cut of every document.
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
        self.version = VERSION.fetch_add(1, Ordering::Relaxed);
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
            add(At::Header, &change.name, self.columns - COUNTS);
            for (row, content) in (0u32..).zip(&change.rows) {
                match content {
                    Row::Same(line) | Row::Added(line) | Row::Removed(line) => {
                        add(At::Row(row), line.text(), self.columns);
                    }
                    Row::Note(note) => add(At::Row(row), &note.to_string(), self.columns),
                    Row::Folded { hidden, .. } if self.opened.contains(&(file, row)) => {
                        for (index, line) in (0u32..).zip(hidden) {
                            add(
                                At::Opened { row, line: index },
                                line.text(),
                                self.columns,
                            );
                        }
                    }
                    Row::Folded { .. } => add(At::Row(row), "", self.columns),
                }
            }
        }
    }
}

pub fn text_of<'a>(changes: &'a [FileChange], line: &Line) -> Option<Cow<'a, str>> {
    let change = changes.get(line.file as usize)?;
    let row = |row: u32| change.rows.get(row as usize);
    match line.at {
        At::Header => Some(Cow::Borrowed(&change.name)),
        At::Row(at) => match row(at)? {
            Row::Same(line) | Row::Added(line) | Row::Removed(line) => {
                Some(Cow::Borrowed(line.text()))
            }
            Row::Note(note) => Some(Cow::Owned(note.to_string())),
            Row::Folded { .. } => None,
        },
        At::Opened { row: at, line } => match row(at)? {
            Row::Folded { hidden, .. } => hidden
                .get(line as usize)
                .map(|line| Cow::Borrowed(line.text())),
            _ => None,
        },
    }
}

fn tab_cells(column: usize) -> usize {
    TAB - column % TAB
}

/// A character outside ASCII comes from another font, and two cells hold the widest of them.
const MARKED: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Piece<'a> {
    Plain(&'a str),
    Marked(&'a str),
    Code(char),
}

impl Piece<'_> {
    fn cells(&self) -> usize {
        match self {
            Self::Plain(run) => run.len(),
            Self::Marked(_) => MARKED,
            // `U+` and at least four hex digits.
            Self::Code(c) => {
                let digits = (32 - u32::from(*c).leading_zeros()).div_ceil(4);
                2 + digits.max(4) as usize
            }
        }
    }
}

/// Each character of a marked run has its own cells.
fn marked(run: &str) -> impl Iterator<Item = &str> {
    run.char_indices()
        .map(|(at, c)| &run[at..at + c.len_utf8()])
}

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
            Part::Marked(run) => marked(run).for_each(|c| take(MARKED, c.len())),
            Part::Code(c) => take(Piece::Code(c).cells(), c.len_utf8()),
        }
    }
    row(from, at);
}

/// Hands out the pieces of one row with the first cell and the number of cells of each. `ends` says
/// that only white space follows the row, because white space is marked only at the end of a line.
pub fn place<'a>(row: &'a str, ends: bool, mut piece: impl FnMut(usize, usize, Piece<'a>)) {
    let mut column = 0;
    let mut put = |next: Option<Piece<'a>>| match next {
        Some(next) => {
            let cells = next.cells();
            piece(column, cells, next);
            column += cells;
        }
        None => column += tab_cells(column),
    };
    for part in parts(row) {
        match part {
            Part::Marked(run) if ends || !run.starts_with([' ', '\t']) => {
                marked(run).for_each(|c| put(Some(Piece::Marked(c))));
            }
            Part::Code(c) => put(Some(Piece::Code(c))),
            Part::Plain(run) | Part::Marked(run) => {
                for (index, run) in run.split('\t').enumerate() {
                    if index > 0 {
                        put(None);
                    }
                    if !run.is_empty() {
                        put(Some(Piece::Plain(run)));
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use deskshell_pacman::review::{File, Files, changes};

    use super::*;

    fn cut(text: &str, columns: usize) -> Vec<&str> {
        let mut rows = Vec::new();
        wrap(text, columns, |from, to| {
            rows.push(&text[from..to])
        });
        rows
    }

    fn files(entries: &[(&str, &str)]) -> Files {
        let mut files = Files::default();
        for (name, text) in entries {
            let file = File { exec: false, bytes: text.as_bytes().to_vec() };
            files.add(name, file).unwrap();
        }
        files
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
        let odd = "x\u{202e}y\u{e9}\u{301}\tz\u{200b} \t ";
        for columns in 8..30 {
            assert_eq!(cut(odd, columns).concat(), odd);
        }
    }

    #[test]
    fn no_piece_leaves_its_row() {
        let odd = "a\t\tb\u{202e}\u{e9}\u{301}\u{4e00}cd\tefg \u{e0041}h \t ".repeat(9);
        for columns in 12..60 {
            let mut rows = cut(&odd, columns)
                .into_iter()
                .peekable();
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
        let line = "x".repeat(4 << 20);
        let changes = changes(
            None,
            &files(&[("one-line", &format!("{line}\n"))]),
            |_| false,
        );
        let document = Document::new(&changes, 100);
        assert_eq!(
            document.lines().len(),
            2 + line.len().div_ceil(100),
            "with the name and the note of a new file"
        );
        let last = document.lines().last().unwrap();
        assert_eq!(last.to as usize, line.len());
    }

    #[test]
    fn no_two_documents_have_the_same_version() {
        let versions = ["a", "b"].map(|name| {
            let changes = changes(None, &files(&[(name, "x\n")]), |_| false);
            Document::new(&changes, 100).version()
        });
        assert_ne!(versions[0], versions[1]);
        assert!(!versions.contains(&Document::default().version()));
    }

    #[test]
    fn a_fold_is_one_row_until_it_opens() {
        let old: String = (0..8)
            .map(|n| format!("line {n}\n"))
            .collect();
        let new = format!("{old}new\n");
        let changes = changes(
            Some(&files(&[("PKGBUILD", &old)])),
            &files(&[("PKGBUILD", &new), ("empty", "")]),
            |_| false,
        );
        let mut document = Document::new(&changes, 100);
        assert_eq!(document.lines().len(), 8);
        assert_eq!(document.ends().collect::<Vec<_>>(), [5, 7]);
        assert_eq!(document.start_of(1), Some(6));
        let before = document.version();
        document.open(&changes, 0, 0);
        assert_ne!(document.version(), before);
        assert_eq!(document.ends().collect::<Vec<_>>(), [9, 11]);
        let texts: Vec<_> = document
            .lines()
            .iter()
            .filter_map(|line| text_of(&changes, line))
            .collect();
        assert_eq!(
            texts.join("|"),
            "PKGBUILD|line 0|line 1|line 2|line 3|line 4|line 5|line 6|line 7|new|\
             empty|New empty file"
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
        assert_eq!(marked("ab \t ", true), 3);
    }

    #[test]
    fn each_marked_character_has_cells_of_its_own() {
        let mut pieces = Vec::new();
        place(
            "a\u{e01}\u{e31}\u{4e00}b",
            true,
            |column, _, piece| {
                pieces.push((column, piece));
            },
        );
        assert_eq!(
            pieces,
            [
                (0, Piece::Plain("a")),
                (1, Piece::Marked("\u{e01}")),
                (3, Piece::Code('\u{e31}')),
                (9, Piece::Marked("\u{4e00}")),
                (11, Piece::Plain("b")),
            ]
        );
    }
}
