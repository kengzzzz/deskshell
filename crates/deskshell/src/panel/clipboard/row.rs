//! One history row: hover background, a click selects and a double click copies.

use deskshell_ui::{FULL_OUTPUT_FADE, RowLayer};
use iced::advanced::layout::{self, Layout};
use iced::advanced::mouse::{self, click};
use iced::advanced::renderer::{self, Quad};
use iced::advanced::widget::{Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell};
use iced::{Border, Color, Element, Event, Length, Rectangle, Size, Theme};

pub struct Row<'a, Message> {
    content: Element<'a, Message>,
    height: f32,
    radius: f32,
    selected: bool,
    selected_color: Color,
    hovered_color: Color,
    on_press: Message,
    on_double_click: Message,
}

#[derive(Debug, Default)]
struct State {
    layer: RowLayer,
    last_click: Option<mouse::Click>,
}

#[derive(Debug, Clone, Copy)]
pub struct Colors {
    pub selected: Color,
    pub hovered: Color,
}

impl<'a, Message> Row<'a, Message> {
    pub fn new(
        content: impl Into<Element<'a, Message>>,
        height: f32,
        radius: f32,
        colors: Colors,
        on_press: Message,
        on_double_click: Message,
    ) -> Self {
        Self {
            content: content.into(),
            height,
            radius,
            selected: false,
            selected_color: colors.selected,
            hovered_color: colors.hovered,
            on_press,
            on_double_click,
        }
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }
}

impl<Message: Clone> Widget<Message, Theme, iced::Renderer> for Row<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::default())
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fixed(self.height))
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let size = limits.resolve(
            Length::Fill,
            Length::Fixed(self.height),
            Size::ZERO,
        );
        let child = self.content.as_widget_mut().layout(
            &mut tree.children[0],
            renderer,
            &layout::Limits::new(Size::ZERO, size),
        );
        layout::Node::with_children(size, vec![child])
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        if let Some(child) = layout.children().next() {
            self.content
                .as_widget_mut()
                .operate(&mut tree.children[0], child, renderer, operation);
        }
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &iced::Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<State>();
        let position = cursor.position_over(layout.bounds());
        if state.layer.update(
            event,
            position.is_some(),
            self.selected,
            FULL_OUTPUT_FADE,
        ) {
            shell.request_redraw();
        }
        if let Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) = event
            && let Some(position) = position
        {
            let click = mouse::Click::new(position, mouse::Button::Left, state.last_click);
            state.last_click = Some(click);
            shell.publish(if click.kind() == click::Kind::Double {
                self.on_double_click.clone()
            } else {
                self.on_press.clone()
            });
            shell.capture_event();
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let color = tree
            .state
            .downcast_ref::<State>()
            .layer
            .fill(
                self.selected,
                self.selected_color,
                self.hovered_color,
            );
        if color.a > 0.0 {
            <iced::Renderer as renderer::Renderer>::fill_quad(
                renderer,
                Quad {
                    bounds: layout.bounds(),
                    border: Border { radius: self.radius.into(), ..Border::default() },
                    ..Quad::default()
                },
                color,
            );
        }
        if let Some(child) = layout.children().next() {
            self.content.as_widget().draw(
                &tree.children[0],
                renderer,
                theme,
                style,
                child,
                cursor,
                viewport,
            );
        }
    }

    fn mouse_interaction(
        &self,
        _tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        if cursor.is_over(layout.bounds()) {
            mouse::Interaction::Pointer
        } else {
            mouse::Interaction::default()
        }
    }
}

