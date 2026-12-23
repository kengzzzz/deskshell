//! The box that follows its content's height, driven as iced_exwlshell drives a surface.

use std::cell::Cell;
use std::time::{Duration, Instant};

use deskshell_ui::anim::motion::{State, isolate};
use deskshell_ui::anim::{Spring, motion};
use deskshell_ui::{FollowHeight, follow_height, fonts, scroll};
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Headless};
use iced::advanced::widget::{Id, Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell, clipboard, mouse};
use iced::widget::{Column, Space, column, container, mouse_area, responsive};
use iced::window::{self, RedrawRequest};
use iced::{Background, Color, Element, Event, Length, Pixels, Point, Rectangle, Size};
use iced_test::futures::futures::executor::block_on;
use iced_test::runtime::user_interface::{self, UserInterface};

const MS: Duration = Duration::from_millis(1);
const FRAME: Duration = Duration::from_micros(4_167);
const SIZE: Size = Size::new(200.0, 600.0);
const PAD: f32 = 10.0;
const FIELD: f32 = 40.0;
const ROW: f32 = 50.0;
const PLATE: Id = Id::new("plate");

const WALL: Color = Color::from_rgb8(25, 25, 25);
const GLASS: Color = Color::from_rgb8(50, 50, 200);
const INK: Color = Color::from_rgb8(200, 50, 50);

#[derive(Debug, Clone, PartialEq)]
enum Message {
    Pressed(usize),
    Wheel(usize),
    Entered(usize),
    Backdrop,
}

type Setup = fn(FollowHeight<'static, Message>) -> FollowHeight<'static, Message>;

fn plain(follow: FollowHeight<'static, Message>) -> FollowHeight<'static, Message> {
    follow
}

fn fill(color: Color) -> impl Fn(&iced::Theme) -> container::Style {
    move |_| container::Style {
        background: Some(Background::Color(color)),
        ..container::Style::default()
    }
}

fn rows(count: usize) -> Element<'static, Message> {
    column![
        Space::new().height(FIELD),
        Column::with_children((0..count).map(|index| {
            mouse_area(
                container(Space::new())
                    .width(Length::Fill)
                    .height(ROW)
                    .style(fill(INK)),
            )
            .on_press(Message::Pressed(index))
            .on_scroll(move |_| Message::Wheel(index))
            .on_enter(Message::Entered(index))
            .interaction(mouse::Interaction::Pointer)
            .into()
        })),
    ]
    .into()
}

fn card(content: impl Into<Element<'static, Message>>, setup: Setup) -> Element<'static, Message> {
    let plate = container(setup(follow_height(content)))
        .id(PLATE)
        .padding(PAD)
        .style(fill(GLASS));
    mouse_area(
        container(iced::widget::opaque(plate))
            .width(Length::Fill)
            .height(Length::Fill),
    )
    .on_press(Message::Backdrop)
    .into()
}

fn tall(count: usize) -> f32 {
    FIELD + ROW * count as f32
}

/// Gets a new height on its third frame without a rebuild, and asks for no frame after it.
struct Grows;

#[derive(Default)]
struct Grown {
    frames: u32,
}

impl Grows {
    const AT: u32 = 3;
}

impl Widget<Message, iced::Theme, iced::Renderer> for Grows {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Grown>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(Grown::default())
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Shrink)
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        _renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let grown = tree
            .state
            .downcast_ref::<Grown>()
            .frames
            >= Self::AT;
        let height = if grown { 2.0 * ROW } else { ROW };
        layout::Node::new(Size::new(limits.max().width, height))
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        _layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _renderer: &iced::Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _viewport: &Rectangle,
    ) {
        if let Event::Window(window::Event::RedrawRequested(_)) = event {
            let grown = tree.state.downcast_mut::<Grown>();
            grown.frames += 1;
            if grown.frames == Self::AT {
                shell.invalidate_layout();
            }
        }
    }

    fn draw(
        &self,
        _tree: &Tree,
        _renderer: &mut iced::Renderer,
        _theme: &iced::Theme,
        _style: &renderer::Style,
        _layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
    }
}

struct Surface {
    renderer: iced::Renderer,
    cache: user_interface::Cache,
    size: Size,
}

struct Update {
    redraw: RedrawRequest,
    messages: Vec<Message>,
    interaction: mouse::Interaction,
    height: f32,
}

struct Plate(Option<f32>);

impl Operation for Plate {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
        if id == Some(&PLATE) {
            self.0 = Some(bounds.height - 2.0 * PAD);
        }
    }
}

impl Surface {
    fn new() -> Self {
        let renderer = block_on(iced::Renderer::new(
            fonts::PLEX,
            Pixels(16.0),
            Some("tiny-skia"),
        ))
        .expect("a tiny-skia renderer");
        Self { renderer, cache: user_interface::Cache::new(), size: SIZE }
    }

