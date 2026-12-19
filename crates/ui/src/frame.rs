//! The frame of the bar popovers: the card without its shadow, filling its surface.

use iced::widget::{Container, container};
use iced::{Element, Length, Size};

use crate::{Theme, card_style};

pub fn panel_frame<'a, Message: 'a>(
    theme: &Theme,
    content: impl Into<Element<'a, Message>>,
) -> Container<'a, Message> {
    let style = card_style(theme, false);
    container(content)
        .padding(theme.sizes.panel_padding)
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |_| style)
}

impl Theme {
    pub fn frame_size(&self, content: Size) -> Size {
        let padding = 2.0 * self.sizes.panel_padding;
        content.expand(Size::new(padding, padding))
    }
}
