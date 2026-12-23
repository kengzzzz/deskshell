//! How popovers and auth sheets hang under the bar, and which popovers settle.

use std::time::{Duration, Instant};

use deskshell_hypr::State;
use iced::window;

pub(super) const GAP: i32 = 6;

/// The focus grab takes the click that closes the first popover, so the press that opens the
/// second one comes in a later turn.
const REPLACED: Duration = Duration::from_millis(250);

/// The part of the gap that belongs to the surface, so the card can start above its place.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Room {
    pub height: i32,
    pub scale_factor: f32,
}

impl Default for Room {
    fn default() -> Self {
        Self::at(1.0)
    }
}

impl Room {
    /// As much of the gap as is whole in physical pixels. A fraction would move the card at rest
    /// and leave the buffer between two sizes.
    pub fn at(scale: f64) -> Self {
        // Wayland counts scales in 120ths.
        let parts = (scale * 120.0).round().max(1.0) as i32;
        let height = (0..=GAP)
            .rev()
            .find(|height| height * parts % 120 == 0)
            .unwrap_or(0);
        Self { height, scale_factor: parts as f32 / 120.0 }
    }

    pub fn on(state: &State, monitor: Option<&str>) -> Self {
        let name = monitor.or(state.focused_monitor.as_deref());
        state
            .monitors
            .iter()
            .find(|known| Some(known.name.as_str()) == name)
            .filter(|known| known.scale > 0.0)
            .map_or_else(Self::default, |known| Self::at(known.scale))
    }

    pub fn hang(self, card_top: i32) -> Hang {
        Hang { top: card_top - self.height, room: self.height as u32 }
    }
}

/// A surface that starts `room` above its card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Hang {
    pub top: i32,
    pub room: u32,
}

/// The open popover, beyond what the panel manager knows.
#[derive(Debug, Default)]
pub(super) struct Popover {
    open: Option<window::Id>,
    closed: Option<Instant>,
    pub room: Room,
    pub still: bool,
}

impl Popover {
    /// The room stays for as long as the popover is open, so its view and its surface agree.
    pub fn opens(&mut self, id: window::Id, room: Room, now: Instant) {
        self.still = self
            .closed
            .is_some_and(|closed| now.saturating_duration_since(closed) < REPLACED);
        self.open = Some(id);
        self.room = room;
    }

    pub fn closes(&mut self, id: window::Id, now: Instant) {
        if self.open == Some(id) {
            self.open = None;
            self.closed = Some(now);
        }
    }
}

#[cfg(test)]
mod tests {
    use deskshell_hypr::Monitor;
    use deskshell_ui::anim::motion::{self, isolate};
    use iced::advanced::renderer::{self, Headless};
    use iced::advanced::{clipboard, mouse};
    use iced::{Color, Event, Pixels, Point, Size};
    use iced_test::futures::futures::executor::block_on;
    use iced_test::runtime::user_interface::{self, UserInterface};
    use tokio::sync::{mpsc, watch};

    use super::super::auth_link::tests::place;
    use super::super::tests::{
        Change, deliver, installing, one_output, one_output_with, open, output, playing,
    };
    use super::super::{Boot, Message, Shell};
    use super::*;
    use crate::auth::{SheetKind, Surface};
    use crate::bar;
    use crate::panel::{self, media};
    use crate::panels::{Op, Panel};

    const MS: Duration = Duration::from_millis(1);
    const POPOVERS: [Panel; 4] = [Panel::Hub, Panel::Calendar, Panel::Media, Panel::Updates];

    struct Screen {
        renderer: iced::Renderer,
        cache: user_interface::Cache,
        id: window::Id,
        size: Size,
        now: Instant,
    }

    impl Screen {
        fn new(id: window::Id, (width, height): (u32, u32)) -> Self {
            let renderer = block_on(iced::Renderer::new(
                deskshell_ui::fonts::PLEX,
                Pixels(16.0),
                Some("tiny-skia"),
            ))
            .expect("a tiny-skia renderer");
            Self {
                renderer,
                cache: user_interface::Cache::new(),
                id,
                size: Size::new(width as f32, height as f32),
                now: Instant::now(),
            }
        }

