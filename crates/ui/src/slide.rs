//! Pages in an order: a new one slides in from its side and the old one leaves on the other.

use std::mem;
use std::time::{Duration, Instant};

use iced::advanced::layout::{self, Layout};
use iced::advanced::widget::{Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Renderer as _, Shell, overlay, renderer};
use iced::{
    Element, Event, Length, Point, Rectangle, Renderer, Size, Theme, Vector, mouse, window,
};

use crate::anim::{Easing, clock, motion, progress};

type View<'a, D, Message> = Box<dyn Fn(&D, bool) -> Element<'a, Message> + 'a>;

/// Only the drawing moves. The new page takes input at its place at rest from the start. An old
/// one is a picture without events, drawn from its last data, which this widget keeps.
pub struct Slide<'a, K, D, Message> {
    key: K,
    data: &'a D,
    view: View<'a, D, Message>,
    content: Element<'a, Message>,
    gap: f32,
    scale_factor: f32,
    // One for each page in `State::past`, in its order.
    past: Vec<(Element<'a, Message>, layout::Node)>,
}

/// A greater key comes from the right. `view` draws a page, and its flag is true for an old one.
pub fn slide<'a, K, D, Message>(
    key: K,
    data: &'a D,
    view: impl Fn(&D, bool) -> Element<'a, Message> + 'a,
) -> Slide<'a, K, D, Message> {
    Slide {
        key,
        data,
        content: view(data, false),
        view: Box::new(view),
        gap: 0.0,
        scale_factor: 1.0,
        past: Vec::new(),
    }
}

impl<K, D, Message> Slide<'_, K, D, Message> {
    /// The room between two pages while they move.
    pub fn gap(mut self, gap: f32) -> Self {
        self.gap = gap;
        self
    }

    /// The surface's, above 0. The pages move by whole physical pixels.
    pub fn scale_factor(mut self, scale_factor: f32) -> Self {
        self.scale_factor = scale_factor;
        self
    }

    fn snap(&self, distance: f32) -> f32 {
        (distance * self.scale_factor).round() / self.scale_factor
    }

    /// From one page to the next.
    fn pitch(&self, width: f32) -> f32 {
        self.snap(width + self.gap)
    }
}

#[derive(Debug)]
struct State<K, D> {
    key: K,
    data: D,
    motion: motion::State,
    drawn: bool,
    /// How far the last frame drew the new page from its place, in pages.
    shift: f32,
    run: Option<Run>,
    past: Vec<Past<K, D>>,
}

#[derive(Debug)]
struct Past<K, D> {
    key: K,
    data: D,
    tree: Tree,
    /// Seen from the new page, in pages.
    place: i8,
}

#[derive(Debug, Clone, Copy)]
struct Run {
    from: f32,
    start: Instant,
    length: Duration,
    easing: Easing,
}

impl Run {
    fn at(&self, now: Instant) -> f32 {
        let part = self
            .easing
            .apply(progress(now, self.start, self.length));
        self.from * (1.0 - part)
    }
}

impl<K: Copy + Ord, D: Clone> State<K, D> {
    fn rest(&mut self) {
        self.shift = 0.0;
        self.run = None;
        self.past.clear();
    }

    fn rest_if_over(&mut self, now: Instant) {
        if self
            .run
            .is_some_and(|run| run.at(now) == 0.0)
        {
            self.rest();
        }
    }

    /// What is on screen goes on from where the last frame drew it, and the new page joins it at
    /// its side. A page that has not come into view yet is skipped, so three are the most.
    fn turn(&mut self, key: K, data: &D, now: Instant) {
        let before = mem::replace(&mut self.key, key);
        self.past.push(Past {
            key: before,
            data: mem::replace(&mut self.data, data.clone()),
            tree: Tree::empty(),
            place: 0,
        });
        let shift = self.shift;
        self.past
            .retain(|page| (shift + f32::from(page.place)).abs() < 1.0);

        let place = match self
            .past
            .iter()
            .position(|page| page.key == key)
        {
            Some(back) => self.past.swap_remove(back).place,
            None => {
                let earlier = self
                    .past
                    .iter()
                    .filter(|page| page.key < key)
                    .count();
                // Between two pages on screen the last step decides.
                let right = earlier > 0 && (earlier == self.past.len() || before < key);
                let places = self.past.iter().map(|page| page.place);
                if right {
                    places.max().map_or(0, |last| last + 1)
                } else {
                    places
                        .min()
                        .map_or(0, |first| first - 1)
                }
            }
        };
        for page in &mut self.past {
            page.place -= place;
        }
        self.shift += f32::from(place);
        // Easing in again would hold the pages still under quick input. A run that no frame has
        // moved yet hands on its own curve.
        let easing = match self.run {
            None => Easing::InOut,
            Some(run) if run.from == shift => run.easing,
            Some(_) => Easing::OutCubic,
        };
        self.run = Some(Run {
            from: self.shift,
            start: now,
            length: motion::length(motion::TRAVEL),
            easing,
        });
    }
}

