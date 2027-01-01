//! Keys and presses on the keyring prompt, driven through the real widget tree.

use std::assert_matches;
use std::time::{Duration, Instant};

use deskshell_ui::anim::clock;
use iced::advanced::renderer::Headless as _;
use iced::advanced::widget::operation::focusable;
use iced::advanced::{clipboard, mouse};
use iced::futures::StreamExt;
use iced::keyboard::{self, key};
use iced::widget::Id;
use iced::{Event as IcedEvent, Pixels, Point, Size, window};
use iced_test::futures::futures::executor::block_on;
use iced_test::runtime::Action;
use iced_test::runtime::task::into_stream;
use iced_test::runtime::user_interface::{self, UserInterface};

use super::{auth_key, other_field};
use crate::auth::keyring::service::{
    Command as KeyringCommand, Kind, Prompt, State as KeyringState, test_prompt, test_state,
};
use crate::auth::keyring::view::{self as form, CONFIRM_ID, PASSWORD_ID};
use crate::auth::{Auth, Event, Message, Request, Surface, TAKEOVER_GRACE};
use crate::shell::Message as ShellMessage;

struct KeyringSurface {
    auth: Auth,
    theme: deskshell_ui::Theme,
    renderer: iced::Renderer,
    cache: user_interface::Cache,
    focus: Option<&'static str>,
    other_field: bool,
    window: window::Id,
    cursor: mouse::Cursor,
    sent: Vec<KeyringCommand>,
    field_enters: Vec<form::Message>,
    start: Instant,
}

impl KeyringSurface {
    fn new() -> Self {
        let renderer = block_on(iced::Renderer::new(
            deskshell_ui::fonts::PLEX,
            Pixels(16.0),
            Some("tiny-skia"),
        ))
        .expect("a tiny-skia renderer");
        Self {
            auth: Auth::default(),
            theme: deskshell_ui::Theme::default(),
            renderer,
            cache: user_interface::Cache::new(),
            focus: None,
            other_field: false,
            window: window::Id::unique(),
            cursor: mouse::Cursor::Unavailable,
            sent: Vec::new(),
            field_enters: Vec::new(),
            start: Instant::now(),
        }
    }

    fn at(&self, ms: u64) -> Instant {
        self.start + Duration::from_millis(ms)
    }

    fn requests(&mut self, requests: Vec<Request>) {
        for request in requests {
            match request {
                Request::Focus(id) => self.focus = Some(id),
                Request::Keyring(command) => self.sent.push(command),
                Request::OtherField => self.other_field = true,
                _ => {}
            }
        }
    }

    fn prompt(&mut self, prompt: Prompt, generation: u64) {
        let state = kstate(prompt, generation);
        let mut requests = Vec::new();
        self.auth
            .event(Event::Keyring(state), &mut requests);
        self.requests(requests);
    }

    /// The first frame, long enough before 0 that the prompt takes every key and press.
    fn rest(&mut self) {
        self.start -= TAKEOVER_GRACE;
        self.batch(&[], 0);
        self.start += TAKEOVER_GRACE;
    }

    // With the redraw iced_exwlshell adds to every batch.
    fn batch(&mut self, keys: &[IcedEvent], ms: u64) {
        let now = self.at(ms);
        let mut events = keys.to_vec();
        events.push(IcedEvent::Window(window::Event::RedrawRequested(
            now,
        )));
        let size = Size::new(
            Surface::Keyring.width() as f32,
            self.auth.height(Surface::Keyring) as f32,
        );
        let cache = std::mem::replace(&mut self.cache, user_interface::Cache::new());
        let mut messages = Vec::new();
        let statuses = {
            let view = self
                .auth
                .view(Surface::Keyring, &self.theme, 1.0);
            let mut ui = clock::at(now, || {
                UserInterface::build(view, size, cache, &mut self.renderer)
            });
            if let Some(id) = self.focus.take() {
                ui.operate(
                    &self.renderer,
                    &mut focusable::focus::<()>(Id::new(id)),
                );
            }
            if std::mem::take(&mut self.other_field) {
                let mut actions = into_stream(other_field::<()>()).expect("a task");
                while let Some(Action::Widget(mut operation)) = block_on(actions.next()) {
                    ui.operate(&self.renderer, operation.as_mut());
                    let _ = operation.finish();
                }
            }
            let (_, statuses) = clock::at(now, || {
                ui.update(
                    &events,
                    self.cursor,
                    &mut self.renderer,
                    &mut clipboard::Null,
                    &mut messages,
                )
            });
            self.cache = ui.into_cache();
            statuses
        };
        let mut requests = Vec::new();
        for message in messages {
            if let Message::Keyring(
                enter @ (form::Message::PasswordEnter | form::Message::ConfirmEnter),
            ) = &message
            {
                self.field_enters.push(enter.clone());
            }
            self.auth
                .message_at(Surface::Keyring, message, now, &mut requests);
        }
        for (event, status) in events.into_iter().zip(statuses) {
            if let Some(ShellMessage::Auth(_, message)) = auth_key(event, status, self.window) {
                self.auth
                    .message_at(Surface::Keyring, message, now, &mut requests);
            }
        }
        self.requests(requests);
    }

