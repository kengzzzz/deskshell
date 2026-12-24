//! The window cards over the lanes. Each glides to its place when the windows change.

use std::any::Any;
use std::time::{Duration, Instant};

use deskshell_ui::anim::{Spring, clock, motion};
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Quad};
use iced::advanced::widget::{Id, Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Renderer as _, Shell};
use iced::window::{self, RedrawRequest};
use iced::{Border, Color, Element, Event, Length, Point, Rectangle, Size, Theme, mouse};

/// How long a dropped card stays where the pointer left it when Hyprland does not answer. The
/// answer moves the card. It took up to 146 ms in a slow guest.
pub const ANSWER: Duration = Duration::from_millis(250);

/// How far ahead a glide looks for its next step, and how exactly it finds it.
const LOOK: Duration = Duration::from_millis(64);
const STEP: Duration = Duration::from_micros(250);

/// An overlap this deep hides all of the card below.
const COVERED: f32 = 24.0;

/// Where a drag ended, on the surface.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Landing {
    pub at: Instant,
    pub address: u64,
    pub place: Rectangle,
    /// Hyprland was asked to move the window.
    pub waits: bool,
}

/// Counts the changes of the windows. Only they make cards glide, a scroll or a hover does not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Revision {
    pub count: u64,
    /// The newest change that must not glide. One rebuild can bring several changes.
    pub jump: u64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    pub address: u64,
    pub lane: i64,
    /// At rest, on the surface.
    pub rest: Rectangle,
    /// In the lane's row, and how far that is scrolled. A lane that moves takes its cards along.
    pub along: f32,
    pub scroll: f32,
}

/// The springs live in tree state, keyed by window. A frame only moves what is drawn, so it needs
/// no layout and no message.
pub struct Cards<'a, Message> {
    cards: Vec<Card<'a, Message>>,
    nodes: Vec<layout::Node>,
    strips: Rectangle,
    radius: f32,
    revision: Revision,
    landing: Option<Landing>,
    scale_factor: f32,
}

struct Card<'a, Message> {
    place: Place,
    backing: Color,
    content: Element<'a, Message>,
}

impl<'a, Message> Cards<'a, Message> {
    /// `strips` is what the lanes' strips and the list of lanes show of the cards.
    pub fn new(strips: Rectangle, radius: f32, capacity: usize) -> Self {
        Self {
            cards: Vec::with_capacity(capacity),
            nodes: Vec::with_capacity(capacity),
            strips,
            radius,
            revision: Revision::default(),
            landing: None,
            scale_factor: 1.0,
        }
    }

    pub fn revision(mut self, revision: Revision) -> Self {
        self.revision = revision;
        self
    }

    pub fn landing(mut self, landing: Option<Landing>) -> Self {
        self.landing = landing;
        self
    }

    /// The surface's, above 0.
    pub fn scale_factor(mut self, scale_factor: f32) -> Self {
        self.scale_factor = scale_factor;
        self
    }

    /// Cards of one lane come in a row. `backing` hides what a moving card passes over.
    pub fn push(&mut self, place: Place, backing: Color, content: impl Into<Element<'a, Message>>) {
        self.cards
            .push(Card { place, backing, content: content.into() });
    }
}

/// Finds the card drawn at a point of the widget.
pub struct CardAt {
    point: Point,
    seen: bool,
    pub card: Option<(u64, Rectangle)>,
}

impl CardAt {
    pub fn new(point: Point) -> Self {
        Self { point, seen: false, card: None }
    }
}

impl Operation for CardAt {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        if !self.seen {
            operate(self);
        }
    }

    fn custom(&mut self, _id: Option<&Id>, _bounds: Rectangle, state: &mut dyn Any) {
        if let Some(state) = state.downcast_ref::<State>() {
            self.seen = true;
            self.card = state.card_at(self.point);
        }
    }
}

#[derive(Debug)]
struct State {
    slots: Vec<Slot>,
    strips: Rectangle,
    surface: Option<Size>,
    changes: u64,
    landed: Option<Instant>,
    motion: motion::State,
}

#[derive(Debug)]
struct Slot {
    place: Place,
    // Only how far each is from its target counts, so a scroll moves a card with no lag.
    left: Spring,
    right: Spring,
    top: Spring,
    held: Option<Held>,
    dropped: bool,
    new: bool,
    shown: Rectangle,
}

