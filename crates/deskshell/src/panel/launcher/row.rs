//! One launcher row: hover background, a Shift-aware click and hover selection on real moves.

use deskshell_ui::{FULL_OUTPUT_FADE, RowLayer};
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Quad};
use iced::advanced::widget::{Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell};
use iced::{Border, Color, Element, Event, Length, Point, Rectangle, Size, Theme, keyboard, mouse};

pub struct Row<'a, Message> {
    content: Element<'a, Message>,
    height: f32,
    radius: f32,
    selected: bool,
    armed: bool,
    selected_color: Color,
    hovered_color: Color,
    on_hover: Box<dyn Fn(Point) -> Message + 'a>,
    on_press: Box<dyn Fn(bool) -> Message + 'a>,
}

#[derive(Debug, Default)]
struct State {
    layer: RowLayer,
    shift: bool,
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
        on_hover: impl Fn(Point) -> Message + 'a,
        on_press: impl Fn(bool) -> Message + 'a,
    ) -> Self {
        Self {
            content: content.into(),
            height,
            radius,
            selected: false,
            armed: false,
            selected_color: colors.selected,
            hovered_color: colors.hovered,
            on_hover: Box::new(on_hover),
            on_press: Box::new(on_press),
        }
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    pub fn armed(mut self, armed: bool) -> Self {
        self.armed = armed;
        self
    }
}

impl<Message> Widget<Message, Theme, iced::Renderer> for Row<'_, Message> {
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
        let over = cursor.is_over(layout.bounds());
        if state
            .layer
            .update(event, over, self.selected, FULL_OUTPUT_FADE)
        {
            shell.request_redraw();
        }
        match event {
            Event::Keyboard(keyboard::Event::ModifiersChanged(modifiers)) => {
                state.shift = modifiers.shift();
            }
            Event::Mouse(mouse::Event::CursorMoved { position })
                if over && (!self.armed || !self.selected) =>
            {
                shell.publish((self.on_hover)(*position));
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) if over => {
                shell.publish((self.on_press)(state.shift));
                shell.capture_event();
            }
            _ => {}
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

impl<'a, Message: 'a> From<Row<'a, Message>> for Element<'a, Message> {
    fn from(row: Row<'a, Message>) -> Self {
        Element::new(row)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use deskshell_ui::anim::motion::QUICK;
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
        Hover,
        Press(bool),
    }

    fn row<'a>(selected: bool) -> Row<'a, Msg> {
        Row::new(
            Space::new(),
            20.0,
            4.0,
            COLORS,
            |_| Msg::Hover,
            Msg::Press,
        )
        .armed(true)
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
    fn the_selection_follows_the_pointer_and_fades_behind_it() {
        let mut rig = Rig::new();
        let (redraw, messages) = rig.send(false, &moved(INSIDE), INSIDE);
        assert_eq!(
            (redraw, messages),
            (RedrawRequest::NextFrame, vec![Msg::Hover])
        );
        let now = Instant::now();
        assert_eq!(
            rig.frame(true, now, INSIDE),
            (RedrawRequest::Wait, 0.2)
        );
        let (redraw, messages) = rig.send(true, &moved(OUTSIDE), OUTSIDE);
        assert_eq!(
            (redraw, messages),
            (RedrawRequest::NextFrame, vec![])
        );
        assert_eq!(
            rig.frame(false, now, OUTSIDE),
            (RedrawRequest::NextFrame, 0.2)
        );
        let end = Instant::now() + QUICK;
        assert_eq!(
            rig.frame(false, end, OUTSIDE),
            (RedrawRequest::Wait, 0.0)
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

    #[test]
    fn a_press_fires_at_once_and_shows() {
        let mut rig = Rig::new();
        rig.send(true, &moved(INSIDE), INSIDE);
        let (redraw, messages) = rig.send(true, &PRESS, INSIDE);
        assert_eq!(
            (redraw, messages),
            (RedrawRequest::NextFrame, vec![Msg::Press(false)])
        );
        let (redraw, held) = rig.frame(true, Instant::now(), INSIDE);
        assert_eq!(redraw, RedrawRequest::Wait);
        assert!(held > 0.25, "{held}");
        assert_eq!(rig.send(true, &RELEASE, INSIDE).1, []);
        let end = Instant::now() + QUICK;
        assert_eq!(
            rig.frame(true, end, INSIDE),
            (RedrawRequest::Wait, 0.2)
        );
        assert_eq!(rig.send(true, &PRESS, OUTSIDE).1, []);
    }
}
