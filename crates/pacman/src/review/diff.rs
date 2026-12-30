//! What changed in the files of a package, as rows to draw.

use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::sync::Arc;

use super::digest::Digest;
use super::files::{File, Files};
use super::srcinfo;

pub const PKGBUILD: &str = "PKGBUILD";
/// Unchanged lines around a change.
const CONTEXT: usize = 3;
/// Steps for one file, about 10 ms in a release build and 16 MiB at the most.
const WORK: usize = 4_000_000;

/// One line without its line end. It shares the text of its file.
#[derive(Clone, PartialEq, Eq)]
pub struct Line {
    file: Arc<str>,
    start: usize,
    end: usize,
    /// From 1, in the file that the line stands in.
    pub number: usize,
}

impl Line {
    pub fn text(&self) -> &str {
        &self.file[self.start..self.end]
    }
}

impl fmt::Debug for Line {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{:?}", self.number, self.text())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    /// Numbered as in the new file.
    Same(Line),
    Added(Line),
    Removed(Line),
    Note(Note),
    Folded {
        lines: usize,
        hidden: Vec<Line>,
    },
}

/// A change that no line shows. Display is its text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Note {
    NewFile,
    NewEmptyFile,
    RemovedFile,
    Executable,
    NotExecutable,
    /// Stands below the last line of a file.
    NoLineEnd,
    /// Not UTF-8, or with a NUL byte.
    Binary {
        size: usize,
        digest: Digest,
    },
}

impl fmt::Display for Note {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NewFile => f.write_str("New file"),
            Self::NewEmptyFile => f.write_str("New empty file"),
            Self::RemovedFile => f.write_str("Removed file"),
            Self::Executable => f.write_str("The file is executable now"),
            Self::NotExecutable => f.write_str("The file is no longer executable"),
            Self::NoLineEnd => f.write_str("No line end at the end of the file"),
            Self::Binary { size, digest } => {
                write!(
                    f,
                    "Not a text file, {size} bytes, SHA-256 {digest}"
                )
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    pub name: String,
    pub added: usize,
    pub removed: usize,
    /// The file cannot be shown, so the package cannot be approved.
    pub binary: bool,
    pub rows: Vec<Row>,
}

/// The files that differ, in the order to show them. `script` tells what runs as root at the
/// install.
pub fn changes(old: Option<&Files>, new: &Files, script: impl Fn(&str) -> bool) -> Vec<FileChange> {
    let names: BTreeSet<&str> = new
        .iter()
        .chain(old.into_iter().flat_map(Files::iter))
        .map(|(name, _)| name)
        .collect();
    let mut changes: Vec<FileChange> = names
        .into_iter()
        .filter_map(|name| {
            change(
                name,
                old.and_then(|old| old.get(name)),
                new.get(name),
            )
        })
        .collect();
    // The sort is stable, so equal ones stay by name.
    changes.sort_by_key(|change| match change.name.as_str() {
        PKGBUILD => (0, 0),
        srcinfo::NAME => (3, 0),
        name if script(name) => (1, 0),
        _ => (2, change.added + change.removed),
    });
    changes
}

fn change(name: &str, old: Option<&File>, new: Option<&File>) -> Option<FileChange> {
    if old == new {
        return None;
    }
    let mut notes = Vec::new();
    match (old, new) {
        (None, Some(new)) if new.bytes.is_empty() => notes.push(Note::NewEmptyFile),
        (None, Some(_)) => notes.push(Note::NewFile),
        (Some(_), None) => notes.push(Note::RemovedFile),
        _ => {}
    }
    let exec = |file: Option<&File>| file.is_some_and(|file| file.exec);
    match (exec(old), exec(new)) {
        (false, true) => notes.push(Note::Executable),
        (true, false) if new.is_some() => notes.push(Note::NotExecutable),
        _ => {}
    }
    let binary = new.filter(|file| file.text().is_none());
    if let Some(file) = binary {
        notes.push(Note::Binary { size: file.bytes.len(), digest: Digest::of(&file.bytes) });
    }
    let mut rows: Vec<Row> = notes
        .into_iter()
        .map(Row::Note)
        .collect();
    let (mut added, mut removed) = (0, 0);
    if binary.is_none() {
        let lines = compare(
            old.and_then(File::text).unwrap_or(""),
            new.and_then(File::text).unwrap_or(""),
        );
        for row in &lines {
            match row {
                Row::Added(_) => added += 1,
                Row::Removed(_) => removed += 1,
                _ => {}
            }
        }
        fold(lines, &mut rows);
    }
    Some(FileChange { name: name.to_owned(), added, removed, binary: binary.is_some(), rows })
}

struct Text<'a> {
    shared: Arc<str>,
    /// With their line ends.
    lines: Vec<&'a str>,
    /// Where the next line that is taken starts, and its index.
    at: usize,
    next: usize,
}