#[derive(Debug, Clone, Copy)]
struct Held {
    place: Rectangle,
    until: Instant,
}

/// From back to front.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Level {
    Rests,
    Slides,
    /// At its place at once, while its neighbours still make room.
    New,
    Flies,
    Dropped,
}

const ABOVE: [Level; 4] = [Level::Slides, Level::New, Level::Flies, Level::Dropped];

fn glide(from: f32, to: f32, start: Instant) -> Spring {
    let mut spring = Spring::new(from);
    spring.set(to, start);
    spring
}

fn left_over(spring: &Spring) -> f32 {
    spring.value() - spring.target()
}

/// What is left of the way in whole physical pixels.
fn snapped(spring: &Spring, scale_factor: f32) -> f32 {
    (left_over(spring) * scale_factor).round() / scale_factor
}

/// When the spring is drawn elsewhere or rests, at the latest at `next`. The slow end of a glide
/// draws nothing new for several frames at a time.
fn next_step(
    spring: &Spring,
    now: Instant,
    scale_factor: f32,
    next: RedrawRequest,
) -> RedrawRequest {
    let most = match next {
        RedrawRequest::NextFrame => return next,
        RedrawRequest::At(at) => at
            .saturating_duration_since(now)
            .min(LOOK),
        RedrawRequest::Wait => LOOK,
    };
    if left_over(spring) * spring.velocity() > 0.0 {
        // It turns first, so it can come back to where it is drawn now.
        return RedrawRequest::NextFrame;
    }
    let here = snapped(spring, scale_factor);
    let changes = |after: Duration| {
        let mut later = *spring;
        !later.settle(now + after, scale_factor) || snapped(&later, scale_factor) != here
    };
    let mut after = most.saturating_sub(STEP);
    if !changes(after) {
        return RedrawRequest::At(now + most);
    }
    let mut before = Duration::ZERO;
    while after - before > STEP {
        let middle = (before + after) / 2;
        if changes(middle) {
            after = middle;
        } else {
            before = middle;
        }
    }
    RedrawRequest::At(now + after)
}

impl Slot {
    fn new(place: Place) -> Self {
        Self {
            place,
            left: Spring::new(0.0),
            right: Spring::new(0.0),
            top: Spring::new(0.0),
            held: None,
            dropped: false,
            new: false,
            shown: place.rest,
        }
    }

    fn springs(&mut self) -> [&mut Spring; 3] {
        [&mut self.left, &mut self.right, &mut self.top]
    }

    fn level(&self) -> Level {
        if self.held.is_some() || self.dropped {
            Level::Dropped
        } else if self.top.moving() {
            Level::Flies
        } else if self.new {
            Level::New
        } else if self.left.moving() || self.right.moving() {
            Level::Slides
        } else {
            Level::Rests
        }
    }

    fn land(&mut self) {
        for spring in self.springs() {
            spring.jump(spring.target());
        }
        self.held = None;
        self.dropped = false;
    }

    /// A card in the air keeps its place on the surface, any other its place in the lane.
    fn follow(&mut self, place: &Place, now: Instant) {
        let before = self.place;
        let flies = before.lane != place.lane || self.top.moving();
        let (left, top) = if flies {
            (
                place.rest.x - before.rest.x,
                place.rest.y - before.rest.y,
            )
        } else {
            let scrolled = place.scroll - before.scroll;
            (place.along - before.along - scrolled, 0.0)
        };
        let right = left + place.rest.width - before.rest.width;
        self.place = *place;
        if let Some(held) = self.held {
            let same = before.lane == place.lane
                && before.along == place.along
                && before.rest.width == place.rest.width;
            if !same {
                self.release(held.place, now);
            }
            return;
        }
        for (spring, way) in self
            .springs()
            .into_iter()
            .zip([left, right, top])
        {
            spring.set(spring.target() + way, now);
        }
    }

    fn drop_at(&mut self, landing: &Landing) {
        self.dropped = true;
        if landing.waits {
            self.held = Some(Held { place: landing.place, until: landing.at + ANSWER });
        } else {
            self.release(landing.place, landing.at);
        }
    }

