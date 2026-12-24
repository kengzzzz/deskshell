//! A row of segments with one selected, whose fill slides to a new selection.

use deskshell_ui::StateLayer;
use deskshell_ui::anim::motion::{self, SHORT};
use deskshell_ui::anim::{Easing, Lerp as _, Tween, clock};
use deskshell_ui::ease::Tints;
use iced::advanced::layout::{self, Layout, flex};
use iced::advanced::renderer::{self, Quad};
use iced::advanced::widget::{Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Renderer as _, Shell};
use iced::{
    Alignment, Border, Color, Element, Event, Length, Padding, Rectangle, Renderer, Size, Theme,
    mouse, touch, window,
};

/// Each segment has two looks, and the edge of the fill parts them, as in the slider.
pub struct Segments<'a, M> {
    plain: Vec<Element<'a, M>>,
    lit: Vec<Element<'a, M>>,
    messages: Vec<M>,
    selected: Option<usize>,
    fill: Color,
    hover: Color,
    radius: f32,
    spacing: f32,
}

pub fn segments<'a, M>(fill: Color, hover: Color) -> Segments<'a, M> {
    Segments {
        plain: Vec::new(),
        lit: Vec::new(),
        messages: Vec::new(),
        selected: None,
        fill,
        hover,
        radius: 0.0,
        spacing: 0.0,
    }
}

impl<'a, M> Segments<'a, M> {
    /// The width of the plain look is the segment's.
    pub fn push(mut self, selected: bool, [plain, lit]: [Element<'a, M>; 2], on_press: M) -> Self {
        if selected {
            self.selected = Some(self.plain.len());
        }
        self.plain.push(plain);
        self.lit.push(lit);
        self.messages.push(on_press);
        self
    }

    pub fn radius(mut self, radius: f32) -> Self {
        self.radius = radius;
        self
    }

    pub fn spacing(mut self, spacing: f32) -> Self {
        self.spacing = spacing;
        self
    }

    fn over(&self, layout: Layout<'_>, cursor: mouse::Cursor) -> Option<usize> {
        layout
            .children()
            .take(self.plain.len())
            .position(|segment| cursor.is_over(segment.bounds()))
    }

    fn quad(&self, renderer: &mut Renderer, bounds: Rectangle, snap: bool, color: Color) {
        if color.a > 0.0 {
            renderer.fill_quad(
                Quad {
                    bounds,
                    border: Border { radius: self.radius.into(), ..Border::default() },
                    snap: snap && Quad::default().snap,
                    ..Quad::default()
                },
                color,
            );
        }
    }
}

/// A part of the row, from its left edge.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Span {
    x: f32,
    width: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Held {
    Mouse,
    Finger,
}

#[derive(Debug)]
struct State {
    selected: Option<usize>,
    from: Span,
    /// The way from there to the selected segment, 0 to 1.
    way: Tween<f32>,
    fill: Tints<1>,
    motion: motion::State,
    spans: Vec<Span>,
    layers: Vec<StateLayer>,
    held: Option<(usize, Held)>,
}

impl State {
    fn plate(&self) -> Option<Span> {
        let to = *self.spans.get(self.selected?)?;
        let way = self.way.value();
        Some(if way == 1.0 {
            to
        } else {
            Span { x: self.from.x.lerp(to.x, way), width: self.from.width.lerp(to.width, way) }
        })
    }

