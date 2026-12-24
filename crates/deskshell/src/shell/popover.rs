//! How popovers and auth sheets hang under the bar, and which popovers settle.

use deskshell_hypr::State;

pub(super) const GAP: i32 = 6;

/// The part of the gap that belongs to the surface, so the card can start above its place.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Room {
    pub height: i32,
    pub scale_factor: f32,
}

/// An unknown monitor gets no room, because 6 px may not be whole at its scale.
impl Default for Room {
    fn default() -> Self {
        Self { height: 0, scale_factor: 1.0 }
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

    /// Clear rows below an auth sheet, whole in physical pixels where a few are. A growing surface
    /// shows the last row of its old buffer over the new area, and that row was the card's border.
    pub fn edge(self) -> u32 {
        let parts = (self.scale_factor * 120.0).round() as u32;
        (1..=GAP as u32)
            .find(|rows| (rows * parts).is_multiple_of(120))
            .unwrap_or(1)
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
    /// It stays for as long as the popover is open, so its view and its surface agree.
    pub room: Room,
    pub still: bool,
}

#[cfg(test)]
mod tests {
    use std::ops::Range;
    use std::time::{Duration, Instant};

    use deskshell_hypr::Monitor;
    use deskshell_ui::anim::motion::{self, isolate};
    use iced::advanced::renderer::{self, Headless};
    use iced::advanced::{clipboard, mouse};
    use iced::{Color, Event, Pixels, Point, Size, window};
    use iced_test::futures::futures::executor::block_on;
    use iced_test::runtime::user_interface::{self, UserInterface};
    use tokio::sync::{mpsc, watch};

    use super::super::auth_link::sheet_size;
    use super::super::auth_link::tests::{place, place_at};
    use super::super::tests::{
        Change, deliver, installing, known_output, one_output, one_output_with, open, output,
        playing,
    };
    use super::super::{Boot, Effect, Message, Shell};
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
        scale: f32,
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
                scale: 1.0,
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
            self.rows(&pixels)
                .position(|row| drawn(row).next().is_some())
                .expect("a card")
        }

        /// The physical pixels of a card at rest: its first row, its columns, and the row below
        /// its last one.
        fn rest(&mut self, shell: &Shell) -> (usize, Range<usize>, usize) {
            self.map(shell);
            let event = redraw(self.now + motion::ENTER);
            let (_, pixels) = self.run(shell, event, mouse::Cursor::Unavailable);
            let mut card: Option<(usize, Range<usize>, usize)> = None;
            for (y, row) in self.rows(&pixels).enumerate() {
                let mut row = drawn(row);
                let Some(first) = row.next() else {
                    continue;
                };
                let end = row.last().unwrap_or(first) + 1;
                let (_, columns, bottom) = card.get_or_insert((y, first..end, y + 1));
                *columns = columns.start.min(first)..columns.end.max(end);
                *bottom = y + 1;
            }
            card.expect("a card")
        }

        fn rows<'a>(&self, pixels: &'a [u8]) -> impl Iterator<Item = &'a [u8]> + use<'a> {
            pixels.chunks_exact(self.physical().width as usize * 4)
        }

