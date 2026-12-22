//! Keys by position, for layouts whose digit row types other characters.

use iced::keyboard::Modifiers;
use iced::keyboard::key::{Code, Key, Physical};

/// The digit on a key of the digit row, whatever the layout types there. With Shift it is `None`.
pub fn digit(physical: Physical, modifiers: Modifiers) -> Option<char> {
    if modifiers.shift() {
        return None;
    }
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
pub fn shortcut(key: &Key, physical: Physical, modifiers: Modifiers) -> Option<char> {
    digit(physical, modifiers).or_else(|| key.to_latin(physical))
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
            assert_eq!(
                shortcut(&key, physical, Modifiers::empty()),
                Some(expected)
            );
            assert_eq!(
                digit(physical, Modifiers::empty()),
                Some(expected)
            );
        }
    }

    #[test]
    fn shift_and_other_keys_keep_what_they_type() {
        let physical = Physical::Code(Code::Digit1);
        assert_eq!(digit(physical, Modifiers::SHIFT), None);
        let shortcut = |typed: &str, code, modifiers| {
            shortcut(
                &Key::Character(typed.into()),
                Physical::Code(code),
                modifiers,
            )
        };
        assert_eq!(
            shortcut("!", Code::Digit1, Modifiers::SHIFT),
            Some('!')
        );
        assert_eq!(
            shortcut("2", Code::Numpad2, Modifiers::empty()),
            Some('2')
        );
        assert_eq!(
            shortcut("พ", Code::KeyR, Modifiers::empty()),
            Some('r')
        );
    }
}
