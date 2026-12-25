//! The lock view: wallpaper, clock, avatar, PIN field, touch view, chips and power buttons.

use deskshell_auth::faillock::{Config, Locked, Status};
use deskshell_auth::flow::View;
use deskshell_ui::fade_through::inked;
use deskshell_ui::lock::{
    FieldLook, fade, lock_chip, offset_top, on_input, round_button, status_line, touch_ring,
};
use deskshell_ui::theme::dim;
use deskshell_ui::{Picture, Theme, avatar, card_edge, fade_through, pin_field, primed, shake};
use iced::alignment::{Horizontal, Vertical};
use iced::font::Weight;
use iced::widget::{Space, column, container, image, row, stack, text};
use iced::{Alignment, Background, Color, ContentFit, Element, Length};

use crate::app::{Lock, Message, Power, key_input};
use crate::polls::{self, Remaining};
use crate::{clock, probe};

pub const BACKDROP: Color = Color::from_rgb8(0x0d, 0x0e, 0x14);
const SCRIM: Color = Color::from_rgba8(0x0d, 0x0e, 0x14, 0x59 as f32 / 255.0);
const MARGIN: f32 = 64.0;
const CONTENT_WIDTH: f32 = 560.0;
const CONTENT_HEIGHT: f32 = 260.0;
/// The touch view, the taller step.
const STEP_HEIGHT: f32 = 198.0;
const THAI_WARNING: &str = "Thai layout · PIN needs EN (Super+Space)";

/// Made when the faillock state changes, so the view only borrows them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Texts {
    pub attempts: String,
    pub wrong: String,
    pub locked_placeholder: String,
    pub locked_status: String,
}

impl Texts {
    pub fn new(status: &Status, config: &Config, now: u64) -> Self {
        let attempts = match status.attempts_left {
            Some(left) if left > 0 => {
                let plural = if left == 1 { "" } else { "s" };
                // Seconds under a minute, because rounding to minutes reads "0 min" under 30 s.
                match config.unlock_time {
                    0 => format!("{left} attempt{plural} left before a lockout"),
                    seconds @ 1..60 => {
                        format!("{left} attempt{plural} left before a {seconds} s lockout")
                    }
                    seconds => {
                        let minutes = (seconds as f64 / 60.0).round();
                        format!("{left} attempt{plural} left before a {minutes} min lockout")
                    }
                }
            }
            _ => String::new(),
        };
        let wrong = if attempts.is_empty() {
            String::from("Check the PIN and touch the key")
        } else {
            format!("Check the PIN and touch the key · {attempts}")
        };
        let (locked_placeholder, locked_status) = match status.locked {
            Some(Locked::Permanent) => (
                String::from("Locked"),
                String::from("Too many failed attempts · run faillock --reset from a TTY"),
            ),
            Some(Locked::Until(until)) => {
                let remaining = match polls::remaining(until, now) {
                    Remaining::Seconds(seconds) => format!("in {seconds} s"),
                    Remaining::Minutes(minutes) => format!("in {minutes} min"),
                };
                (
                    format!("Locked until {}", clock::time_of(until)),
                    format!("Too many failed attempts · try again {remaining}"),
                )
            }
            None => (String::new(), String::new()),
        };
        Self { attempts, wrong, locked_placeholder, locked_status }
    }
}

fn field_look<'a>(theme: &Theme, view: View, texts: &'a Texts) -> (FieldLook<'a>, f32) {
    let colors = &theme.colors;
    let plain = FieldLook {
        icon: "passkey",
        icon_color: colors.text_muted,
        border: card_edge(theme),
        placeholder: "",
        placeholder_color: colors.text_muted,
    };
    match view {
        View::Idle => (
            FieldLook { placeholder: "Type your PIN", ..plain },
            1.0,
        ),
        View::Typing => (
            FieldLook { icon_color: colors.tint, border: dim(colors.tint, 0.6), ..plain },
            1.0,
        ),
        // Under the touch view it only fades out, with the PIN on its way.
        View::Checking | View::Touch => (
            FieldLook { placeholder: "Checking…", ..plain },
            1.0,
        ),
        View::Wrong => (
            FieldLook {
                icon: "error",
                icon_color: colors.danger,
                border: colors.danger,
                placeholder: "That didn't work, try again",
                ..plain
            },
            1.0,
        ),
        View::LockedOut => (
            FieldLook {
                icon: "lock_clock",
                icon_color: colors.danger,
                placeholder: &texts.locked_placeholder,
                ..plain
            },
            0.7,
        ),
        View::NoKey => (plain, 0.0),
    }
}

