//! Test helpers that hold a panel's cheat sheet rows to its key handler.

use std::fmt::Debug;

use iced::keyboard::key::Named;
use iced::keyboard::{Key, Modifiers};

use super::Keys;

type Press = (Key, Modifiers);

fn character(c: char) -> Key {
    Key::Character(
        c.to_ascii_lowercase()
            .to_string()
            .into(),
    )
}

/// The presses a row's chips stand for.
fn presses(chips: &[&str]) -> Vec<Press> {
    let (last, modifiers) = chips
        .split_last()
        .expect("a row has keys");
    let modifiers = modifiers
        .iter()
        .fold(Modifiers::empty(), |all, chip| {
            all | match *chip {
                "Ctrl" => Modifiers::CTRL,
                "Shift" => Modifiers::SHIFT,
                "Alt" => Modifiers::ALT,
                other => panic!("unknown modifier chip {other}"),
            }
        });
    let keys: Vec<Key> = if *last == "Arrows" {
        [Named::ArrowLeft, Named::ArrowRight, Named::ArrowUp, Named::ArrowDown]
            .map(Key::Named)
            .into()
    } else if let Some((first, end)) = last.split_once('–') {
        let order = "1234567890";
        let from = order.find(first).expect("a digit");
        let to = order.find(end).expect("a digit");
        order[from..=to]
            .chars()
            .map(character)
            .collect()
    } else {
        last.split([' ', '/'])
            .filter(|part| !part.is_empty())
            .map(|part| match part {
                "↑" => Key::Named(Named::ArrowUp),
                "↓" => Key::Named(Named::ArrowDown),
                "←" => Key::Named(Named::ArrowLeft),
                "→" => Key::Named(Named::ArrowRight),
                "Enter" => Key::Named(Named::Enter),
                "Tab" => Key::Named(Named::Tab),
                "Delete" => Key::Named(Named::Delete),
                "Backspace" => Key::Named(Named::Backspace),
                "Esc" => Key::Named(Named::Escape),
                "Space" => Key::Named(Named::Space),
                single => {
                    let mut chars = single.chars();
                    match (chars.next(), chars.next()) {
                        (Some(c), None) => character(c),
                        _ => panic!("unknown key chip {single}"),
                    }
                }
            })
            .collect()
    };
    keys.into_iter()
        .map(|key| (key, modifiers))
        .collect()
}

fn candidates() -> Vec<Press> {
    let named = [
        Named::Enter,
        Named::Tab,
        Named::Delete,
        Named::Backspace,
        Named::Escape,
        Named::Space,
        Named::ArrowUp,
        Named::ArrowDown,
        Named::ArrowLeft,
        Named::ArrowRight,
        Named::Home,
        Named::End,
        Named::PageUp,
        Named::PageDown,
    ]
    .map(Key::Named);
    let modifiers = [Modifiers::empty(), Modifiers::CTRL, Modifiers::SHIFT, Modifiers::ALT];
    named
        .into_iter()
        .chain(
            ('a'..='z')
                .chain('0'..='9')
                .map(character),
        )
        .flat_map(|key| modifiers.map(|modifiers| (key.clone(), modifiers)))
        .collect()
}

/// Every listed press does something, and every press that does something is listed. Handlers
/// ignore extra modifiers, so an unlisted press passes when it does what its bare key does.
/// Rows whose last chip is in `elsewhere` are handled outside `handle`.
pub fn assert_listed<M: Debug>(
    keys: Keys,
    elsewhere: &[&str],
    handle: impl Fn(&Key, Modifiers) -> Option<M>,
) {
    let listed: Vec<Press> = keys
        .iter()
        .flat_map(|(_, chips)| presses(chips))
        .collect();
    for (description, chips) in keys {
        if chips
            .last()
            .is_some_and(|last| elsewhere.contains(last))
        {
            continue;
        }
        for (key, modifiers) in presses(chips) {
            assert!(
                handle(&key, modifiers).is_some(),
                "{description:?} lists {modifiers:?} {key:?}, which does nothing"
            );
        }
    }
    for (key, modifiers) in candidates() {
        let Some(message) = handle(&key, modifiers) else {
            continue;
        };
        if listed.contains(&(key.clone(), modifiers)) {
            continue;
        }
        let bare = listed
            .contains(&(key.clone(), Modifiers::empty()))
            .then(|| handle(&key, Modifiers::empty()))
            .flatten()
            .map(|bare| format!("{bare:?}"));
        assert_eq!(
            bare,
            Some(format!("{message:?}")),
            "{modifiers:?} {key:?} does something but is not listed"
        );
    }
}