    fn release(&mut self, from: Rectangle, start: Instant) {
        let rest = self.place.rest;
        self.held = None;
        self.left = glide(from.x, rest.x, start);
        self.right = glide(from.x + from.width, rest.x + rest.width, start);
        self.top = glide(from.y, rest.y, start);
    }

    /// The next frame it needs, at the latest at `next`.
    fn step(&mut self, now: Instant, scale_factor: f32, next: RedrawRequest) -> RedrawRequest {
        if let Some(held) = self.held {
            if now < held.until {
                return next.min(RedrawRequest::At(held.until));
            }
            self.release(held.place, held.until);
        }
        let mut next = next;
        let mut moving = false;
        for spring in self.springs() {
            if spring.settle(now, scale_factor) {
                moving = true;
                next = next_step(spring, now, scale_factor, next);
            }
        }
        self.dropped &= moving;
        next
    }

    /// Whole physical pixels away from the place at rest, so texts keep their subpixel phase. The
    /// edges round, not the width, so the gap to a neighbour that moves along stays the same.
    fn show(&mut self, scale_factor: f32) {
        let rest = self.place.rest;
        if let Some(held) = self.held {
            self.shown = Rectangle { height: rest.height, ..held.place };
            return;
        }
        let snap = |spring| snapped(spring, scale_factor);
        let left = snap(&self.left);
        self.shown = Rectangle {
            x: rest.x + left,
            y: rest.y + snap(&self.top),
            width: rest.width + (snap(&self.right) - left),
            height: rest.height,
        };
    }
}

impl State {
    fn lane(&self, slot: &Slot) -> Rectangle {
        Rectangle { y: slot.place.rest.y, height: slot.place.rest.height, ..self.strips }
    }

    /// Nothing cuts a held card, as nothing cut it in the hand. Once it glides, the sides that cut
    /// it at rest do.
    fn clip(&self, slot: &Slot) -> Option<Rectangle> {
        let strips = self.strips;
        match slot.level() {
            Level::Rests => self.lane(slot).intersection(&strips),
            Level::Slides | Level::New | Level::Flies => Some(strips),
            Level::Dropped => {
                let shown = slot.shown;
                let rest = if slot.held.is_some() { strips } else { slot.place.rest };
                let low = |edge: f32, rest: f32, shown: f32| {
                    if rest < edge { edge } else { edge.min(shown) }
                };
                let high = |edge: f32, rest: f32, shown: f32| {
                    if rest > edge { edge } else { edge.max(shown) }
                };
                let x = low(strips.x, rest.x, shown.x);
                let y = low(strips.y, rest.y, shown.y);
                let right = high(
                    strips.x + strips.width,
                    rest.x + rest.width,
                    shown.x + shown.width,
                );
                let bottom = high(
                    strips.y + strips.height,
                    rest.y + rest.height,
                    shown.y + shown.height,
                );
                Some(Rectangle { x, y, width: right - x, height: bottom - y })
            }
        }
    }