fn status<'a>(
    theme: &Theme,
    view: View,
    failed: bool,
    texts: &'a Texts,
) -> (&'static str, Color, &'a str, Color) {
    let colors = &theme.colors;
    match view {
        View::Typing if failed && !texts.attempts.is_empty() => (
            "warning",
            colors.danger,
            &texts.attempts,
            colors.danger,
        ),
        View::Typing => (
            "keyboard_return",
            colors.text_secondary,
            "Enter to unlock · Esc to clear",
            colors.text_secondary,
        ),
        View::Checking | View::Touch => (
            "hourglass_top",
            colors.text_secondary,
            "Checking with your YubiKey…",
            colors.text_secondary,
        ),
        View::Wrong => (
            "warning",
            colors.danger,
            &texts.wrong,
            colors.danger,
        ),
        View::LockedOut => (
            "schedule",
            colors.danger,
            &texts.locked_status,
            colors.danger,
        ),
        View::Idle | View::NoKey => (
            "check_circle",
            colors.success,
            "YubiKey connected",
            colors.text_secondary,
        ),
    }
}

pub fn view(lock: &Lock) -> Element<'_, Message> {
    let theme = &lock.theme;
    let colors = &theme.colors;
    let mut layers: Vec<Element<'_, Message>> = Vec::with_capacity(8);
    if let Some(handle) = &lock.wallpaper {
        layers.push(
            Picture::new(
                handle,
                image(handle)
                    .content_fit(ContentFit::Cover)
                    .width(Length::Fill)
                    .height(Length::Fill),
            )
            .into(),
        );
    }
    layers.push(
        container(Space::new())
            .width(Length::Fill)
            .height(Length::Fill)
            .style(|_| container::Style {
                background: Some(Background::Color(SCRIM)),
                ..container::Style::default()
            })
            .into(),
    );
    layers.push(center(lock));
    if let Some(count) = &lock.notifications {
        layers.push(corner(
            lock_chip(theme, count)
                .symbol("notifications")
                .color(colors.text_primary)
                .bold(true),
            Horizontal::Left,
        ));
    }
    if !lock.driver.english_layout() {
        layers.push(corner(
            lock_chip(theme, THAI_WARNING)
                .symbol("warning")
                .color(colors.warning),
            Horizontal::Center,
        ));
    }
    layers.push(corner(
        row![
            round_button(
                theme,
                "bedtime",
                Some(Message::Power(Power::Suspend))
            ),
            round_button(
                theme,
                "restart_alt",
                Some(Message::Power(Power::Reboot))
            ),
            round_button(
                theme,
                "power_settings_new",
                Some(Message::Power(Power::Poweroff)),
            ),
        ]
        .spacing(12),
        Horizontal::Right,
    ));
    if probe::enabled() {
        layers.push(probe::probe());
    }
    on_input(primed(fade(stack(layers), BACKDROP)), key_input)
}

fn center(lock: &Lock) -> Element<'_, Message> {
    let theme = &lock.theme;
    let flow = lock.driver.flow();
    let steps = fade_through(flow.view() == View::Touch, |touching| {
        if touching { touch_step(theme) } else { pin_step(lock) }
    })
    .still(flow.pin_len() > 0);
    offset_top(
        theme,
        text(&lock.clock.date)
            .font(theme.font(Weight::Medium))
            .size(26)
            .color(theme.colors.text_secondary),
        &lock.clock.time,
        container(steps)
            .width(CONTENT_WIDTH)
            .height(CONTENT_HEIGHT),
        STEP_HEIGHT,
    )
    .into()
}

fn pin_step(lock: &Lock) -> Element<'_, Message> {
    let theme = &lock.theme;
    let flow = lock.driver.flow();
    let view = flow.view();
    let (look, opacity) = field_look(theme, view, &lock.texts);
    let field = pin_field(theme, look, flow.pin_len())
        .caret(flow.can_type() && flow.pin_len() > 0)
        .on_submit((view == View::Typing).then_some(Message::Submit(flow.pin_revision())))
        .revision(flow.pin_revision())
        .opacity(opacity)
        .key_missing(view == View::NoKey)
        .width(CONTENT_WIDTH);
    let (symbol, icon_color, label, color) = status(theme, view, flow.failed(), &lock.texts);
    // No fade, so the line keeps its place.
    let shown = if view == View::NoKey { 0.0 } else { 1.0 };
    column![
        avatar(theme, lock.avatar.as_ref())
            .size(70.0)
            .ring(true)
            .initial(lock.initial),
        shake(field, lock.failure.at()).scale_factor(lock.scale_factor),
        status_line(
            theme,
            symbol,
            dim(icon_color, shown),
            label,
            dim(color, shown),
        ),
    ]
    .spacing(18)
    .width(CONTENT_WIDTH)
    .align_x(Alignment::Center)
    .into()
}

fn touch_step(theme: &Theme) -> Element<'_, Message> {
    let colors = &theme.colors;
    column![
        touch_ring(theme),
        Space::new().height(18),
        text("Touch your YubiKey")
            .font(theme.font(Weight::Semibold))
            .size(24)
            .style(inked(colors.text_primary)),
        Space::new().height(4),
        text("Tap the key's contact when it blinks")
            .font(theme.font(Weight::Normal))
            .size(16)
            .style(inked(colors.text_secondary)),
    ]
    .width(CONTENT_WIDTH)
    .align_x(Alignment::Center)
    .into()
}

