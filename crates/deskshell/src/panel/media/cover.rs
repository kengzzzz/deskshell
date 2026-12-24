//! The art on its plate, which crossfades to new art.

use std::mem;
use std::time::{Duration, Instant};

use deskshell_ui::anim::{clock, motion, progress};
use deskshell_ui::theme::dim;
use iced::advanced::image::{self, Allocation, Handle, Renderer as _};
use iced::advanced::layout::{self, Layout};
use iced::advanced::text::paragraph::Plain;
use iced::advanced::text::{self, Paragraph as _, Renderer as _};
use iced::advanced::widget::{Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell, renderer};
use iced::widget::container;
use iced::{
    Background, Border, Color, Element, Event, Font, Length, Pixels, Point, Rectangle, Renderer,
    Size, Theme, mouse, window,
};

use super::fade::{Gate, Other};

/// Art comes later than its title, from a file or the network. The last cover stays this long
/// for it, so the note does not flash between two covers. A wait, so no scale changes it.
pub const HOLD: Duration = Duration::from_millis(400);
/// More pictures than this at once are too faint to tell apart.
const MOST_UNDER: usize = 4;

type Paragraph = <Renderer as text::Renderer>::Paragraph;

#[derive(Debug, Clone, Copy)]
pub struct Picture<'a> {
    pub handle: &'a Handle,
    pub opaque: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct Note {
    pub glyph: &'static str,
    pub font: Font,
    pub size: f32,
    pub color: Color,
}

#[derive(Debug, Clone, Copy)]
pub struct Cover<'a> {
    pub art: Option<Picture<'a>>,
    /// Without art: it may still come.
    pub late: bool,
    pub note: Note,
    pub plate: Color,
    pub side: f32,
    pub radius: f32,
    pub player: &'a str,
    pub on_other: Other,
}

#[derive(Debug)]
enum Face {
    Note,
    Art { handle: Handle, opaque: bool, loaded: Option<Allocation> },
}

impl Face {
    fn new(art: Option<Picture<'_>>) -> Self {
        art.map_or(Self::Note, |Picture { handle, opaque }| {
            Self::Art { handle: handle.clone(), opaque, loaded: None }
        })
    }

    fn shows(&self, art: Option<Picture<'_>>) -> bool {
        match (self, art) {
            (Self::Note, None) => true,
            (Self::Art { handle, .. }, Some(art)) => handle.id() == art.handle.id(),
            _ => false,
        }
    }

    /// How much is left of this one under `top`. Opaque art hides what is below it, so that
    /// stays whole and the plate never shines through. The note is text, which a renderer draws
    /// above every image, so it always fades.
    fn left(&self, top: &Self, shown: f32) -> f32 {
        match (self, top) {
            (Self::Art { .. }, Self::Art { opaque: true, .. }) => 1.0,
            _ => 1.0 - shown,
        }
    }
}

#[derive(Debug)]
struct State {
    gate: Gate,
    frame: Instant,
    /// What was on screen at the last change, with its opacity then.
    under: Vec<(Face, f32)>,
    top: Face,
    start: Option<Instant>,
    /// Since when `top` is the cover of an earlier track.
    stale: Option<Instant>,
    note: Plain<Paragraph>,
}

impl State {
    fn new(cover: &Cover<'_>) -> Self {
        Self {
            gate: Gate::new(cover.player),
            frame: clock::now(),
            under: Vec::new(),
            top: Face::new(cover.art),
            start: None,
            stale: None,
            note: Plain::default(),
        }
    }

    /// As of the last frame.
    fn shown(&self) -> f32 {
        self.start.map_or(1.0, |start| {
            progress(self.frame, start, motion::length(motion::TRAVEL))
        })
    }

    fn rest(&mut self) {
        self.under.clear();
        self.start = None;
    }

    fn turn(&mut self, face: Face, start: Instant) {
        let shown = self.shown();
        let before = mem::replace(&mut self.top, face);
        self.start = Some(start);
        // Never drawn, as when tracks are skipped faster than frames come.
        if shown == 0.0 {
            return;
        }
        if shown == 1.0 {
            self.under.clear();
        }
        for (face, opacity) in &mut self.under {
            *opacity *= face.left(&before, shown);
        }
        if self.under.len() == MOST_UNDER {
            self.under.remove(1);
        }
        self.under.push((before, shown));
    }

