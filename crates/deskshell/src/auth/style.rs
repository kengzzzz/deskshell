//! Pieces the sheets, the keyring prompt and the touch prompt share.

use deskshell_ui::Theme;
use deskshell_ui::fade_through::{self, inked};
use deskshell_ui::text::{Tone, mixed};
use iced::font::Weight;
use iced::widget::text::{LineHeight, Wrapping};
use iced::widget::{Space, Text, container, stack, text};
use iced::{Background, Border, Color, Element, Length};

pub const WIDTH: u32 = 700;
pub const MARGIN: f32 = 24.0;
pub const SIDE: f32 = 28.0;
pub const INDICATOR_CORE: f32 = 24.0;
pub const INDICATOR: f32 = INDICATOR_CORE * 2.5;
pub const LINE: f32 = 1.3;
const BORDER: f32 = 1.0;
/// What a field says while its prompt is without the keyboard. Hyprland gives it back when the
/// pointer comes, but while a window's menu is open only a click does.
pub const AWAY: &str = "Click here to type";
/// How much of a field shows then.
pub const AWAY_OPACITY: f32 = 0.4;

pub fn label<'a>(
    theme: &Theme,
    content: &'a str,
    size: f32,
    weight: Weight,
    color: Color,
) -> Text<'a> {
    text(content)
        .font(theme.font(weight))
        .size(size)
        .line_height(LineHeight::Relative(LINE))
        .style(inked(color))
}

pub fn mixed_label<'a, Message: 'a>(
    theme: &Theme,
    content: &'a str,
    size: f32,
    weight: Weight,
    color: Color,
) -> Element<'a, Message> {
    mixed(theme, content, Tone::Primary, weight)
        .size(size)
        .line_height(LineHeight::Relative(LINE))
        .style(inked(color))
        .wrapping(Wrapping::Word)
        .width(Length::Fill)
        .into()
}

/// An iced quad blends its border over its own fill, which darkens a translucent edge. So the
/// border is a quad with no fill, and the fill a second quad 1 px inside it.
pub fn frame<'a, Message: 'a>(
    theme: &Theme,
    content: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    let colors = theme.colors;
    let radius = theme.sizes.panel_radius;
    let fill = container(
        Space::new()
            .width(Length::Fill)
            .height(Length::Fill),
    )
    .style(move |_| container::Style {
        background: Some(Background::Color(colors.glass_dense)),
        border: Border { radius: (radius - BORDER).into(), ..Border::default() },
        ..container::Style::default()
    });
    let ring = container(fill)
        .padding(BORDER)
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |_| container::Style {
            border: Border { color: colors.border, width: BORDER, radius: radius.into() },
            ..container::Style::default()
        });
    // A form laid out before its surface has grown must not draw into the clear rows below.
    stack![ring, content.into()]
        .width(Length::Fill)
        .height(Length::Fill)
        .clip(true)
        .into()
}

/// The room a form has on its card. iced's container takes its top padding from a content that is
/// too tall, so the form stands in a box that never is, and is cut at the card's bottom.
pub fn body<'a, Message: 'a>(form: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    container(form)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

pub fn badge<'a, Message: 'a>(
    name: &'a str,
    size: f32,
    icon_size: f32,
    fill: Color,
    ink: Color,
) -> Element<'a, Message> {
    container(
        deskshell_ui::icon(name)
            .size(icon_size)
            .fill(true)
            .color(ink),
    )
    .center(size)
    .style(move |_| container::Style {
        background: Some(Background::Color(fade_through::ink(fill))),
        border: Border { radius: (size / 2.0).into(), ..Border::default() },
        ..container::Style::default()
    })
    .into()
}
