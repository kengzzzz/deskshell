//! The view of a closed surface: nothing new is presented, so its last frame stays.

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::widget::{Tree, Widget, tree};
use iced::{Element, Length, Rectangle, Renderer, Size, Theme, mouse};

// The compositor fades out a copy of the last buffer. An empty frame between the close and the
// removal of the surface would leave it nothing to fade.
pub fn hold<'a, Message: 'a>() -> Element<'a, Message> {
    Element::new(Hold)
}

struct Hold;

impl<Message> Widget<Message, Theme, Renderer> for Hold {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Self>()
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(
        &mut self,
        _tree: &mut Tree,
        _renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        layout::atomic(limits, Length::Fill, Length::Fill)
    }

    fn draw(
        &self,
        _tree: &Tree,
        renderer: &mut Renderer,
        _theme: &Theme,
        _style: &renderer::Style,
        _layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        if let Renderer::Primary(renderer) = renderer {
            renderer.hold();
        }
    }
}
