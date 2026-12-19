//! A tooltip: a small solid label that opens after a short hover.

use std::time::Duration;

use iced::font::Weight;
use iced::widget::text::Wrapping;
use iced::widget::tooltip::Position;
use iced::widget::{container, tooltip};
use iced::{Background, Border, Element};

use crate::Theme;
use crate::text::{self, Tone};

const DELAY: Duration = Duration::from_millis(600);

pub fn tip<'a, Message: 'a>(
    theme: &Theme,
    content: impl Into<Element<'a, Message>>,
    label: &'a str,
    position: Position,
) -> Element<'a, Message> {
    let (surface, edge) = (theme.colors.solid, theme.colors.border);
    tooltip(
        content,
        container(
            text::label(theme, label, Tone::Primary, Weight::Normal)
                .size(12)
                .wrapping(Wrapping::None),
        )
        .padding([4, 8])
        .style(move |_| container::Style {
            background: Some(Background::Color(surface)),
            border: Border { color: edge, width: 1.0, radius: 6.0.into() },
            ..container::Style::default()
        }),
        position,
    )
    .gap(6)
    .delay(DELAY)
    .into()
}