        fn of(shell: &Shell) -> Self {
            let (id, _, place) = shell
                .open_place()
                .expect("an open popover");
            Self::new(id, place.size.to_set())
        }

        /// Draws at `ms` after the map and gives the first row that is not empty.
        fn top(&mut self, shell: &Shell, ms: u32) -> usize {
            let event = redraw(self.now + ms * MS);
            let (_, pixels) = self.run(shell, event, mouse::Cursor::Unavailable);
            pixels
                .chunks_exact(self.size.width as usize * 4)
                .position(|row| {
                    row.as_chunks::<4>()
                        .0
                        .iter()
                        .any(|pixel| pixel[3] != 0)
                })
                .expect("a card")
        }

        fn map(&mut self, shell: &Shell) {
            for _ in 0..2 {
                self.top(shell, 0);
            }
        }

        fn press(&mut self, shell: &Shell, y: f32) -> Vec<Message> {
            let at = Point::new(self.size.width / 2.0, y);
            let event = Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
            self.run(shell, event, mouse::Cursor::Available(at))
                .0
        }

        fn run(
            &mut self,
            shell: &Shell,
            event: Event,
            cursor: mouse::Cursor,
        ) -> (Vec<Message>, Vec<u8>) {
            let cache = std::mem::take(&mut self.cache);
            let view = shell.view(self.id);
            let mut ui = UserInterface::build(view, self.size, cache, &mut self.renderer);
            let mut messages = Vec::new();
            let _ = ui.update(
                &[event],
                cursor,
                &mut self.renderer,
                &mut clipboard::Null,
                &mut messages,
            );
            ui.draw(
                &mut self.renderer,
                &iced::Theme::Dark,
                &renderer::Style { text_color: Color::WHITE },
                cursor,
            );
            self.cache = ui.into_cache();
            let size = Size::new(self.size.width as u32, self.size.height as u32);
            let pixels = self
                .renderer
                .screenshot(size, 1.0, Color::TRANSPARENT);
            (messages, pixels)
        }
    }

    fn redraw(now: Instant) -> Event {
        Event::Window(window::Event::RedrawRequested(now))
    }

    fn closes(messages: &[Message]) -> bool {
        messages.iter().any(|message| {
            matches!(
                message,
                Message::Panel(_, panel::Message::Backdrop)
            )
        })
    }

    fn with_players() -> Shell {
        let mut boot = Boot::inert();
        let (_, receiver) = watch::channel(playing());
        boot.bar.mpris = Some((mpsc::unbounded_channel().0, receiver));
        let (mut shell, _) = one_output_with(boot);
        installing(&mut shell, true);
        shell
    }

    /// Long enough ago that the next popover replaces nothing.
    fn forget_closed(shell: &mut Shell) {
        shell.popover.closed = None;
    }

    #[test]
    fn the_room_is_whole_in_physical_pixels() {
        for (scale, height) in [
            (1.0, 6),
            (1.25, 4),
            (4.0 / 3.0, 6),
            (1.33, 6),
            (1.5, 6),
            (1.6, 5),
            (2.0, 6),
            (1.0666667, 0),
        ] {
            let room = Room::at(scale);
            assert_eq!(room.height, height, "scale {scale}");
            let pixels = room.height as f32 * room.scale_factor;
            assert!((pixels - pixels.round()).abs() < 1e-3);
            let hang = room.hang(60);
            assert_eq!(
                hang.top + hang.room as i32,
                60,
                "the card's place at rest"
            );
        }
    }

