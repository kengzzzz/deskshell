//! One pixel lines between a card's sections.

use iced::widget::{Container, Space, container};
use iced::{Background, Length};

use crate::Theme;

pub fn horizontal<'a, Message: 'a>(theme: &Theme) -> Container<'a, Message> {
    line(theme)
        .width(Length::Fill)
        .height(1)
}

pub fn vertical<'a, Message: 'a>(theme: &Theme) -> Container<'a, Message> {
    line(theme)
        .width(1)
        .height(Length::Fill)
}

fn line<'a, Message: 'a>(theme: &Theme) -> Container<'a, Message> {
    let color = theme.colors.border_muted;
    container(Space::new()).style(move |_| container::Style {
        background: Some(Background::Color(color)),
        ..container::Style::default()
    })
}