    fn button(&mut self, pressed: bool, at: Point, ms: u64) {
        self.cursor = mouse::Cursor::Available(at);
        let left = mouse::Button::Left;
        self.batch(
            &[IcedEvent::Mouse(if pressed {
                mouse::Event::ButtonPressed(left)
            } else {
                mouse::Event::ButtonReleased(left)
            })],
            ms,
        );
    }

    fn click(&mut self, at: Point, ms: u64) {
        self.button(true, at, ms);
        self.button(false, at, ms + 1);
    }

    fn typed(&self) -> [&str; 2] {
        let keyring = self.auth.keyring();
        [keyring.password(), keyring.confirm()]
    }

    // Unmarked repeats get past `auth_key`, so they test the guard in `Auth`. They come 600 ms after
    // the press and then every 40 ms, as with Hyprland's defaults.
    fn repeats(&mut self, from: u64, until: u64) {
        let mut at = from + 600;
        while at < until {
            self.batch(&[enter(true)], at);
            at += 40;
        }
    }
}

fn enter(pressed: bool) -> IcedEvent {
    named(key::Named::Enter, pressed)
}

pub(super) fn letter(text: &str) -> IcedEvent {
    let key = keyboard::Key::Character(text.into());
    IcedEvent::Keyboard(keyboard::Event::KeyPressed {
        key: key.clone(),
        modified_key: key,
        physical_key: key::Physical::Unidentified(key::NativeCode::Unidentified),
        location: keyboard::Location::Standard,
        modifiers: keyboard::Modifiers::empty(),
        text: Some(text.into()),
        repeat: false,
    })
}

pub(super) fn named(named: key::Named, pressed: bool) -> IcedEvent {
    let key = keyboard::Key::Named(named);
    let physical_key = key::Physical::Unidentified(key::NativeCode::Unidentified);
    IcedEvent::Keyboard(if pressed {
        keyboard::Event::KeyPressed {
            key: key.clone(),
            modified_key: key,
            physical_key,
            location: keyboard::Location::Standard,
            modifiers: keyboard::Modifiers::empty(),
            text: None,
            repeat: false,
        }
    } else {
        keyboard::Event::KeyReleased {
            key: key.clone(),
            modified_key: key,
            physical_key,
            location: keyboard::Location::Standard,
            modifiers: keyboard::Modifiers::empty(),
        }
    })
}

const PASSWORD_FIELD: Point = Point::new(300.0, 110.0);
const CONFIRM_FIELD: Point = Point::new(300.0, 172.0);

fn new_password() -> Prompt {
    Prompt { password_new: true, ..test_prompt(Kind::Password, 0) }
}

#[test]
fn a_held_enter_crosses_from_the_password_field_into_no_submit() {
    let mut surface = KeyringSurface::new();
    surface.prompt(new_password(), 1);
    assert_eq!(surface.focus, Some(PASSWORD_ID));
    surface.rest();
    surface.batch(&[enter(true)], 100);
    assert_eq!(
        surface.focus,
        Some(CONFIRM_ID),
        "Enter in the new password moves on"
    );
    surface.repeats(100, 2000);
    assert!(
        surface
            .field_enters
            .iter()
            .any(|enter| matches!(enter, form::Message::ConfirmEnter)),
        "the repeats reached the confirm field: {:?}",
        surface.field_enters
    );
    assert!(surface.sent.is_empty(), "{:?}", surface.sent);
    surface.batch(&[enter(false)], 2000);
    surface.batch(&[enter(true)], 2200);
    assert_matches!(
        surface.sent.as_slice(),
        [KeyringCommand::Submit { token, .. }] if token.serial == 1,
        "a new press submits the matching fields: {:?}",
        surface.sent
    );
}