    fn select(&mut self, selected: Option<usize>, fill: Color) {
        let before = std::mem::replace(&mut self.motion, motion::current());
        if before != self.motion {
            self.way.jump(1.0);
        }
        if selected == self.selected {
            self.fill.aim([fill]);
            return;
        }
        let from = self.plate();
        self.selected = selected;
        self.way.jump(1.0);
        match from {
            // The fill sets out from where the last frame drew it.
            Some(from) if selected.is_some() => {
                self.from = from;
                self.way.jump(0.0);
                self.way.set(1.0, clock::now());
                self.fill.aim([fill]);
            }
            _ => self.fill.jump([fill]),
        }
    }
}

fn between(area: Rectangle, from: f32, to: f32) -> Option<Rectangle> {
    let left = area.x.max(from);
    let right = (area.x + area.width).min(to);
    (right > left).then_some(Rectangle { x: left, width: right - left, ..area })
}

impl<M: Clone> Widget<M, Theme, Renderer> for Segments<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State {
            selected: self.selected,
            from: Span { x: 0.0, width: 0.0 },
            way: Tween::new(1.0, SHORT, Easing::OutCubic),
            fill: Tints::new([self.fill]),
            motion: motion::current(),
            spans: Vec::new(),
            layers: vec![StateLayer::default(); self.plain.len()],
            held: None,
        })
    }

    fn children(&self) -> Vec<Tree> {
        self.plain
            .iter()
            .chain(&self.lit)
            .map(Tree::new)
            .collect()
    }

    fn diff(&self, tree: &mut Tree) {
        let count = self.plain.len();
        let state = tree.state.downcast_mut::<State>();
        state.select(self.selected, self.fill);
        if state.layers.len() == count {
            for (tree, look) in tree
                .children
                .iter_mut()
                .zip(self.plain.iter().chain(&self.lit))
            {
                tree.diff(look);
            }
        } else {
            state
                .layers
                .resize_with(count, StateLayer::default);
            state.held = None;
            tree.children = self.children();
        }
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let (plain, lit) = tree
            .children
            .split_at_mut(self.plain.len());
        let row = flex::resolve(
            flex::Axis::Horizontal,
            renderer,
            limits,
            Length::Fill,
            Length::Fill,
            Padding::ZERO,
            self.spacing,
            Alignment::Start,
            &mut self.plain,
            plain,
        );
        let size = row.size();
        let mut nodes = row.children().to_vec();
        let State { spans, .. } = tree.state.downcast_mut::<State>();
        spans.clear();
        spans.extend(
            nodes
                .iter()
                .map(|node| Span { x: node.bounds().x, width: node.bounds().width }),
        );
        for (at, (look, tree)) in self.lit.iter_mut().zip(lit).enumerate() {
            let bounds = nodes[at].bounds();
            let limits = layout::Limits::new(bounds.size(), bounds.size());
            let node = look
                .as_widget_mut()
                .layout(tree, renderer, &limits)
                .move_to(bounds.position());
            nodes.push(node);
        }
        layout::Node::with_children(size, nodes)
    }

    // One look of each segment, so that nothing finds a label twice.
    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        operation.container(None, layout.bounds());
        let count = self.plain.len();
        operation.traverse(&mut |operation| {
            for ((at, (look, tree)), layout) in self
                .plain
                .iter_mut()
                .chain(&mut self.lit)
                .zip(&mut tree.children)
                .enumerate()
                .zip(layout.children())
            {
                if (self.selected == Some(at % count)) == (at >= count) {
                    look.as_widget_mut()
                        .operate(tree, layout, renderer, operation);
                }
            }
        });
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        _viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<State>();
        let over = self.over(layout, cursor);
        let captured = shell.is_event_captured();
        let mut frame = false;
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
            | Event::Touch(touch::Event::FingerPressed { .. }) => {
                if let Some(at) = over
                    && !captured
                {
                    let held =
                        if matches!(event, Event::Mouse(_)) { Held::Mouse } else { Held::Finger };
                    state.held = Some((at, held));
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
            | Event::Touch(touch::Event::FingerLifted { .. }) => {
                if let Some((at, _)) = state.held.take()
                    && !captured
                {
                    if over == Some(at) {
                        shell.publish(self.messages[at].clone());
                    }
                    shell.capture_event();
                }
            }
            Event::Touch(touch::Event::FingerLost { .. }) => state.held = None,
            // As in `Pressable`: after a leave the release will not come.
            Event::Mouse(mouse::Event::CursorLeft) => {
                state
                    .held
                    .take_if(|(_, held)| *held == Held::Mouse);
            }
            Event::Window(window::Event::RedrawRequested(now)) => {
                let slid = state.way.moving();
                frame = state.way.settle(*now) | state.fill.settle(*now);
                if slid
                    && !state.way.moving()
                    && let Some(selected) = self.selected
                {
                    state.layers[selected].drop_hover();
                }
            }
            _ => {}
        }
        let moving = state.way.moving();
        let held = state.held.map(|(at, _)| at);
        for (at, layer) in state.layers.iter_mut().enumerate() {
            let over = over == Some(at);
            // The selected segment has no hover, but it keeps the one it had until the fill is
            // there.
            let hovered = over && (moving || self.selected != Some(at));
            frame |= layer.update(event, hovered, over && held == Some(at), true);
        }
        if frame {
            shell.request_redraw();
        }
    }

    fn mouse_interaction(
        &self,
        _tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &Renderer,
    ) -> mouse::Interaction {
        if self.over(layout, cursor).is_some() {
            mouse::Interaction::Pointer
        } else {
            mouse::Interaction::default()
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let count = self.plain.len();
        let state = tree.state.downcast_ref::<State>();
        let bounds = layout.bounds();
        let rest = !state.way.moving();
        for (at, (segment, layer)) in layout
            .children()
            .zip(&state.layers)
            .enumerate()
        {
            if !rest || self.selected != Some(at) {
                let tint = layer.tint(Color::TRANSPARENT, self.hover);
                self.quad(renderer, segment.bounds(), true, tint);
            }
        }
        let [fill] = state.fill.colors();
        let plate = state.plate();
        if let Some(plate) = plate {
            let fill = match self.selected {
                Some(at) if rest => state.layers[at].tint(fill, fill),
                _ => fill,
            };
            let bounds = Rectangle { x: bounds.x + plate.x, width: plate.width, ..bounds };
            self.quad(renderer, bounds, rest, fill);
        }

        let mut look = |lit: bool, at: usize, clip: Rectangle| {
            let (look, node) =
                if lit { (&self.lit[at], count + at) } else { (&self.plain[at], at) };
            look.as_widget().draw(
                &tree.children[node],
                renderer,
                theme,
                style,
                layout.child(node),
                cursor,
                &clip,
            );
        };
        let (Some(plate), false) = (plate, rest) else {
            for at in 0..count {
                look(self.selected == Some(at), at, *viewport);
            }
            return;
        };
        // The edges of the fill cut each look. The looks are texts, which a viewport clips.
        let left = bounds.x + plate.x;
        let right = left + plate.width;
        for at in 0..count {
            let segment = layout.child(at).bounds();
            for (lit, from, to) in
                [(false, f32::MIN, left), (true, left, right), (false, right, f32::MAX)]
            {
                if segment.x < to
                    && segment.x + segment.width > from
                    && let Some(clip) = between(*viewport, from, to)
                {
                    look(lit, at, clip);
                }
            }
        }
    }
}