    fn run(
        &mut self,
        view: Element<'_, Message>,
        events: &[Event],
        cursor: mouse::Cursor,
        draw: bool,
    ) -> (Update, Option<Vec<u8>>) {
        let cache = std::mem::take(&mut self.cache);
        let mut ui = UserInterface::build(view, self.size, cache, &mut self.renderer);
        let mut messages = Vec::new();
        let (state, _) = ui.update(
            events,
            cursor,
            &mut self.renderer,
            &mut clipboard::Null,
            &mut messages,
        );
        let user_interface::State::Updated { redraw_request, mouse_interaction, .. } = state else {
            panic!("the widgets are outdated");
        };
        let mut plate = Plate(None);
        ui.operate(&self.renderer, &mut plate);
        let pixels = draw.then(|| {
            ui.draw(
                &mut self.renderer,
                &iced::Theme::Dark,
                &renderer::Style { text_color: Color::WHITE },
                cursor,
            );
            let size = Size::new(self.size.width as u32, self.size.height as u32);
            self.renderer
                .screenshot(size, 1.0, WALL)
        });
        self.cache = ui.into_cache();
        let update = Update {
            redraw: redraw_request,
            messages,
            interaction: mouse_interaction,
            height: plate.0.expect("the plate"),
        };
        (update, pixels)
    }

    fn frame(&mut self, view: Element<'_, Message>, now: Instant) -> Update {
        self.run(
            view,
            &[redraw(now)],
            mouse::Cursor::Unavailable,
            false,
        )
        .0
    }

    fn send(&mut self, view: Element<'_, Message>, event: Event, at: Point) -> Update {
        self.run(
            view,
            &[event],
            mouse::Cursor::Available(at),
            false,
        )
        .0
    }

    fn rest(&mut self, view: impl Fn() -> Element<'static, Message>, start: Instant) -> f32 {
        let mut now = start;
        loop {
            let update = self.frame(view(), now);
            if update.redraw == RedrawRequest::Wait {
                return update.height;
            }
            now += FRAME;
            assert!(now < start + 2_000 * MS, "the box never rests");
        }
    }
}

fn redraw(now: Instant) -> Event {
    Event::Window(window::Event::RedrawRequested(now))
}

fn press() -> Event {
    Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
}

fn moved(position: Point) -> Event {
    Event::Mouse(mouse::Event::CursorMoved { position })
}

fn wheel() -> Event {
    Event::Mouse(mouse::Event::WheelScrolled {
        delta: mouse::ScrollDelta::Lines { x: 0.0, y: -1.0 },
    })
}

#[test]
fn the_first_layout_is_at_the_target() {
    let start = Instant::now();
    for _ in ["opened", "opened again"] {
        let mut surface = Surface::new();
        let first = surface.frame(card(rows(5), plain), start);
        assert_eq!(
            (first.height, first.redraw),
            (tall(5), RedrawRequest::Wait)
        );
    }
}

#[test]
fn it_grows_along_the_spring_and_lands() {
    let mut surface = Surface::new();
    let start = Instant::now();
    surface.frame(card(rows(0), plain), start);
    let mut spring = Spring::new(tall(0));
    spring.set(tall(6), start);
    let mut last = tall(0);
    let mut frames = 0;
    loop {
        let now = start + frames * FRAME;
        let moving = spring.settle(now, 1.0);
        let update = surface.frame(card(rows(6), plain), now);
        assert_eq!(
            update.redraw,
            if moving { RedrawRequest::NextFrame } else { RedrawRequest::Wait }
        );
        assert_eq!(update.height, spring.value().round());
        assert!(update.height >= last && update.height <= tall(6));
        last = update.height;
        frames += 1;
        if !moving {
            break;
        }
    }
    assert_eq!(last, tall(6));
    assert!((50..80).contains(&frames), "{frames}");
    let after = surface.frame(card(rows(6), plain), start + frames * FRAME);
    assert_eq!(
        (after.height, after.redraw),
        (tall(6), RedrawRequest::Wait)
    );
}

#[test]
fn a_new_target_on_the_way_is_not_passed() {
    let mut surface = Surface::new();
    let start = Instant::now();
    surface.frame(card(rows(0), plain), start);
    surface.frame(card(rows(8), plain), start);
    let turn = start + 45 * MS;
    let mut last = surface
        .frame(card(rows(8), plain), turn)
        .height;
    assert!(last > tall(2) && last < tall(5), "{last}");
    let mut now = turn;
    loop {
        let update = surface.frame(card(rows(5), plain), now);
        assert!(update.height >= last && update.height <= tall(5));
        last = update.height;
        if update.redraw == RedrawRequest::Wait {
            break;
        }
        now += FRAME;
    }
    assert_eq!(last, tall(5));
}

