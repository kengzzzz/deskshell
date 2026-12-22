//! Keys by position, for layouts whose digit row types other characters.

use iced::keyboard::key::{Code, Key, Physical};

/// The digit on a key of the digit row, whatever the layout types there.
pub fn digit(physical: Physical) -> Option<char> {
    let Physical::Code(code) = physical else {
        return None;
    };
    Some(match code {
        Code::Digit0 => '0',
        Code::Digit1 => '1',
        Code::Digit2 => '2',
        Code::Digit3 => '3',
        Code::Digit4 => '4',
        Code::Digit5 => '5',
        Code::Digit6 => '6',
        Code::Digit7 => '7',
        Code::Digit8 => '8',
        Code::Digit9 => '9',
        _ => return None,
    })
}

/// The character a shortcut goes by. `Key::to_latin` alone misses Thai 2 and 3, because it keeps
/// the `/` and `-` they type.
pub fn shortcut(key: &Key, physical: Physical) -> Option<char> {
    digit(physical).or_else(|| key.to_latin(physical))
}

#[cfg(test)]
mod tests {
    use super::*;

    const THAI: [(Code, &str, char); 10] = [
        (Code::Digit1, "ๅ", '1'),
        (Code::Digit2, "/", '2'),
        (Code::Digit3, "-", '3'),
        (Code::Digit4, "ภ", '4'),
        (Code::Digit5, "ถ", '5'),
        (Code::Digit6, "ุ", '6'),
        (Code::Digit7, "ึ", '7'),
        (Code::Digit8, "ค", '8'),
        (Code::Digit9, "ต", '9'),
        (Code::Digit0, "จ", '0'),
    ];

    #[test]
    fn every_thai_digit_key_is_its_digit() {
        for (code, typed, expected) in THAI {
            let physical = Physical::Code(code);
            let key = Key::Character(typed.into());
            assert_eq!(shortcut(&key, physical), Some(expected));
            assert_eq!(digit(physical), Some(expected));
        }
    }

    #[test]
    fn other_keys_go_by_their_latin_letter() {
        let shortcut = |typed: &str, code| {
            shortcut(
                &Key::Character(typed.into()),
                Physical::Code(code),
            )
        };
        assert_eq!(shortcut("2", Code::Numpad2), Some('2'));
        assert_eq!(shortcut("พ", Code::KeyR), Some('r'));
        assert_eq!(shortcut("/", Code::Slash), Some('/'));
    }
}
