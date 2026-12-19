//! The keybindings card.

use deskshell_core::keybindings::{
    GROUP_PADDING_Y, GROUP_SPACING, Group, HEADING, LINE, LINE_SPACING, TABLE,
};
use deskshell_ui::text::{self, Tone};
use deskshell_ui::{
    Theme, card, clip_x, divider, icon, inner_radius, key_chip, scroll, search_field,
};
use iced::font::Weight;
use iced::keyboard::{Key, Modifiers, key};
use iced::widget::text::{Shaping, Wrapping};
use iced::widget::{Column, Row, Space, column, container, mouse_area, opaque, row, stack};
use iced::{Alignment, Background, Border, Element, Length, Padding};

use super::{BODY, Keybindings, Message};
use crate::panel::{self, Env};

const CARD_WIDTH: f32 = 1560.0;
const CARD_MARGIN: f32 = 40.0;
const INSET: f32 = 12.0;
const DIVIDER: f32 = 1.0;
const GROUP_PADDING_X: f32 = 14.0;
const CIRCLE: f32 = 28.0;

fn msg(message: Message) -> panel::Message {
    panel::Message::Keybindings(message)
}

impl Keybindings {
    pub fn view<'a>(&'a self, env: &Env<'a>) -> Element<'a, panel::Message> {
        let theme = env.theme;
        let colors = &theme.colors;

        let card_padding = theme.sizes.card_padding;
        let field = search_field(theme, &self.query)
            .placeholder("Search shortcuts or keys")
            .on_input(|text| msg(Message::Input(text)))
            .on_key(key_message);
        let inset = (INSET - card_padding).max(0.0);
        let radius = inner_radius(theme, card_padding + inset);
        let spacing = f32::from(GROUP_SPACING);

        // Filled columns come first and the empty ones keep their quarter of the width at the end.
        let mut columns = Row::with_capacity(self.columns.len()).spacing(spacing);
        for range in self
            .columns
            .iter()
            .filter(|range| !range.is_empty())
        {
            columns = columns.push(
                Column::with_children(
                    self.groups[range.clone()]
                        .iter()
                        .zip(&self.counts[range.clone()])
                        .map(|(group, count)| self.group(theme, group, count, radius)),
                )
                .spacing(spacing)
                .width(Length::Fill),
            );
        }
        for _ in self
            .columns
            .iter()
            .filter(|range| range.is_empty())
        {
            columns = columns.push(Space::new().width(Length::Fill));
        }
        let body = scroll(container(columns).padding(inset))
            .id(BODY)
            .on_scroll(|viewport| msg(Message::Viewport(viewport.bounds().height)))
            .width(Length::Fill)
            .height(Length::Fill);
        let body: Element<'a, panel::Message> = if self.groups.is_empty() {
            stack![
                body,
                container(
                    text::label(
                        theme,
                        "No matching keybindings",
                        Tone::Secondary,
                        Weight::Normal
                    )
                    .size(15)
                )
                .center(Length::Fill),
            ]
            .into()
        } else {
            body.into()
        };

        let card = card(
            theme,
            column![field, divider::horizontal(theme).height(DIVIDER), body].spacing(card_padding),
        )
        .width(Length::Fill)
        .max_width(CARD_WIDTH)
        .height(card_height(card_padding, inset, self.tallest));