impl<'a> Text<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            shared: Arc::from(text),
            lines: text.split_inclusive('\n').collect(),
            at: 0,
            next: 0,
        }
    }

    fn take(&mut self) -> Line {
        let line = self.lines[self.next];
        let start = self.at;
        self.at += line.len();
        self.next += 1;
        Line {
            file: Arc::clone(&self.shared),
            start,
            end: start
                + line
                    .strip_suffix('\n')
                    .unwrap_or(line)
                    .len(),
            number: self.next,
        }
    }

    /// Puts the lines before `until` out as changed ones.
    fn drain(&mut self, until: usize, row: fn(Line) -> Row, rows: &mut Vec<Row>) {
        while self.next < until {
            let ended = self.lines[self.next].ends_with('\n');
            rows.push(row(self.take()));
            if !ended {
                rows.push(Row::Note(Note::NoLineEnd));
            }
        }
    }
}

fn compare(old: &str, new: &str) -> Vec<Row> {
    let (mut old, mut new) = (Text::new(old), Text::new(new));
    let mut rows = Vec::with_capacity(old.lines.len().max(new.lines.len()));
    // Without an answer in time every line is a changed one.
    for (from, to) in equal_lines(&old.lines, &new.lines).unwrap_or_default() {
        old.drain(from, Row::Removed, &mut rows);
        new.drain(to, Row::Added, &mut rows);
        old.take();
        rows.push(Row::Same(new.take()));
    }
    old.drain(old.lines.len(), Row::Removed, &mut rows);
    new.drain(new.lines.len(), Row::Added, &mut rows);
    rows
}

/// Moves `lines` into `rows`, with the unchanged ones far from a change in one row each time.
fn fold(lines: Vec<Row>, rows: &mut Vec<Row>) {
    fn flush(same: &mut Vec<Line>, start: bool, end: bool, rows: &mut Vec<Row>) {
        let before = if start { 0 } else { CONTEXT };
        let after = if end { 0 } else { CONTEXT };
        let hidden = same
            .len()
            .saturating_sub(before + after);
        // The row for one line would be as high as the line.
        if hidden > 1 {
            let tail = same.split_off(before + hidden);
            let hidden = same.split_off(before);
            rows.extend(same.drain(..).map(Row::Same));
            rows.push(Row::Folded { lines: hidden.len(), hidden });
            rows.extend(tail.into_iter().map(Row::Same));
        } else {
            rows.extend(same.drain(..).map(Row::Same));
        }
    }
    let mut same = Vec::new();
    let mut start = true;
    for row in lines {
        match row {
            Row::Same(line) => same.push(line),
            other => {
                flush(&mut same, start, false, rows);
                start = false;
                rows.push(other);
            }
        }
    }
    flush(&mut same, start, true, rows);
}