    #[test]
    fn the_room_follows_the_scale_of_its_output() {
        let monitor =
            |name: &str, scale| Monitor { name: name.to_owned(), scale, ..Monitor::default() };
        let mut state = State {
            monitors: vec![monitor("TEST-1", 1.0), monitor("TEST-2", 1.25)],
            focused_monitor: Some(String::from("TEST-2")),
            ..State::default()
        };
        assert_eq!(Room::on(&state, Some("TEST-1")).height, 6);
        assert_eq!(
            Room::on(&state, Some("TEST-2")),
            Room { height: 4, scale_factor: 1.25 }
        );
        assert_eq!(
            Room::on(&state, None).height,
            4,
            "the focused one"
        );
        assert_eq!(Room::on(&state, Some("TEST-3")), Room::default());
        state.monitors[1].scale = 0.0;
        assert_eq!(Room::on(&state, None), Room::default());
    }

    #[test]
    fn every_popover_drops_into_its_old_place() {
        let _motion = isolate(motion::State::DEFAULT);
        let mut shell = with_players();
        for panel in POPOVERS {
            let id = open(&mut shell, panel);
            let (_, margin) = shell
                .popover_margin()
                .expect("a margin");
            assert_eq!(margin.top, shell.bar_bottom(Some(1)), "{panel:?}");
            let mut screen = Screen::of(&shell);
            assert_eq!(
                screen.top(&shell, 0),
                0,
                "{panel:?} before the map"
            );
            assert_eq!(screen.top(&shell, 0), 0, "{panel:?} at the map");
            assert_eq!(screen.top(&shell, 30), 3, "{panel:?} on its way");
            assert_eq!(screen.top(&shell, 120), 6, "{panel:?} at rest");
            assert_eq!(margin.top + 6, shell.popover_top(Some(1)));
            let _ = shell.close_panel(id);
            let _ = shell.panels.closed(id);
            forget_closed(&mut shell);
        }
    }

    #[test]
    fn a_press_in_the_gap_closes_the_popover() {
        let _motion = isolate(motion::State::DEFAULT);
        let mut shell = with_players();
        for panel in POPOVERS {
            let id = open(&mut shell, panel);
            let mut screen = Screen::of(&shell);
            screen.map(&shell);
            assert!(
                !closes(&screen.press(&shell, 3.0)),
                "{panel:?} still covers the gap"
            );
            screen.top(&shell, 120);
            assert!(
                !closes(&screen.press(&shell, 7.0)),
                "{panel:?}'s card"
            );
            let pressed = screen.press(&shell, 3.0);
            assert!(closes(&pressed), "{panel:?}'s gap: {pressed:?}");
            let mut changes = Vec::new();
            for message in pressed {
                let task = shell.update(message);
                changes.extend(deliver(&mut shell, task));
            }
            assert_eq!(changes, [Change::Remove(id)]);
            forget_closed(&mut shell);
        }
    }

    #[test]
    fn a_popover_opens_at_its_place_with_motion_off() {
        let _motion = isolate(motion::State { on: false, ..motion::State::DEFAULT });
        let mut shell = with_players();
        for panel in POPOVERS {
            open(&mut shell, panel);
            assert_eq!(
                Screen::of(&shell).top(&shell, 0),
                6,
                "{panel:?}'s first frame"
            );
        }
    }

    #[test]
    fn a_popover_that_replaces_another_opens_at_its_place() {
        let _motion = isolate(motion::State::DEFAULT);
        let mut shell = with_players();
        let first = |shell: &Shell| Screen::of(shell).top(shell, 0);
        open(&mut shell, Panel::Calendar);
        assert_eq!(first(&shell), 0);
        let _ = shell.panel_command(Panel::Hub, Op::Toggle);
        assert_eq!(first(&shell), 6, "in one turn");
        let id = shell
            .panels
            .current()
            .expect("the Hub")
            .id;
        assert_eq!(shell.panels.dismiss(id), Some(id));
        let _ = shell.close_panel(id);
        let _ = shell.panel_command(Panel::Calendar, Op::Toggle);
        assert_eq!(
            first(&shell),
            6,
            "after the grab closed the first"
        );

        let _ = shell.panel_command(Panel::PowerMenu, Op::Show);
        forget_closed(&mut shell);
        let _ = shell.panel_command(Panel::Hub, Op::Show);
        assert_eq!(
            first(&shell),
            0,
            "a modal panel leaves no popover to replace"
        );
    }