// Enter answers a confirm prompt, and a new password prompt takes the surface before the first
// repeat, which comes after the takeover grace. The held key answers nothing there.
#[test]
fn a_held_enter_answers_nothing_on_the_prompt_that_replaces_its_own() {
    let mut surface = KeyringSurface::new();
    surface.prompt(test_prompt(Kind::Confirm, 0), 1);
    surface.rest();
    surface.batch(&[enter(true)], 100);
    assert_matches!(
        surface.sent.as_slice(),
        [KeyringCommand::Submit { token, .. }] if token.serial == 1,
        "{:?}",
        surface.sent
    );
    surface.prompt(new_password(), 2);
    surface.batch(&[], 150);
    surface.repeats(100, 3000);
    assert!(
        !surface.field_enters.is_empty(),
        "the repeats reached the new prompt's fields"
    );
    assert_eq!(surface.sent.len(), 1, "{:?}", surface.sent);
    surface.batch(&[enter(false)], 3000);
    surface.batch(&[enter(true)], 3200);
    assert_eq!(
        surface.focus,
        Some(CONFIRM_ID),
        "a new press acts on the new prompt"
    );
}

/// Bare parts of the card: its corner, beside the title, and its last row.
const BESIDE: [Point; 3] =
    [Point::new(5.0, 60.0), Point::new(400.0, 30.0), Point::new(300.0, 206.0)];

#[test]
fn typing_reaches_the_field_after_a_press_beside_it() {
    for (index, at) in BESIDE.into_iter().enumerate() {
        let mut surface = KeyringSurface::new();
        surface.prompt(test_prompt(Kind::Password, 0), 1);
        surface.rest();
        surface.batch(&[letter("a"), letter("c")], 100);
        surface.batch(&[named(key::Named::ArrowLeft, true)], 150);
        surface.click(at, 200);
        surface.batch(&[letter("b")], 300);
        assert_eq!(
            surface.typed(),
            ["abc", ""],
            "press {index}, and the caret stays"
        );
    }
}

#[test]
fn a_press_beside_the_two_fields_leaves_the_focus_where_it_was() {
    let mut surface = KeyringSurface::new();
    surface.prompt(new_password(), 1);
    surface.rest();
    surface.click(BESIDE[1], 100);
    surface.batch(&[letter("a")], 200);
    surface.batch(&[enter(true), enter(false)], 300);
    surface.batch(&[letter("b")], 400);
    surface.click(BESIDE[0], 500);
    surface.batch(&[letter("c")], 600);
    assert_eq!(surface.typed(), ["a", "bc"]);
    surface.click(PASSWORD_FIELD, 700);
    surface.batch(&[letter("d")], 800);
    assert_eq!(
        surface.typed(),
        ["ad", "bc"],
        "a press in a field moves the focus"
    );
}

/// Types "ac" and puts the caret between the two.
fn type_ac(surface: &mut KeyringSurface, ms: u64) {
    surface.batch(&[letter("a"), letter("c")], ms);
    surface.batch(
        &[named(key::Named::ArrowLeft, true), named(key::Named::ArrowLeft, false)],
        ms + 10,
    );
}

#[test]
fn a_press_beside_the_two_fields_leaves_the_caret_and_the_selection() {
    for (index, at) in BESIDE.into_iter().enumerate() {
        let mut surface = KeyringSurface::new();
        surface.prompt(new_password(), 1);
        surface.rest();
        type_ac(&mut surface, 100);
        surface.click(at, 200);
        surface.batch(&[letter("b")], 300);
        assert_eq!(
            surface.typed(),
            ["abc", ""],
            "press {index} and the caret"
        );
        surface.click(PASSWORD_FIELD, 1000);
        surface.click(PASSWORD_FIELD, 1100);
        surface.click(at, 1200);
        surface.batch(&[letter("x")], 1300);
        assert_eq!(
            surface.typed(),
            ["x", ""],
            "press {index} and the selection"
        );
    }
}