impl<K, D, Message> Widget<Message, Theme, Renderer> for Slide<'_, K, D, Message>
where
    K: Copy + Ord + 'static,
    D: Clone + 'static,
{
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State<K, D>>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State {
            key: self.key,
            data: self.data.clone(),
            motion: motion::current(),
            drawn: false,
            shift: 0.0,
            run: None,
            past: Vec::new(),
        })
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    // The new page takes over the old one's tree, so hover and presses go on as without a slide.
    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
        let state = tree.state.downcast_mut::<State<K, D>>();
        let now = clock::now();
        let motion = motion::current();
        if mem::replace(&mut state.motion, motion) != motion {
            state.rest();
        }
        state.rest_if_over(now);
        if state.key == self.key || !state.drawn {
            state.key = self.key;
            state.data.clone_from(self.data);
        } else {
            state.turn(self.key, self.data, now);
            state.rest_if_over(now);
        }
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let state = tree.state.downcast_mut::<State<K, D>>();
        for (at, page) in state.past.iter_mut().enumerate() {
            if at == self.past.len() {
                let picture = (self.view)(&page.data, true);
                page.tree.diff(&picture);
                self.past
                    .push((picture, layout::Node::default()));
            }
            let (picture, node) = &mut self.past[at];
            *node = picture
                .as_widget_mut()
                .layout(&mut page.tree, renderer, limits);
        }
        self.content
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        self.content
            .as_widget_mut()
            .operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        if let Event::Window(window::Event::RedrawRequested(now)) = event {
            let state = tree.state.downcast_mut::<State<K, D>>();
            state.drawn = true;
            if let Some(run) = state.run {
                state.shift = run.at(*now);
                if self.snap(state.shift * self.pitch(layout.bounds().width)) == 0.0 {
                    state.rest();
                    self.past.clear();
                } else {
                    shell.request_redraw();
                }
            }
        }
        self.content.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        self.content
            .as_widget()
            .mouse_interaction(
                &tree.children[0],
                layout,
                cursor,
                viewport,
                renderer,
            )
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
        let state = tree.state.downcast_ref::<State<K, D>>();
        if state.run.is_none() {
            self.content.as_widget().draw(
                &tree.children[0],
                renderer,
                theme,
                style,
                layout,
                cursor,
                viewport,
            );
            return;
        }
        let bounds = layout.bounds();
        let Some(clip) = bounds.intersection(viewport) else {
            return;
        };
        let pitch = self.pitch(bounds.width);
        let shift = self.snap(state.shift * pitch);
        let page = |renderer: &mut Renderer,
                    content: &Element<'_, Message>,
                    tree: &Tree,
                    layout: Layout<'_>,
                    cursor: mouse::Cursor,
                    x: f32| {
            if x.abs() >= bounds.width {
                return;
            }
            let by = Vector::new(x, 0.0);
            renderer.with_translation(by, |renderer| {
                content.as_widget().draw(
                    tree,
                    renderer,
                    theme,
                    style,
                    layout,
                    cursor,
                    &(clip - by),
                );
            });
        };
        // A viewport alone cuts texts and images but no quads.
        renderer.with_layer(clip, |renderer| {
            for (past, (picture, node)) in state.past.iter().zip(&self.past) {
                page(
                    renderer,
                    picture,
                    &past.tree,
                    Layout::with_offset(layout.position() - Point::ORIGIN, node),
                    mouse::Cursor::Unavailable,
                    shift + f32::from(past.place) * pitch,
                );
            }
            page(
                renderer,
                &self.content,
                &tree.children[0],
                layout,
                cursor,
                shift,
            );
        });
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            layout,
            renderer,
            viewport,
            translation,
        )
    }
}

impl<'a, K, D, Message> From<Slide<'a, K, D, Message>> for Element<'a, Message>
where
    K: Copy + Ord + 'static,
    D: Clone + 'static,
    Message: 'a,
{
    fn from(slide: Slide<'a, K, D, Message>) -> Self {
        Element::new(slide)
    }
}