#[test]
fn a_reversal_slows_down_first_or_stops_as_asked() {
    let peak = |setup: Setup| {
        let mut surface = Surface::new();
        let start = Instant::now();
        surface.frame(card(rows(0), setup), start);
        surface.frame(card(rows(8), setup), start);
        let turn = start + 45 * MS;
        let shown = surface
            .frame(card(rows(8), setup), turn)
            .height;
        let mut peak = shown;
        let mut now = turn;
        loop {
            let update = surface.frame(card(rows(1), setup), now);
            peak = peak.max(update.height);
            assert!(update.height >= tall(1));
            if update.redraw == RedrawRequest::Wait {
                assert_eq!(update.height, tall(1));
                return peak - shown;
            }
            now += FRAME;
        }
    };
    let slowed = peak(plain);
    assert!(slowed > 10.0 && slowed < 60.0, "{slowed}");
    assert_eq!(peak(|follow| follow.stop_on_reversal(true)), 0.0);
}

#[test]
fn stopping_on_a_reversal_leaves_other_targets_alone() {
    let heights = |setup: Setup| {
        let mut surface = Surface::new();
        let start = Instant::now();
        surface.frame(card(rows(0), setup), start);
        let mut heights = Vec::new();
        for frame in 0..80 {
            let count = if frame < 12 { 8 } else { 5 };
            heights.push(
                surface
                    .frame(card(rows(count), setup), start + frame * FRAME)
                    .height,
            );
        }
        heights
    };
    assert_eq!(
        heights(plain),
        heights(|follow| follow.stop_on_reversal(true))
    );
}

#[test]
fn it_jumps_with_motion_off_when_still_and_with_a_new_width() {
    let start = Instant::now();
    let _motion = isolate(State::DEFAULT);
    let mut surface = Surface::new();
    surface.frame(card(rows(1), plain), start);
    motion::set_on(false);
    let off = surface.frame(card(rows(4), plain), start);
    assert_eq!(
        (off.height, off.redraw),
        (tall(4), RedrawRequest::Wait)
    );
    motion::set_on(true);

    let still: Setup = |follow| follow.still(true);
    let jumped = surface.frame(card(rows(2), still), start);
    assert_eq!(
        (jumped.height, jumped.redraw),
        (tall(2), RedrawRequest::Wait)
    );

    surface.size.width += 40.0;
    let wider = surface.frame(card(rows(6), plain), start);
    assert_eq!(
        (wider.height, wider.redraw),
        (tall(6), RedrawRequest::Wait)
    );

    surface.frame(card(rows(1), plain), start);
    surface.frame(card(rows(1), plain), start + 40 * MS);
    motion::set_on(false);
    let landed = surface.frame(card(rows(1), plain), start + 44 * MS);
    assert_eq!(
        (landed.height, landed.redraw),
        (tall(1), RedrawRequest::Wait),
        "motion that goes off on the way lands"
    );
}

#[test]
fn a_height_that_the_content_changes_on_its_own_is_followed() {
    let _motion = isolate(State::DEFAULT);
    for on in [true, false] {
        motion::set_on(on);
        let mut surface = Surface::new();
        let start = Instant::now();
        let view = || card(Element::new(Grows), plain);
        for frame in 1..Grows::AT {
            let still = surface.frame(view(), start + frame * FRAME);
            assert_eq!(
                (still.height, still.redraw),
                (ROW, RedrawRequest::Wait)
            );
        }
        let end = surface.rest(view, start + Grows::AT * FRAME);
        assert_eq!(end, 2.0 * ROW, "motion {on}");
    }
}

#[test]
fn only_what_shows_takes_the_pointer() {
    let mut surface = Surface::new();
    let start = Instant::now();
    surface.frame(card(rows(0), plain), start);
    surface.frame(card(rows(6), plain), start);
    let now = start + 45 * MS;
    let height = surface
        .frame(card(rows(6), plain), now)
        .height;
    let edge = PAD + height;
    assert!(edge > PAD + tall(2) && edge < PAD + tall(4));
    let cut = ((height - FIELD) / ROW) as usize;

    let above = Point::new(100.0, edge - 1.0);
    let below = Point::new(100.0, edge + 1.0);
    let far = Point::new(100.0, PAD + tall(5) + 5.0);
    let mut send = |event, at| {
        let update = surface.send(card(rows(6), plain), event, at);
        (update.messages, update.interaction)
    };

    let pointer = mouse::Interaction::Pointer;
    let plate = mouse::Interaction::Idle;
    let none = mouse::Interaction::None;
    assert_eq!(
        send(moved(below), below),
        (vec![], plate),
        "no hover on the hidden part of a row"
    );
    assert_eq!(
        send(press(), below),
        (vec![], plate),
        "the plate's padding keeps the press"
    );
    assert_eq!(send(wheel(), below), (vec![], plate));
    assert_eq!(send(moved(far), far), (vec![], none));
    assert_eq!(
        send(press(), far),
        (vec![Message::Backdrop], none),
        "under the plate is the backdrop"
    );
    assert_eq!(send(wheel(), far), (vec![], none));

    assert_eq!(
        send(moved(above), above),
        (vec![Message::Entered(cut)], pointer)
    );
    assert_eq!(
        send(press(), above),
        (vec![Message::Pressed(cut)], pointer)
    );
    assert_eq!(
        send(wheel(), above),
        (vec![Message::Wheel(cut)], pointer)
    );

    assert_eq!(
        surface.rest(|| card(rows(6), plain), now),
        tall(6)
    );
    let update = surface.send(card(rows(6), plain), press(), far);
    assert_eq!(
        update.messages,
        [Message::Entered(5), Message::Pressed(5)]
    );
}