#[test]
fn an_escape_that_did_not_cancel_leaves_the_caret() {
    for prompt in [test_prompt(Kind::Password, 0), new_password()] {
        let mut surface = KeyringSurface::new();
        surface.prompt(test_prompt(Kind::Confirm, 0), 1);
        surface.rest();
        surface.prompt(prompt, 2);
        surface.batch(&[], 100);
        type_ac(&mut surface, 150);
        let escape = |pressed| named(key::Named::Escape, pressed);
        surface.batch(&[escape(true), escape(false)], 200);
        assert!(surface.sent.is_empty(), "too new for a cancel");
        surface.batch(&[letter("b")], 300);
        assert_eq!(surface.typed(), ["abc", ""]);
    }
}

#[test]
fn a_right_press_in_a_field_leaves_the_focus() {
    let mut surface = KeyringSurface::new();
    surface.prompt(new_password(), 1);
    surface.rest();
    type_ac(&mut surface, 100);
    for (ms, at) in [(200, PASSWORD_FIELD), (300, CONFIRM_FIELD)] {
        surface.cursor = mouse::Cursor::Available(at);
        let right = iced::mouse::Button::Right;
        surface.batch(
            &[
                IcedEvent::Mouse(iced::mouse::Event::ButtonPressed(right)),
                IcedEvent::Mouse(iced::mouse::Event::ButtonReleased(right)),
            ],
            ms,
        );
    }
    surface.batch(&[letter("b")], 400);
    assert_eq!(surface.typed(), ["abc", ""]);
}

#[test]
fn a_press_in_a_field_takes_the_focus_off_the_other_one() {
    let mut surface = KeyringSurface::new();
    surface.prompt(new_password(), 1);
    surface.rest();
    // Each at its own place, since two presses in one place select the text.
    for (index, (field, text)) in
        [(CONFIRM_FIELD, "a"), (PASSWORD_FIELD, "b"), (CONFIRM_FIELD, "c"), (CONFIRM_FIELD, "d")]
            .into_iter()
            .enumerate()
    {
        let ms = 1000 * index as u64 + 1000;
        let at = Point::new(field.x + 50.0 * index as f32, field.y);
        surface.click(at, ms);
        surface.batch(&[letter(text)], ms + 100);
    }
    assert_eq!(surface.typed(), ["b", "acd"]);
}

#[test]
fn typing_reaches_the_field_after_an_escape_that_did_not_cancel() {
    for prompt in [test_prompt(Kind::Password, 0), new_password()] {
        let mut surface = KeyringSurface::new();
        surface.prompt(test_prompt(Kind::Confirm, 0), 1);
        surface.rest();
        surface.prompt(prompt, 2);
        surface.batch(&[], 100);
        let escape = |pressed| named(key::Named::Escape, pressed);
        surface.batch(&[escape(true), escape(false)], 200);
        assert!(surface.sent.is_empty(), "too new for a cancel");
        surface.batch(&[letter("a")], 300);
        assert_eq!(surface.typed(), ["a", ""]);
    }
}

#[test]
fn tab_stays_on_the_fields() {
    let tab = |pressed| named(key::Named::Tab, pressed);
    let mut surface = KeyringSurface::new();
    surface.prompt(test_prompt(Kind::Password, 0), 1);
    surface.rest();
    surface.batch(&[tab(true), tab(false)], 100);
    surface.batch(&[letter("a")], 200);
    assert_eq!(surface.typed(), ["a", ""], "one field keeps it");

    let mut surface = KeyringSurface::new();
    surface.prompt(new_password(), 1);
    surface.rest();
    for (ms, text) in [(100, "a"), (200, "b"), (300, "c"), (400, "d")] {
        surface.batch(&[letter(text)], ms);
        surface.batch(&[tab(true), tab(false)], ms + 50);
    }
    assert_eq!(
        surface.typed(),
        ["ac", "bd"],
        "and two take turns"
    );
}