/// The pairs of equal lines that a shortest diff keeps, rising on both sides. `None` when
/// the work limit is reached.
fn equal_lines<'a>(old: &[&'a str], new: &[&'a str]) -> Option<Vec<(usize, usize)>> {
    let mut ids: HashMap<&'a str, u32> = HashMap::with_capacity(old.len());
    let mut numbered = |lines: &[&'a str]| -> Vec<u32> {
        lines
            .iter()
            .map(|line| {
                let next = ids.len() as u32;
                *ids.entry(*line).or_insert(next)
            })
            .collect()
    };
    let (a, b) = (numbered(old), numbered(new));
    let count = ids.len();

    let head = a
        .iter()
        .zip(&b)
        .take_while(|(a, b)| a == b)
        .count();
    let tail = a[head..]
        .iter()
        .rev()
        .zip(b[head..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let (a_end, b_end) = (a.len() - tail, b.len() - tail);

    // A line that only one side has cannot be kept, so it is no work either.
    let on_both = |own: &[u32], other: &[u32]| -> Vec<usize> {
        let mut there = vec![false; count];
        for id in other {
            there[*id as usize] = true;
        }
        own.iter()
            .enumerate()
            .filter(|(_, id)| there[**id as usize])
            .map(|(at, _)| at + head)
            .collect()
    };
    let from = on_both(&a[head..a_end], &b[head..b_end]);
    let to = on_both(&b[head..b_end], &a[head..a_end]);
    let left: Vec<u32> = from.iter().map(|at| a[*at]).collect();
    let right: Vec<u32> = to.iter().map(|at| b[*at]).collect();

    let mut pairs: Vec<(usize, usize)> = (0..head).map(|at| (at, at)).collect();
    pairs.extend(
        shortest(&left, &right)?
            .into_iter()
            .map(|(x, y)| (from[x], to[y])),
    );
    pairs.extend((a_end..a.len()).zip(b_end..b.len()));
    Some(pairs)
}

/// Myers' greedy diff. Round `d` holds for each diagonal how far `d` changes lead, and the
/// way back through the rounds gives the equal pairs.
fn shortest(a: &[u32], b: &[u32]) -> Option<Vec<(usize, usize)>> {
    // Round `d` starts at `d * (d + 1) / 2` and has the diagonals `-d`, `-d + 2` to `d`.
    let mut rounds: Vec<u32> = Vec::new();
    let first = |d: usize| d * (d + 1) / 2;
    // Where step `at` of round `d` starts, and whether it adds a line of `b`.
    let enter = |rounds: &[u32], d: usize, at: usize| -> (usize, bool) {
        if d == 0 {
            return (0, false);
        }
        let before = &rounds[first(d - 1)..first(d)];
        if at == 0 || (at < d && before[at - 1] < before[at]) {
            (before[at] as usize, true)
        } else {
            (before[at - 1] as usize + 1, false)
        }
    };
    let mut work = 0;
    for d in 0..=a.len() + b.len() {
        for at in 0..=d {
            let (start, _) = enter(&rounds, d, at);
            let (mut x, mut y) = (start, start + d - 2 * at);
            while x < a.len() && y < b.len() && a[x] == b[y] {
                x += 1;
                y += 1;
            }
            rounds.push(x as u32);
            if x >= a.len() && y >= b.len() {
                return Some(way_back(&rounds, d, at, first, enter));
            }
            work += 1 + x - start;
            if work > WORK {
                return None;
            }
        }
    }
    None
}

fn way_back(
    rounds: &[u32],
    mut d: usize,
    mut at: usize,
    first: impl Fn(usize) -> usize,
    enter: impl Fn(&[u32], usize, usize) -> (usize, bool),
) -> Vec<(usize, usize)> {
    let mut pairs = Vec::new();
    loop {
        let (start, adds) = enter(rounds, d, at);
        let end = rounds[first(d) + at] as usize;
        pairs.extend(
            (start..end)
                .rev()
                .map(|x| (x, x + d - 2 * at)),
        );
        if d == 0 {
            break;
        }
        d -= 1;
        at -= usize::from(!adds);
    }
    pairs.reverse();
    pairs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(old: &str, new: &str) -> Vec<String> {
        let mut rows = Vec::new();
        fold(compare(old, new), &mut rows);
        rows.iter().map(shown).collect()
    }

    fn shown(row: &Row) -> String {
        match row {
            Row::Same(line) => format!(" {}", line.text()),
            Row::Added(line) => format!("+{}", line.text()),
            Row::Removed(line) => format!("-{}", line.text()),
            Row::Note(note) => format!("! {note}"),
            Row::Folded { lines, hidden } => {
                assert_eq!(*lines, hidden.len());
                format!("@{lines}")
            }
        }
    }

    /// Any answer is right when it gives both texts back and is as short as it can be.
    fn edits(old: &str, new: &str) -> usize {
        let (mut left, mut right, mut edits) = (String::new(), String::new(), 0);
        let mut last = (0, 0);
        for row in compare(old, new) {
            let (line, sides) = match &row {
                Row::Same(line) => (line, (true, true)),
                Row::Removed(line) => (line, (true, false)),
                Row::Added(line) => (line, (false, true)),
                _ => continue,
            };
            edits += usize::from(sides != (true, true));
            if sides.0 {
                left.push_str(line.text());
                left.push('\n');
            }
            if sides.1 {
                right.push_str(line.text());
                right.push('\n');
                assert_eq!(line.number, last.1 + 1);
                last.1 = line.number;
            } else {
                assert_eq!(line.number, last.0 + 1);
            }
            last.0 += usize::from(sides.0);
        }
        assert_eq!((left.as_str(), right.as_str()), (old, new));
        edits
    }

    #[test]
    fn a_changed_line_in_the_middle() {
        let old: String = (0..20)
            .map(|n| format!("line {n}\n"))
            .collect();
        let new = old.replace("line 10\n", "line ten\n");
        assert_eq!(
            rows(&old, &new),
            [
                "@7",
                " line 7",
                " line 8",
                " line 9",
                "-line 10",
                "+line ten",
                " line 11",
                " line 12",
                " line 13",
                "@6"
            ]
        );
        let new = old
            .replace("line 5\n", "")
            .replace("line 12\n", "line 12\nmore\n");
        assert_eq!(
            rows(&old, &new),
            [
                "@2", " line 2", " line 3", " line 4", "-line 5", " line 6", " line 7", " line 8",
                " line 9", " line 10", " line 11", " line 12", "+more", " line 13", " line 14",
                " line 15", "@4"
            ],
            "one line between is drawn, not folded"
        );
    }

    #[test]
    fn the_shortest_answer() {
        assert_eq!(edits("", ""), 0);
        assert_eq!(
            edits("a\nb\nc\na\nb\nb\na\n", "c\nb\na\nb\na\nc\n"),
            5
        );
        assert_eq!(edits("a\n", "a\na\na\n"), 2);
        assert_eq!(edits("a\nx\nb\n", "a\ny\nb\n"), 2);
        // Against the slow table for all texts of up to 5 lines out of 2, and some longer ones.
        let texts: Vec<Vec<u8>> = (0..=5)
            .flat_map(|len| {
                (0..1 << len).map(move |bits| {
                    (0..len)
                        .map(|at| bits >> at & 1)
                        .collect()
                })
            })
            .collect();
        for a in &texts {
            for b in &texts {
                check(a, b);
            }
        }
        let mut seed = 7u32;
        let mut random = |len: usize| -> Vec<u8> {
            (0..len)
                .map(|_| {
                    seed = seed
                        .wrapping_mul(1_103_515_245)
                        .wrapping_add(12_345);
                    (seed >> 16) as u8 % 5
                })
                .collect()
        };
        for len in 0..60 {
            let (a, b) = (random(len), random(60 - len / 2));
            check(&a, &b);
        }
    }

    fn check(a: &[u8], b: &[u8]) {
        let text = |lines: &[u8]| -> String {
            lines
                .iter()
                .map(|line| format!("{line}\n"))
                .collect()
        };
        let mut table = vec![vec![0; b.len() + 1]; a.len() + 1];
        for x in 0..a.len() {
            for y in 0..b.len() {
                table[x + 1][y + 1] = if a[x] == b[y] {
                    table[x][y] + 1
                } else {
                    table[x][y + 1].max(table[x + 1][y])
                };
            }
        }
        let shortest = a.len() + b.len() - 2 * table[a.len()][b.len()];
        assert_eq!(edits(&text(a), &text(b)), shortest, "{a:?} {b:?}");
    }

    #[test]
    fn a_missing_line_end_has_a_row() {
        let note = "! No line end at the end of the file";
        assert_eq!(rows("a\nb\n", "a\nb"), [" a", "-b", "+b", note]);
        assert_eq!(rows("a\nb", "a\nb\n"), [" a", "-b", note, "+b"]);
        assert_eq!(rows("a\nb", "x\nb"), ["-a", "+x", " b"]);
        assert_eq!(rows("", "a"), ["+a", note]);
    }

    /// The other line end and the blank stand in the text, where `parts` makes them visible.
    #[test]
    fn a_line_end_and_a_blank_at_the_end_have_rows() {
        assert_eq!(rows("a\nb\n", "a\r\nb\n"), ["-a", "+a\r", " b"]);
        assert_eq!(rows("a\n", "a \n"), ["-a", "+a "]);
    }

    #[test]
    fn past_the_work_limit_everything_is_changed() {
        let old: Vec<String> = (0..40_000)
            .map(|n| format!("line {n}\n"))
            .collect();
        let new: String = old
            .iter()
            .rev()
            .map(String::as_str)
            .collect();
        let old = old.concat();
        let started = std::time::Instant::now();
        let rows = compare(&old, &new);
        let took = started.elapsed();
        assert_eq!(rows.len(), 80_000);
        assert!(
            rows[..40_000]
                .iter()
                .all(|row| matches!(row, Row::Removed(_)))
        );
        assert!(
            rows[40_000..]
                .iter()
                .all(|row| matches!(row, Row::Added(_)))
        );
        in_time(took);
    }

    #[test]
    fn two_large_files_with_nothing_in_common() {
        let text = |word: &str| -> String {
            (0..40_000)
                .map(|n| format!("{word} {n}\n"))
                .collect()
        };
        let (old, new) = (text("old"), text("new"));
        let started = std::time::Instant::now();
        let rows = compare(&old, &new);
        let took = started.elapsed();
        assert_eq!(rows.len(), 80_000);
        in_time(took);
        // Many equal lines on both sides, so the diagonals are long.
        let (old, new) = (
            "a\n".repeat(40_000) + &old,
            new + &"a\n".repeat(39_000),
        );
        let started = std::time::Instant::now();
        assert!(!compare(&old, &new).is_empty());
        in_time(started.elapsed());
    }

    #[track_caller]
    fn in_time(took: std::time::Duration) {
        let limit = if cfg!(debug_assertions) { 5_000 } else { 200 };
        assert!(took.as_millis() < limit, "{took:?}");
    }
}