    fn at_level(&self, level: Level) -> impl DoubleEndedIterator<Item = usize> + '_ {
        self.slots
            .iter()
            .enumerate()
            .filter(move |(_, slot)| slot.level() == level)
            .map(|(index, _)| index)
    }

    fn card_at(&self, point: Point) -> Option<(u64, Rectangle)> {
        ABOVE
            .into_iter()
            .rev()
            .chain([Level::Rests])
            .flat_map(|level| self.at_level(level).rev())
            .map(|index| &self.slots[index])
            .find(|slot| {
                slot.shown.contains(point)
                    && self
                        .clip(slot)
                        .is_some_and(|clip| clip.contains(point))
            })
            .map(|slot| (slot.place.address, slot.shown))
    }

    /// How much a card has to hide of what lies under it, 0 to 1. It follows the overlap, so a
    /// card that is seen already never changes its look in one frame.
    fn cover(&self, index: usize) -> f32 {
        let slot = &self.slots[index];
        let level = slot.level();
        let over_cards = self
            .slots
            .iter()
            .enumerate()
            .filter(|(other, below)| (below.level(), *other) < (level, index))
            .filter_map(|(_, below)| slot.shown.intersection(&below.shown))
            .fold(0.0, |most: f32, overlap| {
                most.max(overlap.width.min(overlap.height))
            });
        let outside = if level == Level::Dropped { self.outside(slot) } else { 0.0 };
        (over_cards.max(outside) / COVERED).min(1.0)
    }

    /// How far a card sticks out of its lane.
    fn outside(&self, slot: &Slot) -> f32 {
        let part = |bounds: Option<Rectangle>| bounds.unwrap_or_default().size();
        let seen = self
            .clip(slot)
            .and_then(|clip| clip.intersection(&slot.shown));
        let inside = seen.and_then(|seen| seen.intersection(&self.lane(slot)));
        let (seen, inside) = (part(seen), part(inside));
        (seen.width - inside.width).max(seen.height - inside.height)
    }

    /// A change of the motion settings ends what plays, not what starts after it.
    fn check_motion(&mut self) {
        let motion = motion::current();
        if motion != self.motion {
            self.motion = motion;
            self.slots
                .iter_mut()
                .for_each(Slot::land);
        }
    }

    fn step(&mut self, now: Instant, scale_factor: f32) -> RedrawRequest {
        self.check_motion();
        let mut next = RedrawRequest::Wait;
        for slot in &mut self.slots {
            next = slot.step(now, scale_factor, next);
            slot.show(scale_factor);
        }
        if next == RedrawRequest::Wait {
            for slot in &mut self.slots {
                slot.new = false;
            }
        }
        next
    }
}

fn lay_out<Message>(
    card: &mut Card<'_, Message>,
    tree: &mut Tree,
    renderer: &iced::Renderer,
    size: Size,
) -> layout::Node {
    card.content
        .as_widget_mut()
        .layout(tree, renderer, &layout::Limits::new(size, size))
}

fn placed<'a>(layout: Layout<'_>, shown: Rectangle, node: &'a layout::Node) -> Layout<'a> {
    Layout::with_offset(
        layout.position() - Point::ORIGIN + (shown.position() - Point::ORIGIN),
        node,
    )
}