impl<'a, M: Clone + 'a> From<Segments<'a, M>> for Element<'a, M> {
    fn from(segments: Segments<'a, M>) -> Self {
        Element::new(segments)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use deskshell_ui::{fonts, icon};
    use iced::Point;
    use iced::advanced::clipboard;
    use iced::advanced::graphics::text::font_system;
    use iced::advanced::renderer::Headless;
    use iced::futures::executor::block_on;
    use iced::widget::{Space, container};
    use iced::window::RedrawRequest;
    use iced_test::runtime::user_interface::{self, UserInterface};

    use super::*;

    const ONE: Color = Color::from_rgb8(0x40, 0x80, 0xc0);
    const TWO: Color = Color::from_rgb8(0xc0, 0x80, 0x40);
    const LIT: Color = Color::from_rgb8(0x20, 0x20, 0x20);
    const SIZE: Size = Size::new(308.0, 30.0);
    const FAR: Point = Point::new(-10.0, -10.0);

    /// Three segments of 100 with gaps of 4.
    struct Row {
        renderer: Renderer,
        cache: user_interface::Cache,
        selected: Option<usize>,
        fill: Color,
        cursor: Point,
        glyphs: bool,
        messages: Vec<usize>,
    }

    impl Row {
        fn new(selected: Option<usize>) -> Self {
            let renderer = block_on(Renderer::new(
                fonts::PLEX,
                iced::Pixels(16.0),
                Some("tiny-skia"),
            ))
            .expect("a tiny-skia renderer");
            Self {
                renderer,
                cache: user_interface::Cache::new(),
                selected,
                fill: ONE,
                cursor: FAR,
                glyphs: false,
                messages: Vec::new(),
            }
        }

        fn view<'a>(&self) -> Element<'a, usize> {
            let mut row = segments(self.fill, LIT).spacing(4.0);
            for at in 0..3 {
                let look = |color| {
                    if self.glyphs {
                        // A filled square, which spans half of its box.
                        container(
                            icon("stop")
                                .size(80.0)
                                .fill(true)
                                .color(color),
                        )
                        .center(Length::Fill)
                        .into()
                    } else {
                        Space::new()
                            .width(Length::Fill)
                            .height(Length::Fill)
                            .into()
                    }
                };
                row = row.push(
                    self.selected == Some(at),
                    [look(Color::WHITE), look(Color::BLACK)],
                    at,
                );
            }
            row.into()
        }

        fn send(&mut self, now: Instant, events: &[Event]) -> RedrawRequest {
            let view = self.view();
            let cache = std::mem::take(&mut self.cache);
            let cursor = mouse::Cursor::Available(self.cursor);
            let mut ui = clock::at(now, || {
                UserInterface::build(view, SIZE, cache, &mut self.renderer)
            });
            let (state, _) = ui.update(
                events,
                cursor,
                &mut self.renderer,
                &mut clipboard::Null,
                &mut self.messages,
            );
            ui.draw(
                &mut self.renderer,
                &Theme::Dark,
                &renderer::Style { text_color: Color::WHITE },
                cursor,
            );
            self.cache = ui.into_cache();
            match state {
                user_interface::State::Updated { redraw_request, .. } => redraw_request,
                user_interface::State::Outdated => panic!("outdated"),
            }
        }

        fn frame(&mut self, now: Instant) -> RedrawRequest {
            self.send(
                now,
                &[Event::Window(window::Event::RedrawRequested(now))],
            )
        }

        fn pixel(&mut self, x: u32) -> [u8; 3] {
            let (width, height) = (SIZE.width as u32, SIZE.height as u32);
            let rgba = self
                .renderer
                .screenshot(Size::new(width, height), 1.0, Color::BLACK);
            let at = ((15 * width + x) * 4) as usize;
            [rgba[at], rgba[at + 1], rgba[at + 2]]
        }

        /// The first and the last column the fill covers more than half, and its colour.
        fn plate(&mut self) -> Option<(u32, u32, [u8; 3])> {
            let (width, height) = (SIZE.width as u32, SIZE.height as u32);
            let rgba = self
                .renderer
                .screenshot(Size::new(width, height), 1.0, Color::BLACK);
            let row = &rgba[(15 * width * 4) as usize..][..(width * 4) as usize];
            let mut lit = row
                .chunks(4)
                .zip(0..width)
                .filter(|(pixel, _)| pixel[1] > 0x40);
            let (_, left) = lit.next()?;
            let (_, right) = lit.next_back()?;
            assert_eq!(
                right - left,
                lit.count() as u32 + 1,
                "in one piece"
            );
            let middle = &row[((left + right) / 2 * 4) as usize..][..3];
            Some((left, right, [middle[0], middle[1], middle[2]]))
        }
    }

    fn rgb(color: Color) -> [u8; 3] {
        let [r, g, b, _] = color.into_rgba8();
        [r, g, b]
    }

    fn press() -> Event {
        Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
    }

    fn release() -> Event {
        Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
    }

    #[test]
    fn the_fill_slides_and_takes_its_new_colour_on_the_way() {
        let _motion = motion::isolate(motion::State::DEFAULT);
        let mut row = Row::new(Some(0));
        let start = Instant::now();
        assert_eq!(row.frame(start), RedrawRequest::Wait);
        assert_eq!(row.plate(), Some((0, 99, rgb(ONE))));
        row.selected = Some(2);
        row.fill = TWO;
        assert_eq!(row.frame(start), RedrawRequest::NextFrame);
        assert_eq!(
            row.plate(),
            Some((0, 99, rgb(ONE))),
            "from where it was"
        );
        assert_eq!(
            row.frame(start + SHORT / 2),
            RedrawRequest::NextFrame
        );
        let (left, right, color) = row.plate().unwrap();
        assert_eq!(
            (left, right),
            (182, 281),
            "seven eighths of the way"
        );
        assert!(color[0].abs_diff(0x80) <= 1, "{color:?}");
        assert_eq!(row.frame(start + SHORT), RedrawRequest::Wait);
        assert_eq!(row.plate(), Some((208, 307, rgb(TWO))));
    }

    #[test]
    fn the_edges_of_the_fill_part_the_two_looks() {
        let _motion = motion::isolate(motion::State::DEFAULT);
        let mut system = font_system().write().unwrap();
        for font in fonts::all() {
            system.load_font(std::borrow::Cow::Borrowed(font));
        }
        drop(system);
        let (plain, lit) = ([0xff; 3], [0; 3]);
        let mut row = Row::new(Some(0));
        row.glyphs = true;
        let start = Instant::now();
        row.frame(start);
        assert_eq!(
            [50, 154, 258].map(|x| row.pixel(x)),
            [lit, plain, plain]
        );
        row.selected = Some(2);
        row.frame(start);
        // Three quarters of the way, the fill spans 156 to 256.
        row.frame(start + SHORT.mul_f32(0.37));
        assert_eq!(
            [50, 144, 164, 246, 268].map(|x| row.pixel(x)),
            [plain, plain, lit, lit, plain]
        );
        row.frame(start + SHORT);
        assert_eq!(
            [50, 154, 258].map(|x| row.pixel(x)),
            [plain, plain, lit]
        );
    }

    #[test]
    fn a_second_choice_sets_out_from_where_the_fill_is() {
        let _motion = motion::isolate(motion::State::DEFAULT);
        let mut row = Row::new(Some(0));
        let start = Instant::now();
        row.frame(start);
        row.selected = Some(2);
        row.frame(start);
        let turn = start + SHORT / 4;
        row.frame(turn);
        let there = row.plate();
        row.selected = Some(1);
        assert_eq!(row.frame(turn), RedrawRequest::NextFrame);
        assert_eq!(row.plate(), there);
        assert_eq!(row.frame(turn + SHORT), RedrawRequest::Wait);
        assert_eq!(row.plate(), Some((104, 203, rgb(ONE))));
    }

    #[test]
    fn a_first_choice_and_a_lost_one_do_not_slide() {
        let _motion = motion::isolate(motion::State::DEFAULT);
        let mut row = Row::new(None);
        let start = Instant::now();
        row.frame(start);
        assert_eq!(row.plate(), None);
        row.selected = Some(1);
        row.fill = TWO;
        assert_eq!(row.frame(start), RedrawRequest::Wait);
        assert_eq!(row.plate(), Some((104, 203, rgb(TWO))));
        row.selected = None;
        assert_eq!(row.frame(start), RedrawRequest::Wait);
        assert_eq!(row.plate(), None);
    }

    #[test]
    fn a_segment_acts_while_the_fill_is_on_its_way() {
        let _motion = motion::isolate(motion::State::DEFAULT);
        let mut row = Row::new(Some(0));
        let start = Instant::now();
        row.frame(start);
        row.selected = Some(2);
        row.frame(start);
        row.cursor = Point::new(150.0, 15.0);
        row.send(start, &[press(), release()]);
        assert_eq!(row.messages, [1]);
        // A press belongs to the segment it began on.
        row.send(start, &[press()]);
        row.cursor = Point::new(50.0, 15.0);
        row.send(start, &[release()]);
        assert_eq!(row.messages, [1]);
        row.send(
            start,
            &[press(), Event::Mouse(mouse::Event::CursorLeft), release()],
        );
        assert_eq!(row.messages, [1]);
    }

    #[test]
    fn the_hover_ends_with_the_slide_to_it() {
        let _motion = motion::isolate(motion::State::DEFAULT);
        let mut row = Row::new(Some(0));
        let start = Instant::now();
        row.frame(start);
        row.cursor = Point::new(150.0, 15.0);
        row.send(start, &[press(), release()]);
        row.selected = Some(1);
        row.frame(start);
        assert_eq!(
            row.frame(start + SHORT),
            RedrawRequest::Wait,
            "no fade under the fill"
        );
        assert_eq!(row.plate(), Some((104, 203, rgb(ONE))));
        row.selected = Some(0);
        row.frame(start + SHORT);
        row.cursor = FAR;
        row.frame(start + 3 * SHORT);
        assert_eq!(row.frame(start + 5 * SHORT), RedrawRequest::Wait);
    }
}