    #[test]
    fn only_a_popover_that_just_closed_is_replaced() {
        let (first, second) = (window::Id::unique(), window::Id::unique());
        let start = Instant::now();
        let mut popover = Popover::default();
        let mut still = |closed: window::Id, wait: Duration| {
            popover.closed = None;
            popover.opens(first, Room::default(), start);
            assert!(!popover.still);
            popover.closes(closed, start);
            popover.opens(second, Room::default(), start + wait);
            popover.still
        };
        assert!(still(first, Duration::ZERO));
        assert!(still(first, 249 * MS));
        assert!(!still(first, 250 * MS));
        assert!(
            !still(second, Duration::ZERO),
            "another panel closed"
        );
    }

    #[test]
    fn the_media_popover_opens_at_its_last_height() {
        let mut shell = with_players();
        let height = |shell: &Shell| {
            shell
                .open_place()
                .expect("open")
                .2
                .size
                .to_set()
                .1
        };
        let measure = |shell: &mut Shell, id, height| {
            let message = panel::Message::Media(media::Message::Measured(height));
            let task = shell.update(Message::Panel(id, message));
            deliver(shell, task)
        };
        let id = open(&mut shell, Panel::Media);
        assert_eq!(height(&shell), 686, "nothing is measured yet");
        assert_eq!(measure(&mut shell, id, 300.0).len(), 1);
        let card = height(&shell);
        assert!(card < 400, "{card}");
        let _ = shell.close_panel(id);
        let _ = shell.panels.closed(id);

        let id = open(&mut shell, Panel::Media);
        assert_eq!(height(&shell), card);
        assert_eq!(
            measure(&mut shell, id, 300.0),
            [],
            "no second configure"
        );
        assert_eq!(
            measure(&mut shell, id, 320.0).len(),
            1,
            "one if it differs"
        );
        assert_eq!(height(&shell), card + 20);

        let task = shell.output_changed(output(1280, 300));
        assert_eq!(deliver(&mut shell, task).len(), 1);
        assert_eq!(
            height(&shell),
            media::max_height(Some(300)) + 6,
            "a low output clamps it"
        );
        let task = shell.output_changed(output(3440, 1440));
        assert_eq!(deliver(&mut shell, task).len(), 1);
        assert_eq!(height(&shell), card + 20);
    }

    #[test]
    fn a_panel_cancels_the_waiting_tooltip() {
        let (mut shell, bar) = one_output();
        let bounds = iced::Rectangle::default();
        let waiting = shell
            .bar
            .bars
            .hover(bar, bar::Hover::Stack, true, bounds)
            .expect("a tooltip waits");
        assert!(
            shell
                .bar
                .bars
                .tip_due(waiting, false)
                .is_some()
        );
        open(&mut shell, Panel::Calendar);
        assert!(
            shell
                .bar
                .bars
                .tip_due(waiting, false)
                .is_none()
        );
    }

    #[test]
    fn an_auth_sheet_drops_into_its_old_place() {
        let _motion = isolate(motion::State::DEFAULT);
        let (mut shell, _) = one_output();
        for surface in [Surface::Sheet(SheetKind::Polkit), Surface::Touch] {
            let id = place(&mut shell, surface);
            let mut screen = Screen::new(id, (surface.width(), 226));
            screen.map(&shell);
            assert_eq!(screen.top(&shell, 0), 0, "{surface:?} at the map");
            assert_eq!(
                screen.top(&shell, 30),
                3,
                "{surface:?} on its way"
            );
            assert_eq!(screen.top(&shell, 120), 6, "{surface:?} at rest");
            screen.size.height = 326.0;
            assert_eq!(
                screen.top(&shell, 130),
                6,
                "a taller {surface:?} keeps its place"
            );
            assert!(
                screen.press(&shell, 3.0).is_empty(),
                "a press beside a prompt does nothing"
            );
        }
    }
}