        fn physical(&self) -> Size<u32> {
            Size::new(
                (self.size.width * self.scale).ceil() as u32,
                (self.size.height * self.scale).ceil() as u32,
            )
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
            let size = self.physical();
            let logical = Size::new(
                size.width as f32 / self.scale,
                size.height as f32 / self.scale,
            );
            let mut ui = UserInterface::build(view, logical, cache, &mut self.renderer);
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
            let pixels = self
                .renderer
                .screenshot(size, self.scale, Color::TRANSPARENT);
            (messages, pixels)
        }
    }

    fn drawn(row: &[u8]) -> impl Iterator<Item = usize> {
        row.as_chunks::<4>()
            .0
            .iter()
            .enumerate()
            .filter(|(_, pixel)| pixel[3] != 0)
            .map(|(x, _)| x)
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
        with_players_in(known_output())
    }

    fn with_players_in(mut boot: Boot) -> Shell {
        let (_, receiver) = watch::channel(playing());
        boot.bar.mpris = Some((mpsc::unbounded_channel().0, receiver));
        let (mut shell, _) = one_output_with(boot);
        installing(&mut shell, true);
        shell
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
    fn the_clear_rows_are_whole_in_physical_pixels() {
        for (scale, rows) in
            [(1.0, 1), (1.25, 4), (4.0 / 3.0, 3), (1.5, 2), (1.6, 5), (2.0, 1), (1.0666667, 1)]
        {
            assert_eq!(Room::at(scale).edge(), rows, "scale {scale}");
        }
        assert_eq!(Room::default().edge(), 1, "an unknown monitor");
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
        assert_eq!(Room::on(&State::default(), None), Room::default());
    }

    #[test]
    fn a_popover_on_an_unknown_monitor_stands_at_its_place() {
        let _motion = isolate(motion::State::DEFAULT);
        let (_sender, before_the_first_sync) = watch::channel(State::default());
        for hypr_state in [None, Some(before_the_first_sync)] {
            let mut boot = Boot::inert();
            boot.hypr_state = hypr_state;
            let (mut shell, _) = one_output_with(boot);
            open(&mut shell, Panel::Calendar);
            let (_, margin) = shell
                .popover_margin()
                .expect("a margin");
            assert_eq!(margin.top, shell.popover_top(Some(1)));
            assert_eq!(first_row(&shell), 0);
            assert_eq!(Screen::of(&shell).size.height, 456.0);
        }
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
        }
    }

    #[test]
    fn every_card_fills_its_surface_below_the_gap() {
        let _motion = isolate(motion::State::DEFAULT);
        for (scale, gap) in [(1.0, 6), (1.25, 5)] {
            let mut boot = Boot::inert();
            let monitor = Monitor { name: String::from("TEST-1"), scale, ..Monitor::default() };
            let (_sender, state) =
                watch::channel(State { monitors: vec![monitor], ..State::default() });
            boot.hypr_state = Some(state);
            let mut shell = with_players_in(boot);
            for panel in POPOVERS {
                let id = open(&mut shell, panel);
                let on_output = |shell: &Shell| {
                    let mut screen = Screen::of(shell);
                    screen.scale = scale as f32;
                    screen
                };
                // The media popover takes its height from the first measure.
                let (measured, _) = on_output(&shell).run(
                    &shell,
                    redraw(Instant::now()),
                    mouse::Cursor::Unavailable,
                );
                for message in measured {
                    let _ = shell.update(message);
                }
                let mut screen = on_output(&shell);
                let Size { width, height } = screen.physical();
                assert_eq!(
                    screen.rest(&shell),
                    (gap, 0..width as usize, height as usize),
                    "{panel:?} at {scale}"
                );
                let _ = shell.close_panel(id);
                let _ = shell.panels.closed(id);
            }
        }
    }

    #[test]
    fn the_calendar_slides_at_the_scale_of_its_own_output() {
        let monitor =
            |name: &str, scale| Monitor { name: name.to_owned(), scale, ..Monitor::default() };
        let mut boot = Boot::inert();
        let (_sender, state) = watch::channel(State {
            monitors: vec![monitor("TEST-1", 1.25), monitor("TEST-2", 2.0)],
            focused_monitor: Some(String::from("TEST-2")),
            ..State::default()
        });
        boot.hypr_state = Some(state);
        let (mut shell, _) = one_output_with(boot);
        let _ = shell.panel_command_on(Panel::Calendar, Op::Toggle, Some(1));
        assert_eq!(shell.contents.calendar.scale_factor(), 1.25);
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

    fn first_row(shell: &Shell) -> usize {
        Screen::of(shell).top(shell, 0)
    }

    fn current(shell: &Shell) -> window::Id {
        shell
            .panels
            .current()
            .expect("an open panel")
            .id
    }

    #[test]
    fn a_popover_that_replaces_another_opens_at_its_place() {
        let _motion = isolate(motion::State::DEFAULT);
        let mut shell = with_players();
        open(&mut shell, Panel::Calendar);
        assert_eq!(first_row(&shell), 0);
        let _ = shell.panel_command(Panel::Hub, Op::Toggle);
        assert_eq!(first_row(&shell), 6, "by a command");
        let _ = shell.panel_command_on(Panel::Media, Op::Toggle, Some(1));
        assert_eq!(first_row(&shell), 6, "from the bar");
        let id = current(&shell);
        let _ = shell.run_effect(id, Effect::Show(Panel::Updates));
        assert_eq!(first_row(&shell), 6, "by its own message");
    }

    #[test]
    fn a_popover_that_replaces_nothing_settles() {
        let _motion = isolate(motion::State::DEFAULT);
        let mut shell = with_players();
        let reopen = |shell: &mut Shell, panel| {
            assert!(shell.panels.current().is_none());
            let _ = shell.panel_command(panel, Op::Toggle);
            first_row(shell)
        };
        open(&mut shell, Panel::Calendar);
        let id = current(&shell);
        let _ = shell.update(Message::Escape(id));
        assert_eq!(reopen(&mut shell, Panel::Hub), 0, "after Esc");
        let id = current(&shell);
        assert_eq!(shell.panels.dismiss(id), Some(id));
        let _ = shell.close_panel(id);
        assert_eq!(
            reopen(&mut shell, Panel::Media),
            0,
            "after the grab closed the first"
        );
        let _ = shell.panel_command(Panel::Media, Op::Toggle);
        assert_eq!(
            reopen(&mut shell, Panel::Media),
            0,
            "off and on again"
        );
    }

    #[test]
    fn a_modal_panel_leaves_no_popover_to_replace() {
        let _motion = isolate(motion::State::DEFAULT);
        let mut shell = with_players();
        open(&mut shell, Panel::Calendar);
        let _ = shell.panel_command(Panel::PowerMenu, Op::Show);
        let _ = shell.panel_command(Panel::Hub, Op::Show);
        assert_eq!(first_row(&shell), 0);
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

    #[test]
    fn a_form_taller_than_its_surface_leaves_the_last_row_clear() {
        let _motion = isolate(motion::State::DEFAULT);
        for scale in [1.0, 1.25] {
            let (mut shell, _) = one_output();
            let surface = Surface::Sheet(SheetKind::Polkit);
            let room = Room::at(scale);
            let id = place_at(&mut shell, surface, room);
            let size = sheet_size(surface, 100, room);
            let mut screen = Screen::new(id, size.to_set());
            screen.scale = scale as f32;
            let (_, _, below) = screen.rest(&shell);
            assert!(
                below < screen.physical().height as usize,
                "at scale {scale} the form draws into the last row"
            );
        }
    }

    #[test]
    fn an_auth_sheet_leaves_its_last_row_clear() {
        let _motion = isolate(motion::State::DEFAULT);
        for scale in [1.0, 1.25, 1.5, 2.0] {
            let (mut shell, _) = one_output();
            for surface in [Surface::Sheet(SheetKind::Polkit), Surface::Touch] {
                let room = Room::at(scale);
                let id = place_at(&mut shell, surface, room);
                let size = sheet_size(surface, 220, room);
                let mut screen = Screen::new(id, size.to_set());
                screen.scale = scale as f32;
                let (_, _, below) = screen.rest(&shell);
                assert!(
                    below < screen.physical().height as usize,
                    "{surface:?} at scale {scale} draws into its last row"
                );
                assert_eq!(
                    below as f64,
                    f64::from(220 + room.height) * scale,
                    "{surface:?} at scale {scale} ends where it would with no clear row"
                );
            }
        }
    }
}