fn corner<'a>(content: impl Into<Element<'a, Message>>, side: Horizontal) -> Element<'a, Message> {
    let padding = match side {
        Horizontal::Left => [0.0, 0.0, MARGIN, MARGIN],
        Horizontal::Center => [0.0, 0.0, MARGIN, 0.0],
        Horizontal::Right => [0.0, MARGIN, MARGIN, 0.0],
    };
    container(content)
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(side)
        .align_y(Vertical::Bottom)
        .padding(iced::Padding {
            top: padding[0],
            right: padding[1],
            bottom: padding[2],
            left: padding[3],
        })
        .into()
}

#[cfg(test)]
mod motion;

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::hash::Hasher as _;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use deskshell_auth::flow::{Event as FlowEvent, Light};
    use deskshell_auth::touch::TouchState;
    use deskshell_auth::worker::{Outcome, ToParent};
    use deskshell_ui::lock::size;
    use iced::advanced::renderer::Headless;
    use iced::advanced::subscription::{self, Hasher, Recipe, into_recipes};
    use iced::advanced::widget::Tree;
    use iced::advanced::{Layout, Shell, clipboard, layout, mouse};
    use iced::futures::stream::{self, BoxStream};
    use iced::futures::{FutureExt, StreamExt};
    use iced::keyboard::{self, Key, key::Named};
    use iced::{Pixels, Point, Rectangle, Size, event, window};
    use tokio::sync::{mpsc, watch};

    use super::*;
    use crate::app::{Boot, KeyInput};
    use crate::attempt::Attempts;
    use crate::curtain::Curtain;
    use crate::driver::{Effect, Input, UnlockToken};
    use crate::polls::Feed;

    fn faillock_status(attempts_left: Option<u32>, locked: Option<Locked>) -> Status {
        Status { known: true, failures: 0, attempts_left, locked }
    }

    #[test]
    fn attempt_texts_match_qs() {
        let config = Config::default();
        let texts = Texts::new(&faillock_status(Some(2), None), &config, 0);
        assert_eq!(
            texts.attempts,
            "2 attempts left before a 10 min lockout"
        );
        assert_eq!(
            texts.wrong,
            "Check the PIN and touch the key · 2 attempts left before a 10 min lockout"
        );
        let one = Texts::new(&faillock_status(Some(1), None), &config, 0);
        assert_eq!(
            one.attempts,
            "1 attempt left before a 10 min lockout"
        );
        let none = Texts::new(&faillock_status(Some(0), None), &config, 0);
        assert_eq!(none.attempts, "");
        assert_eq!(none.wrong, "Check the PIN and touch the key");
        let unknown = Texts::new(&Status::default(), &config, 0);
        assert_eq!(unknown.attempts, "");
        let never = Config { unlock_time: 0, ..Config::default() };
        assert_eq!(
            Texts::new(&faillock_status(Some(3), None), &never, 0).attempts,
            "3 attempts left before a lockout"
        );
        let short = Config { unlock_time: 20, ..Config::default() };
        assert_eq!(
            Texts::new(&faillock_status(Some(3), None), &short, 0).attempts,
            "3 attempts left before a 20 s lockout"
        );
        let odd = Config { unlock_time: 90, ..Config::default() };
        assert_eq!(
            Texts::new(&faillock_status(Some(1), None), &odd, 0).attempts,
            "1 attempt left before a 2 min lockout"
        );
    }

    #[test]
    fn lockout_texts_match_qs() {
        let config = Config::default();
        let texts = Texts::new(
            &faillock_status(Some(0), Some(Locked::Until(1_000))),
            &config,
            941,
        );
        assert_eq!(
            texts.locked_status,
            "Too many failed attempts · try again in 59 s"
        );
        assert!(
            texts
                .locked_placeholder
                .starts_with("Locked until ")
        );
        let texts = Texts::new(
            &faillock_status(Some(0), Some(Locked::Until(1_000))),
            &config,
            400,
        );
        assert_eq!(
            texts.locked_status,
            "Too many failed attempts · try again in 10 min"
        );
        let texts = Texts::new(
            &faillock_status(Some(0), Some(Locked::Permanent)),
            &config,
            0,
        );
        assert_eq!(texts.locked_placeholder, "Locked");
        assert_eq!(
            texts.locked_status,
            "Too many failed attempts · run faillock --reset from a TTY"
        );
    }

    #[test]
    fn each_view_has_the_qs_look() {
        let theme = Theme::default();
        let colors = &theme.colors;
        let texts = Texts::new(
            &faillock_status(Some(2), Some(Locked::Until(1_000))),
            &Config::default(),
            0,
        );
        let (idle, opacity) = field_look(&theme, View::Idle, &texts);
        assert_eq!(
            (idle.placeholder, opacity),
            ("Type your PIN", 1.0)
        );
        let (typing, _) = field_look(&theme, View::Typing, &texts);
        assert_eq!(typing.border, dim(colors.tint, 0.6));
        let (wrong, _) = field_look(&theme, View::Wrong, &texts);
        assert_eq!(
            (wrong.icon, wrong.border),
            ("error", colors.danger)
        );
        let (locked, opacity) = field_look(&theme, View::LockedOut, &texts);
        assert_eq!((locked.icon, opacity), ("lock_clock", 0.7));
        assert_eq!(field_look(&theme, View::NoKey, &texts).1, 0.0);

        assert_eq!(
            status(&theme, View::Typing, true, &texts).2,
            "2 attempts left before a 10 min lockout"
        );
        assert_eq!(
            status(&theme, View::Typing, false, &texts).2,
            "Enter to unlock · Esc to clear"
        );
        let idle = status(&theme, View::Idle, false, &texts);
        assert_eq!(
            (idle.0, idle.1, idle.2),
            (
                "check_circle",
                colors.success,
                "YubiKey connected"
            )
        );
    }

    const WINDOW: Size = Size::new(1920.0, 1080.0);

    struct Screen {
        lock: Lock,
        renderer: iced::Renderer,
        tree: Tree,
        _runtime: tokio::runtime::Runtime,
    }

    impl Screen {
        fn new() -> Self {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .build()
                .expect("a runtime");
            let renderer = runtime
                .block_on(iced::Renderer::new(
                    deskshell_ui::fonts::PLEX,
                    Pixels(16.0),
                    Some("tiny-skia"),
                ))
                .expect("a tiny-skia renderer");
            let (_, shell_events) = iced_exwlshell::shell::channel();
            let (reports_sender, reports) = mpsc::unbounded_channel();
            let user = String::from("alice");
            let lock = Lock::new(Boot {
                theme: Theme::default(),
                shell_events,
                faillock: polls::Faillock { config: Config::default(), user: user.clone() },
                touch: Feed::new(watch::channel(TouchState::default()).1),
                hypr: None,
                attempts: Attempts::new(runtime.handle().clone(), None, reports_sender),
                reports: Feed::new(reports),
                user,
                started: Instant::now(),
            });
            Self { lock, renderer, tree: Tree::empty(), _runtime: runtime }
        }

        fn flow(&mut self, event: FlowEvent) -> Vec<Effect> {
            self.lock.handle(Input::Flow(event))
        }

        fn update(
            &mut self,
            events: &[iced::Event],
            at: Point,
        ) -> (Vec<Message>, mouse::Interaction) {
            let mut root = view(&self.lock);
            self.tree.diff(root.as_widget());
            let node = root.as_widget_mut().layout(
                &mut self.tree,
                &self.renderer,
                &layout::Limits::new(Size::ZERO, WINDOW),
            );
            let cursor = mouse::Cursor::Available(at);
            let viewport = Rectangle::with_size(WINDOW);
            let mut messages = Vec::new();
            for event in events {
                let mut shell = Shell::new(&mut messages);
                root.as_widget_mut().update(
                    &mut self.tree,
                    event,
                    Layout::new(&node),
                    cursor,
                    &self.renderer,
                    &mut clipboard::Null,
                    &mut shell,
                    &viewport,
                );
            }
            let interaction = root.as_widget().mouse_interaction(
                &self.tree,
                Layout::new(&node),
                cursor,
                &viewport,
                &self.renderer,
            );
            (messages, interaction)
        }

        fn feed(&mut self, events: &[iced::Event], at: Point) -> Vec<Message> {
            self.update(events, at).0
        }

        /// One dispatch of the toolkit: the widgets see the whole batch, then the messages run.
        fn dispatch(&mut self, events: &[iced::Event], at: Point) {
            for message in self.feed(events, at) {
                let _ = self.lock.update(message);
            }
        }

        /// What PAM gets for a PIN that was sent, or nothing when none was.
        fn sent(&mut self) -> Option<String> {
            let effects = self.flow(FlowEvent::KeyChecked(true));
            let [Effect::StartPam { attempt }] = effects[..] else {
                return None;
            };
            let prompt =
                ToParent::Prompt { echo: false, text: String::from("Please enter the PIN: ") };
            let effects = self.flow(FlowEvent::Worker { attempt, message: prompt });
            let [Effect::Answer { secret, .. }] = &effects[..] else {
                panic!("expected Answer, got {effects:?}");
            };
            Some(String::from_utf8_lossy(secret.as_bytes()).into_owned())
        }

        /// The middle of the submit arrow, found by its pointer cursor along its column.
        fn arrow(&mut self) -> Point {
            let x = WINDOW.width / 2.0 + CONTENT_WIDTH / 2.0 - size::FIELD_HEIGHT / 2.0;
            let rows: Vec<f32> = (0..WINDOW.height as u32)
                .map(|y| y as f32 + 0.5)
                .filter(|&y| {
                    let at = Point::new(x, y);
                    self.update(&[moved(at)], at).1 == mouse::Interaction::Pointer
                })
                .collect();
            let (Some(first), Some(last)) = (rows.first(), rows.last()) else {
                panic!("no submit arrow at x = {x}");
            };
            Point::new(x, (first + last) / 2.0)
        }
    }

    fn moved(position: Point) -> iced::Event {
        iced::Event::Mouse(mouse::Event::CursorMoved { position })
    }

    fn press() -> iced::Event {
        iced::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
    }

    fn release() -> iced::Event {
        iced::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
    }

    fn pressed(key: Key, text: Option<&str>) -> iced::Event {
        iced::Event::Keyboard(keyboard::Event::KeyPressed {
            modified_key: key.clone(),
            key,
            physical_key: keyboard::key::Physical::Unidentified(
                keyboard::key::NativeCode::Unidentified,
            ),
            location: keyboard::Location::Standard,
            modifiers: keyboard::Modifiers::empty(),
            text: text.map(Into::into),
            repeat: false,
        })
    }

    /// A press and the repeats of a key that stays down.
    fn held(key: Key, text: Option<&str>) -> Vec<iced::Event> {
        let mut events = vec![pressed(key, text); 10];
        for event in &mut events[1..] {
            let iced::Event::Keyboard(keyboard::Event::KeyPressed { repeat, .. }) = event else {
                unreachable!()
            };
            *repeat = true;
        }
        events
    }

    fn typed(text: &str) -> Vec<iced::Event> {
        text.chars()
            .map(|c| c.to_string())
            .map(|c| pressed(Key::Character(c.as_str().into()), Some(&c)))
            .collect()
    }

    fn submits(messages: &[Message]) -> bool {
        messages
            .iter()
            .any(|message| matches!(message, Message::Submit(_)))
    }

    #[test]
    fn a_submit_press_does_not_outlive_its_pin() {
        let mut screen = Screen::new();
        screen.flow(FlowEvent::Type('1'));
        let arrow = screen.arrow();
        let elsewhere = Point::new(WINDOW.width / 2.0, WINDOW.height - MARGIN);

        let mut messages = screen.feed(&[moved(arrow), press()], arrow);
        screen.flow(FlowEvent::Clear);
        messages.extend(screen.feed(&[], arrow));
        screen.flow(FlowEvent::Type('2'));
        messages.extend(screen.feed(&[release()], arrow));
        assert!(
            !submits(&messages),
            "a press from before a clear submitted: {messages:?}"
        );

        screen.flow(FlowEvent::Type('2'));
        let mut messages = screen.feed(&[moved(arrow), press()], arrow);
        screen.flow(FlowEvent::Backspace);
        messages.extend(screen.feed(&[], arrow));
        screen.flow(FlowEvent::Type('3'));
        messages.extend(screen.feed(&[release()], arrow));
        assert!(
            !submits(&messages),
            "a press from before a backspace submitted: {messages:?}"
        );

        let mut messages = screen.feed(&[moved(arrow), press()], arrow);
        screen.flow(FlowEvent::Submit);
        messages.extend(screen.feed(&[], arrow));
        let effects = screen.flow(FlowEvent::KeyChecked(true));
        let [Effect::StartPam { attempt }] = effects[..] else {
            panic!("expected StartPam, got {effects:?}");
        };
        let worker = |message| FlowEvent::Worker { attempt, message };
        screen.flow(worker(ToParent::Prompt {
            echo: false,
            text: String::from("Please enter the PIN: "),
        }));
        screen.flow(worker(ToParent::Info(String::from(
            "Please touch the FIDO authenticator.",
        ))));
        assert_eq!(screen.lock.driver.flow().view(), View::Touch);
        messages.extend(screen.feed(&[release()], arrow));
        screen.flow(worker(ToParent::Done(Outcome::Failure {
            code: 7,
            message: String::from("Authentication failure"),
        })));
        screen.flow(FlowEvent::Type('3'));
        messages.extend(screen.feed(&[moved(elsewhere), press()], elsewhere));
        messages.extend(screen.feed(&[moved(arrow), release()], arrow));
        assert!(
            !submits(&messages),
            "a press from before a sign-in submitted: {messages:?}"
        );
        assert!(
            submits(&screen.feed(&[press(), release()], arrow)),
            "a fresh click still submits"
        );
    }

    #[test]
    fn a_submit_press_does_not_outlive_its_pin_in_one_batch() {
        let mut screen = Screen::new();
        screen.flow(FlowEvent::Type('1'));
        let arrow = screen.arrow();

        let mut messages = screen.feed(&[moved(arrow), press()], arrow);
        screen.flow(FlowEvent::Clear);
        screen.flow(FlowEvent::Type('2'));
        messages.extend(screen.feed(&[release()], arrow));
        assert!(
            !submits(&messages),
            "a press from before a clear submitted: {messages:?}"
        );

        screen.flow(FlowEvent::Type('2'));
        let mut messages = screen.feed(&[moved(arrow), press()], arrow);
        screen.flow(FlowEvent::Backspace);
        screen.flow(FlowEvent::Type('3'));
        messages.extend(screen.feed(&[release()], arrow));
        assert!(
            !submits(&messages),
            "a press from before a backspace submitted: {messages:?}"
        );

        let mut messages = screen.feed(&[moved(arrow), press()], arrow);
        screen.flow(FlowEvent::Submit);
        let effects = screen.flow(FlowEvent::KeyChecked(true));
        let [Effect::StartPam { attempt }] = effects[..] else {
            panic!("expected StartPam, got {effects:?}");
        };
        screen.flow(FlowEvent::Worker {
            attempt,
            message: ToParent::Done(Outcome::Failure {
                code: 7,
                message: String::from("Authentication failure"),
            }),
        });
        screen.flow(FlowEvent::Type('3'));
        messages.extend(screen.feed(&[release()], arrow));
        assert!(
            !submits(&messages),
            "a press from before a sign-in submitted: {messages:?}"
        );
        assert!(
            submits(&screen.feed(&[press(), release()], arrow)),
            "a fresh click still submits"
        );
    }

    /// The unlock's proof, through a whole attempt that PAM accepts.
    fn accepted(screen: &mut Screen) -> UnlockToken {
        screen.flow(FlowEvent::Type('1'));
        screen.flow(FlowEvent::Submit);
        let effects = screen.flow(FlowEvent::KeyChecked(true));
        let [Effect::StartPam { attempt }] = effects[..] else {
            panic!("expected StartPam, got {effects:?}");
        };
        screen.flow(FlowEvent::Worker { attempt, message: ToParent::Done(Outcome::Success) });
        let effects = screen
            .lock
            .handle(Input::Finished { attempt, outcome: Outcome::Success });
        match effects.into_iter().next() {
            Some(Effect::Unlock { token, .. }) => token,
            other => panic!("expected Unlock, got {other:?}"),
        }
    }

    #[test]
    fn the_end_of_the_wait_for_a_curtain_unlocks_once_and_only_with_a_proof() {
        let mut screen = Screen::new();
        assert_eq!(
            screen
                .lock
                .update(Message::Leave)
                .units(),
            0
        );
        assert_eq!(
            screen
                .lock
                .update(Message::Pictures(Vec::new()))
                .units(),
            0
        );

        let token = accepted(&mut screen);
        screen.lock.curtain = Some(Curtain::stuck());
        // No window has a picture, so what is left is the clock.
        assert!(screen.lock.leave(token).units() > 0);
        assert_eq!(
            screen
                .lock
                .update(Message::Leave)
                .units(),
            1
        );
        assert_eq!(
            screen
                .lock
                .update(Message::Leave)
                .units(),
            0
        );
    }

    #[test]
    fn an_unlock_with_no_curtain_waits_for_nothing() {
        let mut screen = Screen::new();
        let token = accepted(&mut screen);
        assert_eq!(screen.lock.leave(token).units(), 1);
        assert_eq!(
            screen
                .lock
                .update(Message::Leave)
                .units(),
            0
        );
    }

    #[test]
    fn a_click_queued_behind_a_retype_does_not_submit_it() {
        let mut screen = Screen::new();
        let _ = screen
            .lock
            .update(Message::Key(KeyInput::Char('1')));
        let arrow = screen.arrow();
        let clicked = screen.feed(&[moved(arrow), press(), release()], arrow);
        assert!(submits(&clicked));
        let queued = [Message::Key(KeyInput::Clear), Message::Key(KeyInput::Char('2'))];
        for message in queued.into_iter().chain(clicked) {
            let _ = screen.lock.update(message);
        }
        assert_eq!(
            screen.lock.driver.flow().pin_len(),
            1,
            "the click submitted the retyped PIN"
        );
        for message in screen.feed(&[press(), release()], arrow) {
            let _ = screen.lock.update(message);
        }
        assert_eq!(
            screen.lock.driver.flow().pin_len(),
            0,
            "a fresh click still submits"
        );
    }

    #[test]
    fn a_click_after_digits_sends_them_all() {
        for before in ["", "123"] {
            let mut screen = Screen::new();
            screen.flow(FlowEvent::Type('1'));
            let arrow = screen.arrow();
            screen.flow(FlowEvent::Clear);
            screen.dispatch(&typed(before), arrow);
            // One read of the socket. exwlshellev hands the click out after the digits.
            screen.dispatch(&typed("456"), arrow);
            screen.dispatch(&[press(), release()], arrow);
            assert_eq!(
                screen.sent(),
                Some(format!("{before}456")),
                "after {before:?}"
            );
        }
    }

    #[test]
    fn digits_after_a_click_in_one_batch_do_not_join_its_pin() {
        let mut screen = Screen::new();
        screen.flow(FlowEvent::Type('1'));
        let arrow = screen.arrow();
        let mut batch = vec![press(), release()];
        batch.extend(typed("23"));
        let messages = screen.feed(&batch, arrow);
        assert!(
            matches!(
                messages[..],
                [
                    Message::Submit(_),
                    Message::Key(KeyInput::Char('2')),
                    Message::Key(KeyInput::Char('3'))
                ]
            ),
            "{messages:?}"
        );
        for message in messages {
            let _ = screen.lock.update(message);
        }
        assert_eq!(screen.sent().as_deref(), Some("1"));
    }

    #[test]
    fn a_held_key_types_one_digit_and_only_backspace_repeats() {
        let nowhere = Point::new(-1.0, -1.0);
        let mut screen = Screen::new();
        screen.dispatch(
            &held(Key::Character("1".into()), Some("1")),
            nowhere,
        );
        assert_eq!(screen.lock.driver.flow().pin_len(), 1);
        screen.dispatch(&typed("23456"), nowhere);
        screen.dispatch(&held(Key::Named(Named::Backspace), None), nowhere);
        assert_eq!(screen.lock.driver.flow().pin_len(), 0);
    }

    /// The waking key and the PIN after it, and the PIN typed into the dark, both reach PAM whole.
    #[test]
    fn the_key_that_wakes_the_display_stays_out_of_the_pin() {
        let nowhere = Point::new(-1.0, -1.0);
        for waking in [
            pressed(Key::Named(Named::Space), Some(" ")),
            pressed(Key::Character("a".into()), Some("a")),
            pressed(Key::Named(Named::Enter), None),
            pressed(Key::Character("1".into()), Some("1")),
        ] {
            let mut screen = Screen::new();
            let _ = screen
                .lock
                .update(Message::Display(Light::On));
            screen.dispatch(&typed("99"), nowhere);
            let _ = screen
                .lock
                .update(Message::Display(Light::Off));
            let digit = waking == pressed(Key::Character("1".into()), Some("1"));
            screen.dispatch(std::slice::from_ref(&waking), nowhere);
            let _ = screen
                .lock
                .update(Message::Display(Light::On));
            screen.dispatch(
                &typed(if digit { "23456" } else { "123456" }),
                nowhere,
            );
            screen.dispatch(
                &[pressed(Key::Named(Named::Enter), None)],
                nowhere,
            );
            assert_eq!(
                screen.sent().as_deref(),
                Some("123456"),
                "{waking:?}"
            );
        }
    }

    /// The one subscription that the lock has only for a typed PIN. As in iced's tracker it goes on
    /// while its id stays and ends when the id is gone.
    struct Timer {
        at_rest: HashSet<u64>,
        running: Option<(u64, BoxStream<'static, Message>)>,
    }

    impl Timer {
        fn new(empty: &Lock) -> Self {
            let at_rest = into_recipes(empty.subscription())
                .iter()
                .map(|recipe| Self::id(recipe.as_ref()))
                .collect();
            Self { at_rest, running: None }
        }

        fn id(recipe: &dyn Recipe<Output = Message>) -> u64 {
            let mut hasher = Hasher::default();
            recipe.hash(&mut hasher);
            hasher.finish()
        }

        /// What the toolkit does after every update. Returns whether a timer runs.
        fn track(&mut self, lock: &Lock) -> bool {
            let mut recipes = into_recipes(lock.subscription());
            recipes.retain(|recipe| {
                !self
                    .at_rest
                    .contains(&Self::id(recipe.as_ref()))
            });
            assert!(recipes.len() < 2, "more than one timer");
            let Some(recipe) = recipes.pop() else {
                self.running = None;
                return false;
            };
            let id = Self::id(recipe.as_ref());
            if self
                .running
                .as_ref()
                .is_none_or(|(running, _)| *running != id)
            {
                self.running = Some((id, recipe.stream(stream::empty().boxed())));
            }
            true
        }

        async fn fires_within(&mut self, secs: u64) -> Option<Message> {
            let time = Duration::from_secs(secs);
            let Some((_, timer)) = &mut self.running else {
                tokio::time::sleep(time).await;
                return None;
            };
            tokio::time::timeout(time, timer.next())
                .await
                .ok()
                .flatten()
        }

        /// Lets the time pass and gives the lock what fires. Returns the length of its PIN.
        async fn pass(&mut self, lock: &mut Lock, secs: u64) -> usize {
            self.track(lock);
            if let Some(message) = self.fires_within(secs).await {
                let _ = lock.update(message);
            }
            self.track(lock);
            lock.driver.flow().pin_len()
        }
    }

    const NOWHERE: Point = Point::new(-1.0, -1.0);

    fn paused_clock() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()
            .unwrap()
    }

    #[test]
    fn a_half_typed_pin_is_gone_a_minute_after_its_last_edit() {
        let mut screen = Screen::new();
        let mut timer = Timer::new(&screen.lock);
        paused_clock().block_on(async {
            assert!(!timer.track(&screen.lock), "an empty field");
            screen.dispatch(&typed("12"), NOWHERE);
            assert_eq!(timer.pass(&mut screen.lock, 59).await, 2);
            screen.dispatch(&typed("3"), NOWHERE);
            assert_eq!(timer.pass(&mut screen.lock, 59).await, 3);
            screen.dispatch(
                &[pressed(Key::Named(Named::Backspace), None)],
                NOWHERE,
            );
            assert_eq!(timer.pass(&mut screen.lock, 59).await, 2);
            let at = Point::new(9.0, 9.0);
            screen.dispatch(&[moved(at)], at);
            assert_eq!(
                timer.pass(&mut screen.lock, 2).await,
                0,
                "a motion is no edit"
            );
            assert!(!timer.track(&screen.lock), "an empty field again");
        });
        let flow = screen.lock.driver.flow();
        assert_eq!((flow.view(), flow.failed()), (View::Idle, false));
    }

    #[test]
    fn a_late_timer_leaves_a_newer_pin_alone() {
        let mut screen = Screen::new();
        let mut timer = Timer::new(&screen.lock);
        screen.dispatch(&typed("12"), NOWHERE);
        timer.track(&screen.lock);
        let late = paused_clock().block_on(timer.fires_within(61));
        let late = late.expect("the timer of the PIN");
        screen.dispatch(&typed("3"), NOWHERE);
        let _ = screen.lock.update(late);
        assert_eq!(screen.lock.driver.flow().pin_len(), 3);
    }

    #[test]
    fn a_late_timer_leaves_a_check_and_the_field_after_it_alone() {
        let mut screen = Screen::new();
        let mut timer = Timer::new(&screen.lock);
        screen.dispatch(&typed("12"), NOWHERE);
        timer.track(&screen.lock);
        let late = paused_clock().block_on(timer.fires_within(61));
        let late = late.expect("the timer of the PIN");
        screen.dispatch(
            &[pressed(Key::Named(Named::Enter), None)],
            NOWHERE,
        );
        assert!(!timer.track(&screen.lock), "a check has no timer");
        let _ = screen.lock.update(late.clone());
        assert_eq!(screen.sent().as_deref(), Some("12"));
        let attempt = screen
            .lock
            .driver
            .flow()
            .live_attempt()
            .unwrap();
        screen.flow(FlowEvent::Timeout { attempt });
        screen.dispatch(&typed("3"), NOWHERE);
        let _ = screen.lock.update(late);
        assert_eq!(screen.lock.driver.flow().pin_len(), 1);
    }

    #[test]
    fn a_lockout_and_a_missing_key_empty_the_field_and_end_its_timer() {
        let locked = faillock_status(Some(0), Some(Locked::Permanent));
        for (event, over) in [
            (
                FlowEvent::Faillock(locked),
                FlowEvent::Faillock(faillock_status(Some(3), None)),
            ),
            (
                FlowEvent::KeyChecked(false),
                FlowEvent::KeyChecked(true),
            ),
        ] {
            let mut screen = Screen::new();
            let mut timer = Timer::new(&screen.lock);
            screen.dispatch(&typed("12"), NOWHERE);
            assert!(timer.track(&screen.lock));
            screen.flow(event.clone());
            screen.flow(over);
            assert_eq!(
                screen.lock.driver.flow().pin_len(),
                0,
                "{event:?}"
            );
            assert!(!timer.track(&screen.lock), "{event:?}");
        }
    }

    /// `event::listen_with` beside `on_input` would type each digit twice.
    #[test]
    fn no_subscription_takes_input_a_second_time() {
        let screen = Screen::new();
        for recipe in into_recipes(screen.lock.subscription()) {
            let events: Vec<_> = [pressed(Key::Character("1".into()), Some("1")), press()]
                .into_iter()
                .map(|event| subscription::Event::Interaction {
                    window: window::Id::unique(),
                    event,
                    status: event::Status::Ignored,
                })
                .collect();
            let listening = Arc::new(());
            let held = Arc::clone(&listening);
            let mut messages = recipe.stream(
                stream::iter(events)
                    .inspect(move |_| _ = &held)
                    .boxed(),
            );
            // The other streams drop the events at once. They ask the system, so they never run.
            if Arc::strong_count(&listening) == 2 {
                assert!(matches!(
                    messages.next().now_or_never(),
                    Some(None)
                ));
            }
        }
    }

    #[test]
    fn a_long_batch_of_keys_arrives_whole_and_in_order() {
        let mut screen = Screen::new();
        let typed_text = "1234567890".repeat(20);
        let mut batch = typed(&typed_text);
        batch.push(pressed(Key::Named(Named::Backspace), None));
        batch.push(pressed(Key::Named(Named::Enter), None));
        let nowhere = Point::new(-1.0, -1.0);
        let keys: Vec<KeyInput> = screen
            .feed(&batch, nowhere)
            .into_iter()
            .map(|message| match message {
                Message::Key(key) => key,
                other => panic!("expected a key, got {other:?}"),
            })
            .collect();
        let expected: Vec<KeyInput> = typed_text
            .chars()
            .map(KeyInput::Char)
            .chain([KeyInput::Backspace, KeyInput::Submit])
            .collect();
        assert_eq!(keys.len(), expected.len());
        assert!(keys == expected, "the keys changed their order");
    }
}