        let backdrop = colors.overlay_backdrop;
        mouse_area(
            container(opaque(card))
                .padding(CARD_MARGIN)
                .center(Length::Fill)
                .style(move |_| container::Style {
                    background: Some(Background::Color(backdrop)),
                    ..container::Style::default()
                }),
        )
        .on_press(panel::Message::Backdrop)
        .into()
    }

    fn group<'a>(
        &'a self,
        theme: &'a Theme,
        group: &'a Group,
        count: &'a str,
        radius: f32,
    ) -> Element<'a, panel::Message> {
        let colors = &theme.colors;
        let (title, symbol) = TABLE
            .displayed(group.rank)
            .map_or(("", ""), |category| {
                (category.title, category.symbol)
            });
        let circle_background = colors.tint_container;
        let circle = container(
            icon(symbol)
                .size(16.0)
                .fill(true)
                .color(colors.tint),
        )
        .center(CIRCLE)
        .style(move |_| container::Style {
            background: Some(Background::Color(circle_background)),
            border: Border { radius: (CIRCLE / 2.0).into(), ..Border::default() },
            ..container::Style::default()
        });
        let heading = row![
            circle,
            container(
                iced::widget::text(title)
                    .font(theme.font(Weight::Bold))
                    .size(14)
                    .color(colors.text_primary)
                    .wrapping(Wrapping::None),
            )
            .width(Length::Fill)
            .clip(true),
            text::label(theme, count, Tone::Muted, Weight::Normal).size(12),
        ]
        .spacing(10)
        .align_y(Alignment::Center);
        let mut lines = Column::with_capacity(group.rows.len() + 1)
            .spacing(f32::from(LINE_SPACING))
            .push(container(heading).height(f32::from(HEADING)));
        for &index in &group.rows {
            let row = &self.rows[index];
            let chips = Row::with_children(
                row.keys
                    .iter()
                    .map(|key| key_chip(theme, TABLE.glyph(key), key == TABLE.accented)),
            )
            .spacing(3);
            let description = TABLE.label(&row.description);
            let description: Element<'a, panel::Message> = if text::has_thai(description) {
                text::mixed(theme, description, Tone::Primary, Weight::Normal)
                    .size(13)
                    .wrapping(Wrapping::None)
                    .into()
            } else {
                text::label(theme, description, Tone::Primary, Weight::Normal)
                    .size(13)
                    .shaping(Shaping::Advanced)
                    .wrapping(Wrapping::None)
                    .into()
            };
            lines = lines.push(
                row![clip_x(container(description).width(Length::Fill)), chips]
                    .spacing(10)
                    .height(f32::from(LINE))
                    .align_y(Alignment::Center),
            );
        }
        let background = colors.container;
        container(lines)
            .padding(Padding {
                top: f32::from(GROUP_PADDING_Y),
                right: GROUP_PADDING_X,
                bottom: f32::from(GROUP_PADDING_Y),
                left: GROUP_PADDING_X,
            })
            .width(Length::Fill)
            .style(move |_| container::Style {
                background: Some(Background::Color(background)),
                border: Border { radius: radius.into(), ..Border::default() },
                ..container::Style::default()
            })
            .into()
    }
}

fn card_height(card_padding: f32, inset: f32, tallest: usize) -> f32 {
    4.0 * card_padding + search_field::HEIGHT + DIVIDER + 2.0 * inset + tallest as f32
}

pub(super) fn key_message(key: &Key, _modifiers: Modifiers) -> Option<panel::Message> {
    let direction = match key.as_ref() {
        Key::Named(key::Named::ArrowDown) => 1,
        Key::Named(key::Named::ArrowUp) => -1,
        _ => return None,
    };
    Some(msg(Message::Flick(direction)))
}

#[cfg(test)]
mod tests {
    use iced::advanced::renderer::Headless;
    use iced::advanced::widget::Operation as _;
    use iced::advanced::widget::operation::{Outcome, black_box};
    use iced::{Pixels, Size};
    use iced_test::futures::futures::executor::block_on;
    use iced_test::runtime::user_interface::{self, UserInterface};
    use iced_test::selector::{Candidate, Selector};

    use super::*;
    use crate::panel::Sources;

    fn find<T: Clone + Send>(
        ui: &mut UserInterface<'_, panel::Message, iced::Theme, iced::Renderer>,
        renderer: &iced::Renderer,
        select: impl FnMut(Candidate<'_>) -> Option<T> + Send,
    ) -> T {
        let mut operation = select.find();
        ui.operate(renderer, &mut black_box(&mut operation));
        match operation.finish() {
            Outcome::Some(Some(found)) => found,
            _ => panic!("no such widget"),
        }
    }

    #[test]
    fn the_card_wraps_the_field_and_the_tallest_column() {
        let theme = Theme::default();
        let sources = Sources::default();
        let env = sources.env(&theme);
        let mut sheet = Keybindings::default();
        let _ = sheet.open(&env);
        let mut renderer = block_on(iced::Renderer::new(
            iced::Font::DEFAULT,
            Pixels(16.0),
            Some("tiny-skia"),
        ))
        .expect("a tiny-skia renderer");
        let mut ui = UserInterface::build(
            sheet.view(&env),
            Size::new(1920.0, 1600.0),
            user_interface::Cache::new(),
            &mut renderer,
        );
        let card = find(&mut ui, &renderer, |candidate| match candidate {
            Candidate::Container { bounds, .. } if bounds.width == CARD_WIDTH => Some(bounds),
            _ => None,
        });
        let (body, content) = find(&mut ui, &renderer, |candidate| match candidate {
            Candidate::Scrollable { id: Some(id), bounds, content_bounds, .. } if *id == BODY => {
                Some((bounds, content_bounds))
            }
            _ => None,
        });
        let padding = theme.sizes.card_padding;
        let inset = INSET - padding;
        let tallest = sheet.tallest();
        assert!(tallest > 0);
        assert_eq!(card.height, card_height(padding, inset, tallest));
        assert_eq!(body.height, 2.0 * inset + tallest as f32);
        assert_eq!(
            content.height, body.height,
            "the tallest column fills the body"
        );
    }
}