/// The footer's row of the prompt that shows, from its first button to the card's edge.
fn footer(surface: &KeyringSurface) -> impl Iterator<Item = Point> + use<> {
    let y = surface.auth.height(Surface::Keyring) as f32 - 41.0;
    (390..672)
        .step_by(6)
        .map(move |x| Point::new(x as f32, y))
}

/// Prompts that can follow each other with their footers in one row.
fn neighbours() -> [Prompt; 4] {
    let password = Prompt { yubikey_available: true, ..test_prompt(Kind::Password, 0) };
    let pin = Prompt {
        password_fallback: true,
        continue_label: String::from("OK"),
        ..test_prompt(Kind::Password, 0)
    };
    let described = Prompt {
        description: String::from("An application wants access to the keyring"),
        choice_label: String::from("Unlock it at the next login"),
        ..test_prompt(Kind::Yubikey, 0)
    };
    [password.clone(), pin, described, password]
}

#[test]
fn a_press_held_over_a_new_prompt_answers_nothing() {
    let prompts = neighbours();
    for (index, pair) in prompts.windows(2).enumerate() {
        let [first, second] = pair else { unreachable!() };
        let mut surface = KeyringSurface::new();
        surface.prompt(first.clone(), 1);
        surface.rest();
        for at in footer(&surface) {
            let mut surface = KeyringSurface::new();
            surface.prompt(first.clone(), 1);
            surface.rest();
            surface.button(true, at, 1000);
            surface.prompt(second.clone(), 2);
            surface.batch(&[], 1100);
            surface.button(false, at, 2000);
            assert!(
                surface.sent.is_empty(),
                "pair {index} at {at}: {:?}",
                surface.sent
            );
        }
    }
}

#[test]
fn a_press_on_a_prompt_that_is_too_new_answers_nothing() {
    let [first, second, ..] = neighbours();
    let mut surface = KeyringSurface::new();
    surface.prompt(first, 1);
    surface.rest();
    surface.prompt(second, 2);
    surface.batch(&[], 1000);
    let mut sent = 0;
    for at in footer(&surface) {
        surface.button(true, at, 1399);
        surface.button(false, at, 1500);
        assert!(
            surface.sent.is_empty(),
            "at {at}: {:?}",
            surface.sent
        );
        surface.button(true, at, 1400);
        surface.button(false, at, 1500);
        sent += surface.sent.drain(..).count();
    }
    assert!(sent > 0, "and it answers after the grace");
}

fn kstate(prompt: Prompt, serial: u64) -> KeyringState {
    let token = test_prompt(prompt.kind, serial).token;
    test_state(Prompt { token, ..prompt })
}

fn moved(event: window::Event) -> IcedEvent {
    IcedEvent::Window(event)
}

#[test]
fn an_enter_released_while_a_window_has_the_keyboard_is_no_repeat_later() {
    let mut surface = KeyringSurface::new();
    surface.prompt(new_password(), 1);
    surface.rest();
    surface.batch(&[enter(true)], 100);
    assert_eq!(surface.focus, Some(CONFIRM_ID));
    surface.batch(&[moved(window::Event::Unfocused)], 150);
    surface.batch(&[moved(window::Event::Focused)], 250);
    assert!(surface.sent.is_empty(), "{:?}", surface.sent);
    surface.batch(&[enter(true)], 400);
    assert_eq!(surface.sent.len(), 1, "{:?}", surface.sent);
}

#[test]
fn a_key_still_down_when_the_keyboard_comes_back_acts_once() {
    for (key, answers) in [(key::Named::Enter, "submit"), (key::Named::Escape, "cancel")] {
        let mut surface = KeyringSurface::new();
        surface.prompt(test_prompt(Kind::Confirm, 0), 1);
        surface.rest();
        surface.batch(&[named(key, true)], 100);
        assert_eq!(surface.sent.len(), 1, "{answers}");
        surface.batch(
            &[named(key, true), moved(window::Event::Unfocused)],
            700,
        );
        surface.batch(&[moved(window::Event::Focused)], 800);
        surface.batch(&[named(key, false)], 900);
        assert_eq!(
            surface.sent.len(),
            1,
            "no second {answers} from the repeat before the leave or the release after it"
        );
        surface.batch(&[named(key, true)], 1000);
        assert_eq!(surface.sent.len(), 2, "a new press");
    }
}