impl<Message> Widget<Message, Theme, iced::Renderer> for Cards<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State {
            slots: self
                .cards
                .iter()
                .map(|card| Slot::new(card.place))
                .collect(),
            strips: self.strips,
            surface: None,
            changes: self.revision.count,
            landed: self.landing.map(|landing| landing.at),
            motion: motion::current(),
        })
    }

    fn children(&self) -> Vec<Tree> {
        self.cards
            .iter()
            .map(|card| Tree::new(&card.content))
            .collect()
    }

    // Trees and slots move together by window before any card is diffed, as in `presence`.
    fn diff(&self, tree: &mut Tree) {
        let Tree { state, children: trees, .. } = tree;
        let state = state.downcast_mut::<State>();
        state.check_motion();
        let now = clock::now();
        let changed = state.changes != self.revision.count;
        let jumps = state.changes < self.revision.jump;
        state.changes = self.revision.count;
        state.strips = self.strips;
        let slots = &mut state.slots;
        for (at, card) in self.cards.iter().enumerate() {
            match slots[at..]
                .iter()
                .position(|slot| slot.place.address == card.place.address)
            {
                Some(ahead) => {
                    slots[at..=at + ahead].rotate_right(1);
                    trees[at..=at + ahead].rotate_right(1);
                    trees[at].diff(&card.content);
                }
                None => {
                    slots.insert(at, Slot { new: !jumps, ..Slot::new(card.place) });
                    trees.insert(at, Tree::new(&card.content));
                }
            }
            let slot = &mut slots[at];
            if jumps {
                slot.land();
            } else if changed {
                slot.follow(&card.place, now);
            }
            slot.place = card.place;
        }
        slots.truncate(self.cards.len());
        trees.truncate(self.cards.len());

        if let Some(landing) = &self.landing
            && state.landed != Some(landing.at)
        {
            state.landed = Some(landing.at);
            if !motion::off()
                && let Some(slot) = slots
                    .iter_mut()
                    .find(|slot| slot.place.address == landing.address)
            {
                slot.drop_at(landing);
            }
        }
        for slot in slots {
            slot.show(self.scale_factor);
        }
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let size = limits.max();
        let state = tree.state.downcast_mut::<State>();
        if state
            .surface
            .replace(size)
            .is_some_and(|before| before != size)
        {
            for slot in &mut state.slots {
                slot.land();
                slot.show(self.scale_factor);
            }
        }
        self.nodes.clear();
        for ((card, tree), slot) in self
            .cards
            .iter_mut()
            .zip(&mut tree.children)
            .zip(&state.slots)
        {
            self.nodes
                .push(lay_out(card, tree, renderer, slot.shown.size()));
        }
        // The cards are not children of this node, so a frame can move them without a layout.
        layout::Node::new(size)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        let state = tree.state.downcast_mut::<State>();
        operation.custom(None, layout.bounds(), state);
        operation.traverse(&mut |operation| {
            for (((card, tree), slot), node) in self
                .cards
                .iter_mut()
                .zip(&mut tree.children)
                .zip(&state.slots)
                .zip(&self.nodes)
            {
                card.content.as_widget_mut().operate(
                    tree,
                    placed(layout, slot.shown, node),
                    renderer,
                    operation,
                );
            }
        });
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<State>();
        let frame = matches!(
            event,
            Event::Window(window::Event::RedrawRequested(_))
        );
        if let Event::Window(window::Event::RedrawRequested(now)) = event {
            shell.request_redraw_at(state.step(*now, self.scale_factor));
        }
        for (((card, tree), slot), node) in self
            .cards
            .iter_mut()
            .zip(&mut tree.children)
            .zip(&state.slots)
            .zip(&mut self.nodes)
        {
            if frame && node.size() != slot.shown.size() {
                *node = lay_out(card, tree, renderer, slot.shown.size());
            }
            card.content.as_widget_mut().update(
                tree,
                event,
                placed(layout, slot.shown, node),
                cursor,
                renderer,
                clipboard,
                shell,
                viewport,
            );
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        let over = cursor
            .position_in(layout.bounds())
            .and_then(|point| {
                tree.state
                    .downcast_ref::<State>()
                    .card_at(point)
            });
        if over.is_some() { mouse::Interaction::Pointer } else { mouse::Interaction::default() }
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
        let state = tree.state.downcast_ref::<State>();
        let offset = layout.position() - Point::ORIGIN;
        let draw_card = |renderer: &mut iced::Renderer, index: usize, clip: &Rectangle| {
            let layout = placed(
                layout,
                state.slots[index].shown,
                &self.nodes[index],
            );
            if layout.bounds().intersects(clip) {
                self.cards[index]
                    .content
                    .as_widget()
                    .draw(
                        &tree.children[index],
                        renderer,
                        theme,
                        style,
                        layout,
                        cursor,
                        clip,
                    );
            }
        };
        let mut first = 0;
        for lane in state
            .slots
            .chunk_by(|a, b| a.place.lane == b.place.lane)
        {
            let start = first;
            first += lane.len();
            let Some(clip) = state
                .lane(&lane[0])
                .intersection(&state.strips)
                .and_then(|clip| (clip + offset).intersection(viewport))
            else {
                continue;
            };
            renderer.with_layer(clip, |renderer| {
                for (index, slot) in (start..).zip(lane) {
                    if slot.level() == Level::Rests {
                        draw_card(renderer, index, &clip);
                    }
                }
            });
        }
        // iced draws all texts of a layer over all its quads, so cards that overlap need their own.
        for index in ABOVE
            .into_iter()
            .flat_map(|level| state.at_level(level))
        {
            let slot = &state.slots[index];
            let Some(clip) = state
                .clip(slot)
                .and_then(|clip| (clip + offset).intersection(viewport))
            else {
                continue;
            };
            let cover = state.cover(index);
            let backing = self.cards[index].backing;
            renderer.with_layer(clip, |renderer| {
                if cover > 0.0 {
                    renderer.fill_quad(
                        Quad {
                            bounds: slot.shown + offset,
                            border: Border { radius: self.radius.into(), ..Border::default() },
                            ..Quad::default()
                        },
                        backing.scale_alpha(cover),
                    );
                }
                draw_card(renderer, index, &clip);
            });
        }
    }
}

impl<'a, Message: 'a> From<Cards<'a, Message>> for Element<'a, Message> {
    fn from(cards: Cards<'a, Message>) -> Self {
        Element::new(cards)
    }
}

#[cfg(test)]
mod tests;
