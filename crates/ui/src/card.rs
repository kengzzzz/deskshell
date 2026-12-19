//! The card every panel draws on: dense glass, a light edge, the panel radius and a shadow.

use iced::widget::{Container, container};
use iced::{Background, Border, Color, Element, Shadow, Vector};

use crate::Theme;

/// The shader peaks at half this alpha, 0.18, under the glass rule's `ignore_alpha = 0.2`.
/// More and Hyprland blurs a halo around the card.
pub const SHADOW: Shadow = Shadow {
    color: Color::from_rgba(0.0, 0.0, 0.0, 0.36),
    offset: Vector::new(0.0, 10.0),
    blur_radius: 30.0,
};

pub fn card<'a, Message: 'a>(
    theme: &Theme,
    content: impl Into<Element<'a, Message>>,
) -> Container<'a, Message> {
    let style = card_style(theme, true);
    container(content)
        .padding(theme.sizes.card_padding)
        .style(move |_| style)
}

pub fn card_style(theme: &Theme, shadow: bool) -> container::Style {
    container::Style {
        text_color: Some(theme.colors.text_primary),
        background: Some(Background::Color(card_fill(theme))),
        border: Border {
            color: card_edge(theme),
            width: 1.0,
            radius: theme.sizes.panel_radius.into(),
        },
        shadow: if shadow { SHADOW } else { Shadow::default() },
        ..container::Style::default()
    }
}

pub fn rounded_card(theme: &Theme, radius: f32) -> container::Style {
    let card = card_style(theme, false);
    container::Style { border: Border { radius: radius.into(), ..card.border }, ..card }
}

pub fn card_fill(theme: &Theme) -> Color {
    theme.colors.glass_dense
}

pub fn card_edge(theme: &Theme) -> Color {
    theme.colors.border
}

pub fn inner_radius(theme: &Theme, inset: f32) -> f32 {
    (theme.sizes.panel_radius - inset).max(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_inside_the_padding_follow_the_card() {
        let theme = Theme::default();
        assert_eq!(
            inner_radius(&theme, theme.sizes.card_padding),
            20.0
        );
        assert_eq!(inner_radius(&theme, 40.0), 0.0);
    }
}