#[test]
fn a_wheel_under_the_edge_does_not_scroll_a_list() {
    fn list() -> Element<'static, Message> {
        let list = scroll(rows(20)).width(Length::Fill);
        card(container(list).height(400), plain)
    }
    let mut surface = Surface::new();
    let start = Instant::now();
    surface.frame(card(rows(0), plain), start);
    surface.frame(list(), start);
    let edge = PAD
        + surface
            .frame(list(), start + 45 * MS)
            .height;
    assert!(edge < 300.0);
    // The rows take the wheel, so the scroll's own area is the field above them.
    let still = surface.send(list(), wheel(), Point::new(100.0, edge + 1.0));
    assert_eq!(
        (still.redraw, still.messages),
        (RedrawRequest::Wait, vec![])
    );
    let eased = surface.send(list(), wheel(), Point::new(100.0, 20.0));
    assert_eq!(eased.redraw, RedrawRequest::NextFrame);
}

#[test]
fn a_frame_that_moves_the_edge_lays_out_no_content() {
    fn counted(count: &Cell<u32>, height: f32) -> Element<'_, Message> {
        let content = responsive(|_| {
            count.set(count.get() + 1);
            Space::new().into()
        });
        container(
            container(follow_height(container(content).height(height)))
                .id(PLATE)
                .padding(PAD),
        )
        .into()
    }
    let count = Cell::new(0);
    let mut surface = Surface::new();
    let start = Instant::now();
    surface.frame(counted(&count, 40.0), start);
    assert_eq!(count.replace(0), 1);
    let frames: Vec<Event> = (0..20)
        .map(|frame| redraw(start + frame * FRAME))
        .collect();
    let update = surface
        .run(
            counted(&count, 400.0),
            &frames,
            mouse::Cursor::Unavailable,
            false,
        )
        .0;
    assert!(update.height > 200.0 && update.height < 400.0);
    assert_eq!(count.get(), 1, "only the rebuild lays it out");
}

#[test]
fn the_plate_ends_at_the_edge_and_nothing_shows_below_it() {
    let start = Instant::now();
    for inset in [0.0, PAD] {
        let setup: Setup = if inset == 0.0 { plain } else { |follow| follow.inset(PAD) };
        let mut surface = Surface::new();
        surface.frame(card(rows(0), setup), start);
        surface.frame(card(rows(8), setup), start);
        let (update, pixels) = surface.run(
            card(rows(8), setup),
            &[redraw(start + 45 * MS)],
            mouse::Cursor::Unavailable,
            true,
        );
        let pixels = pixels.expect("pixels");
        let height = update.height as usize;
        assert!((150..350).contains(&height), "{height}");
        let color = |y: usize| {
            let at = (y * SIZE.width as usize + 100) * 4;
            Color::from_rgb8(pixels[at], pixels[at + 1], pixels[at + 2])
        };
        let pad = PAD as usize;
        let cut = pad + height - inset as usize;
        let plate = pad + height + pad;
        assert_eq!(color(pad + FIELD as usize), INK);
        assert_eq!(color(cut - 1), INK);
        assert_eq!(color(cut), GLASS);
        assert_eq!(color(plate - 1), GLASS);
        for y in plate..SIZE.height as usize {
            assert_eq!(color(y), WALL, "{y}");
        }
    }
}

#[test]
fn the_edge_moves_by_physical_pixels() {
    let setup: Setup = |follow| follow.scale_factor(1.25);
    let mut surface = Surface::new();
    let start = Instant::now();
    surface.frame(card(rows(0), setup), start);
    let mut between = 0;
    for frame in 0..60 {
        let height = surface
            .frame(card(rows(4), setup), start + frame * FRAME)
            .height;
        let pixels = height * 1.25;
        assert!((pixels - pixels.round()).abs() < 1e-3, "{height}");
        between += u32::from(height.fract() != 0.0);
    }
    assert!(between > 10);
}
