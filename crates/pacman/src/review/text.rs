//! A line split into what is drawn as it is, what is highlighted and what is drawn as a code.

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part<'a> {
    Plain(&'a str),
    /// Any other visible character, and the white space at the end of a line. The highlight
    /// needs a background, or white space stays invisible.
    Marked(&'a str),
    /// A control, invisible or right-to-left character, or one that does not draw by itself.
    /// Display is its code, such as `U+202E`.
    Code(char),
}

impl fmt::Display for Part<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Plain(text) | Self::Marked(text) => f.write_str(text),
            Self::Code(character) => write!(f, "U+{:04X}", u32::from(*character)),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Plain,
    Marked,
    Code,
}

/// Takes a whole line, because the white space at its end is marked.
pub fn parts(line: &str) -> impl Iterator<Item = Part<'_>> {
    let end = line.trim_end_matches([' ', '\t']).len();
    let mut at = 0;
    std::iter::from_fn(move || {
        let rest = &line[at..];
        let first = rest.chars().next()?;
        if at == end {
            at = line.len();
            return Some(Part::Marked(rest));
        }
        let kind = class(first);
        if kind == Class::Code {
            at += first.len_utf8();
            return Some(Part::Code(first));
        }
        let text = &line[at..end];
        let text = &text[..text
            .find(|character| class(character) != kind)
            .unwrap_or(text.len())];
        at += text.len();
        Some(if kind == Class::Plain { Part::Plain(text) } else { Part::Marked(text) })
    })
}

/// `text` with the codes of [`parts`], for a reason or a file name.
pub fn shown(text: &str) -> String {
    parts(text)
        .map(|part| part.to_string())
        .collect()
}

fn class(character: char) -> Class {
    if matches!(character, ' '..='~' | '\t') {
        Class::Plain
    } else if character.is_control()
        || character.is_whitespace()
        || hidden(character)
        || needs_escape(character)
    {
        Class::Code
    } else {
        Class::Marked
    }
}

/// Combining marks, private and unassigned characters. `Debug` escapes them, because they draw as
/// nothing, as an empty box or into the character before them.
fn needs_escape(character: char) -> bool {
    character.escape_debug().next() == Some('\\')
}

/// Unicode's default ignorable and format characters, blank letters, and the blocks of the
/// scripts that are written from right to left.
fn hidden(character: char) -> bool {
    matches!(character,
        '\u{ad}'
        | '\u{34f}'
        | '\u{590}'..='\u{8ff}'
        | '\u{115f}'..='\u{1160}'
        | '\u{17b4}'..='\u{17b5}'
        | '\u{180b}'..='\u{180f}'
        | '\u{200b}'..='\u{200f}'
        | '\u{202a}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}'
        | '\u{2800}'
        | '\u{3164}'
        | '\u{fb1d}'..='\u{fdff}'
        | '\u{fe00}'..='\u{fe0f}'
        | '\u{fe70}'..='\u{feff}'
        | '\u{ffa0}'
        | '\u{fff0}'..='\u{fffb}'
        | '\u{10800}'..='\u{10fff}'
        | '\u{13430}'..='\u{1345f}'
        | '\u{1bca0}'..='\u{1bca3}'
        | '\u{1d173}'..='\u{1d17a}'
        | '\u{1e800}'..='\u{1efff}'
        | '\u{e0000}'..='\u{e0fff}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_marked_and_coded_parts() {
        let all = |line| parts(line).collect::<Vec<_>>();
        assert_eq!(all(""), []);
        assert_eq!(
            all("\tpkgver=1.2 # ~!"),
            [Part::Plain("\tpkgver=1.2 # ~!")]
        );
        // The second word starts with a Cyrillic letter.
        assert_eq!(
            all("https://\u{435}xample.org/ü"),
            [
                Part::Plain("https://"),
                Part::Marked("\u{435}"),
                Part::Plain("xample.org/"),
                Part::Marked("ü")
            ]
        );
        assert_eq!(
            all("a\u{202e}\u{200b}b\r"),
            [
                Part::Plain("a"),
                Part::Code('\u{202e}'),
                Part::Code('\u{200b}'),
                Part::Plain("b"),
                Part::Code('\r')
            ]
        );
        assert_eq!(Part::Code('\u{202e}').to_string(), "U+202E");
        assert_eq!(Part::Code('\r').to_string(), "U+000D");
        assert_eq!(Part::Code('\u{e0041}').to_string(), "U+E0041");
    }

    #[test]
    fn white_space_at_the_end_is_marked() {
        let all = |line| parts(line).collect::<Vec<_>>();
        assert_eq!(
            all("a b \t "),
            [Part::Plain("a b"), Part::Marked(" \t ")]
        );
        assert_eq!(all("  "), [Part::Marked("  ")]);
        assert_eq!(
            all("é  "),
            [Part::Marked("é"), Part::Marked("  ")]
        );
        assert_eq!(all("a \r"), [Part::Plain("a "), Part::Code('\r')]);
    }

    #[test]
    fn invisible_and_right_to_left_characters_are_codes() {
        for character in [
            '\0',
            '\u{1b}',
            '\u{7f}',
            '\u{85}',
            '\u{a0}',
            '\u{ad}',
            '\u{2028}',
            '\u{202f}',
            '\u{2066}',
            '\u{3000}',
            '\u{3164}',
            '\u{fe0f}',
            '\u{feff}',
            '\u{5d0}',
            '\u{627}',
            '\u{e0041}',
        ] {
            let text = character.to_string();
            assert_eq!(
                parts(&text).collect::<Vec<_>>(),
                [Part::Code(character)],
                "{character:?}"
            );
        }
        for character in ['é', '\u{430}', '中', '€', '\u{e01}', '🦀'] {
            let text = character.to_string();
            assert_eq!(
                parts(&text).collect::<Vec<_>>(),
                [Part::Marked(&text)],
                "{character:?}"
            );
        }
    }

    #[test]
    fn characters_that_do_not_draw_by_themselves_are_codes() {
        // A combining accent, a Thai vowel above, a private, an unassigned and a second private one.
        for character in ['\u{301}', '\u{e31}', '\u{e000}', '\u{378}', '\u{f0000}'] {
            let text = format!("e{character}é");
            assert_eq!(
                parts(&text).collect::<Vec<_>>(),
                [Part::Plain("e"), Part::Code(character), Part::Marked("é")],
                "{character:?}"
            );
        }
        assert_eq!(shown("e\u{301}"), "eU+0301");
    }

    #[test]
    fn parts_lose_nothing() {
        let line = "a\u{202e}é\u{200b} \t中b \u{a0} ";
        let mut back = String::new();
        for part in parts(line) {
            match part {
                Part::Plain(text) | Part::Marked(text) => back.push_str(text),
                Part::Code(character) => back.push(character),
            }
        }
        assert_eq!(back, line);
        assert_eq!(shown("a\u{202e}b"), "aU+202Eb");
    }
}