impl<'a, Message: Clone + 'a> From<Row<'a, Message>> for Element<'a, Message> {
    fn from(row: Row<'a, Message>) -> Self {
        Element::new(row)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use deskshell_ui::anim::motion::QUICK;
    use iced::Point;
    use iced::advanced::clipboard;
    use iced::advanced::renderer::Headless;
    use iced::widget::Space;
    use iced::window::{self, RedrawRequest};

    use super::*;

    const COLORS: Colors = Colors {
        selected: Color { r: 1.0, g: 1.0, b: 1.0, a: 0.2 },
        hovered: Color { r: 1.0, g: 1.0, b: 1.0, a: 0.1 },
    };
    const INSIDE: Point = Point::new(20.0, 10.0);
    const OUTSIDE: Point = Point::new(20.0, 50.0);

    #[derive(Debug, Clone, PartialEq)]
    enum Msg {
        Select,
        Copy,
    }

    fn row<'a>(selected: bool) -> Row<'a, Msg> {
        Row::new(
            Space::new(),
            20.0,
            4.0,
            COLORS,
            Msg::Select,
            Msg::Copy,
        )
        .selected(selected)
    }

    struct Rig {
        renderer: iced::Renderer,
        tree: Tree,
    }

    impl Rig {
        fn new() -> Self {
            let renderer = iced::futures::executor::block_on(iced::Renderer::new(
                iced::Font::DEFAULT,
                iced::Pixels(14.0),
                Some("tiny-skia"),
            ))
            .expect("a headless renderer");
            Self { renderer, tree: Tree::new(&row(false) as &dyn Widget<_, _, _>) }
        }

        fn send(&mut self, selected: bool, event: &Event, at: Point) -> (RedrawRequest, Vec<Msg>) {
            let mut row = row(selected);
            let viewport = Rectangle::new(Point::ORIGIN, Size::new(100.0, 100.0));
            let limits = layout::Limits::new(Size::ZERO, viewport.size());
            let node = row.layout(&mut self.tree, &self.renderer, &limits);
            let mut messages = Vec::new();
            let mut shell = Shell::new(&mut messages);
            row.update(
                &mut self.tree,
                event,
                Layout::new(&node),
                mouse::Cursor::Available(at),
                &self.renderer,
                &mut clipboard::Null,
                &mut shell,
                &viewport,
            );
            (shell.redraw_request(), messages)
        }

        fn frame(&mut self, selected: bool, now: Instant, at: Point) -> (RedrawRequest, f32) {
            let event = Event::Window(window::Event::RedrawRequested(now));
            let (redraw, _) = self.send(selected, &event, at);
            let layer = &self
                .tree
                .state
                .downcast_ref::<State>()
                .layer;
            let fill = layer.fill(selected, COLORS.selected, COLORS.hovered);
            (redraw, fill.a)
        }
    }

    fn moved(position: Point) -> Event {
        Event::Mouse(mouse::Event::CursorMoved { position })
    }

    const PRESS: Event = Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
    const RELEASE: Event = Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left));

    #[test]
    fn a_row_the_pointer_leaves_fades_out() {
        let mut rig = Rig::new();
        let (redraw, messages) = rig.send(false, &moved(INSIDE), INSIDE);
        assert_eq!(
            (redraw, messages),
            (RedrawRequest::NextFrame, vec![])
        );
        let now = Instant::now();
        assert_eq!(
            rig.frame(false, now, INSIDE),
            (RedrawRequest::Wait, 0.1)
        );
        rig.send(false, &moved(OUTSIDE), OUTSIDE);
        assert_eq!(
            rig.frame(false, now, OUTSIDE),
            (RedrawRequest::NextFrame, 0.1)
        );
        let end = Instant::now() + QUICK;
        assert_eq!(
            rig.frame(false, end, OUTSIDE),
            (RedrawRequest::Wait, 0.0)
        );
    }

    #[test]
    fn a_click_selects_with_a_press_and_a_second_one_copies() {
        let mut rig = Rig::new();
        rig.send(false, &moved(INSIDE), INSIDE);
        let (redraw, messages) = rig.send(false, &PRESS, INSIDE);
        assert_eq!(
            (redraw, messages),
            (RedrawRequest::NextFrame, vec![Msg::Select])
        );
        let (redraw, held) = rig.frame(true, Instant::now(), INSIDE);
        assert_eq!(redraw, RedrawRequest::Wait);
        assert!(held > 0.25, "{held}");
        rig.send(true, &RELEASE, INSIDE);
        assert_eq!(rig.send(true, &PRESS, INSIDE).1, [Msg::Copy]);
        rig.send(true, &RELEASE, INSIDE);
        let end = Instant::now() + QUICK;
        assert_eq!(
            rig.frame(true, end, INSIDE),
            (RedrawRequest::Wait, 0.2)
        );
    }

    #[test]
    fn a_key_moves_the_selection_without_a_fade() {
        let mut rig = Rig::new();
        let now = Instant::now();
        assert_eq!(
            rig.frame(true, now, OUTSIDE),
            (RedrawRequest::Wait, 0.2)
        );
        assert_eq!(
            rig.frame(false, now, OUTSIDE),
            (RedrawRequest::Wait, 0.0)
        );
    }
}