    /// Drops the old art once the new art covers it.
    fn release(&mut self, now: Instant) {
        if self
            .start
            .is_some_and(|start| progress(now, start, motion::length(motion::TRAVEL)) >= 1.0)
        {
            self.rest();
        }
    }

    fn give_up(&mut self, now: Instant) {
        if let Some(end) = self.stale.map(|since| since + HOLD)
            && (now >= end || motion::off())
        {
            self.stale = None;
            self.turn(Face::Note, end.min(now));
        }
    }

    fn sync(&mut self, cover: &Cover<'_>, now: Instant) {
        let seen = self
            .gate
            .look(cover.player, cover.on_other, now);
        if seen.ended {
            if self.stale.take().is_some() {
                self.turn(Face::Note, now);
            }
            self.rest();
        }
        self.give_up(now);
        self.release(now);
        if self.top.shows(cover.art) {
            self.stale = None;
            return;
        }
        if cover.art.is_none() && cover.late && !seen.other && !motion::off() {
            self.stale.get_or_insert(now);
            return;
        }
        self.stale = None;
        self.turn(Face::new(cover.art), now);
        if !seen.plays {
            self.rest();
        }
    }
}

impl<Message> Widget<Message, Theme, Renderer> for Cover<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::new(self))
    }

    fn diff(&self, tree: &mut Tree) {
        tree.state
            .downcast_mut::<State>()
            .sync(self, clock::now());
    }

    fn size(&self) -> Size<Length> {
        Size::new(self.side.into(), self.side.into())
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        _limits: &layout::Limits,
    ) -> layout::Node {
        let State { top, note, .. } = tree.state.downcast_mut::<State>();
        // The first draw needs it on the GPU, see `deskshell_ui::Picture`.
        if let Face::Art { handle, loaded: loaded @ None, .. } = top {
            *loaded = renderer.load_image(handle).ok();
        }
        let size = Size::new(self.side, self.side);
        note.update(text::Text {
            content: self.note.glyph,
            bounds: size,
            size: Pixels(self.note.size),
            line_height: text::LineHeight::default(),
            font: self.note.font,
            align_x: text::Alignment::Default,
            align_y: iced::alignment::Vertical::Top,
            shaping: text::Shaping::default(),
            wrapping: text::Wrapping::default(),
        });
        layout::Node::new(size)
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        _layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _renderer: &Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _viewport: &Rectangle,
    ) {
        let Event::Window(window::Event::RedrawRequested(now)) = event else {
            return;
        };
        let state = tree.state.downcast_mut::<State>();
        state.give_up(*now);
        state.frame = *now;
        state.release(*now);
        if state.start.is_some() {
            shell.request_redraw();
        } else if let Some(since) = state.stale {
            shell.request_redraw_at(since + HOLD);
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        _theme: &Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        if !bounds.intersects(viewport) {
            return;
        }
        container::draw_background(
            renderer,
            &container::Style {
                background: Some(Background::Color(self.plate)),
                border: Border { radius: self.radius.into(), ..Border::default() },
                ..container::Style::default()
            },
            bounds,
        );
        let state = tree.state.downcast_ref::<State>();
        let mut face = |face: &Face, opacity: f32| match face {
            Face::Note => {
                let note = state.note.raw();
                let size = note.min_bounds();
                let at = Point::new(
                    bounds.x + (bounds.width - size.width) / 2.0,
                    bounds.y + (bounds.height - size.height) / 2.0,
                );
                renderer.fill_paragraph(note, at, dim(self.note.color, opacity), *viewport);
            }
            Face::Art { handle, .. } => renderer.draw_image(
                image::Image::new(handle.clone())
                    .opacity(opacity)
                    .snap(true),
                bounds,
                bounds,
            ),
        };
        let shown = state.shown();
        for (under, opacity) in &state.under {
            face(under, opacity * under.left(&state.top, shown));
        }
        face(&state.top, shown);
    }
}

impl<'a, Message: 'a> From<Cover<'a>> for Element<'a, Message> {
    fn from(cover: Cover<'a>) -> Self {
        Element::new(cover)
    }
}
