//! The clipboard card: a search field with kind filters, the history list and a preview.

use std::sync::LazyLock;

use deskshell_core::clipboard::{Details, Entry, KINDS, Kind};
use deskshell_ui::follow_height;
use deskshell_ui::image::Slot;
use deskshell_ui::scroll::Current;
use deskshell_ui::text::{self, Tone};
use deskshell_ui::{
    FULL_OUTPUT_FADE, Picture, Theme, card, clip_x, divider, icon, inner_radius, pill_button,
    pressable, scroll, search_field, tip,
};
use iced::font::Weight;
use iced::keyboard::{Key, Modifiers, key};
use iced::widget::text::Wrapping;
use iced::widget::tooltip::Position;
use iced::widget::{Column, Row, Space, column, container, image, responsive, row};
use iced::{Alignment, Background, Border, Color, ContentFit, Element, Font, Length, Padding};

use super::row::{self as list_row, Row as ListRow};
use super::{Clipboard, LIST, LIST_HEIGHT, Message, ROW_HEIGHT, ROW_SPACING};
use crate::panel::hub::slot;
use crate::panel::keybindings::Keys;
use crate::panel::{self, Env};

const CARD_WIDTH: f32 = 1040.0;
const LIST_WIDTH: f32 = 400.0;
const LIST_SHARE: f32 = 0.4;
const ICON_SIZE: f32 = 36.0;
const BUTTON: f32 = 32.0;
const PRIMARY: f32 = 40.0;
const BAR_SPACING: f32 = 8.0;
const SWATCH_BORDER: Color = Color { r: 1.0, g: 1.0, b: 1.0, a: 0x26 as f32 / 255.0 };
const URL_LINE: f32 = 13.0 * 1.3;
static FILTER_TIPS: LazyLock<Vec<String>> = LazyLock::new(|| {
    KINDS
        .iter()
        .zip(1..)
        .map(|(filter, digit)| format!("{}  Ctrl+{digit}", filter.label))
        .collect()
});

fn msg(message: Message) -> panel::Message {
    panel::Message::Clipboard(message)
}

fn mono(theme: &Theme) -> Font {
    Font::with_name(theme.fonts.mono)
}

impl Clipboard {
    pub fn view<'a>(&'a self, env: &Env<'a>) -> Element<'a, panel::Message> {
        let theme = env.theme;

        let field = search_field(theme, &self.query)
            .placeholder("Search clipboard history")
            .trailing(self.filters(theme))
            .on_input(|text| msg(Message::Input(text)))
            .on_key(|key, modifiers, _| key_message(key, modifiers));

        let pad = theme.sizes.card_padding;
        let (body, height): (Element<'a, panel::Message>, f32) = match self.selected() {
            Some(entry) => (
                responsive(move |size| {
                    let list = (size.width * LIST_SHARE).min(LIST_WIDTH);
                    row![
                        container(self.list(theme))
                            .padding(Padding { left: 0.0, ..Padding::new(pad) })
                            .width(list),
                        divider::vertical(theme),
                        container(self.preview(theme, entry))
                            .padding(Padding { right: 0.0, ..Padding::new(pad) })
                            .width(Length::Fill),
                    ]
                    .into()
                })
                .into(),
                LIST_HEIGHT,
            ),
            None => {
                let empty = if self.entries.is_empty() {
                    "Clipboard history is empty"
                } else {
                    "No matching items"
                };
                (
                    container(text::label(theme, empty, Tone::Secondary, Weight::Normal).size(14))
                        .padding([pad, 14.0])
                        .center_y(Length::Fill)
                        .into(),
                    ROW_HEIGHT,
                )
            }
        };

        let content = column![
            Element::from(field),
            column![
                divider::horizontal(theme),
                container(body)
                    .width(Length::Fill)
                    .height(height + 2.0 * pad),
            ],
        ]
        .spacing(pad);
        let content = follow_height(content)
            .inset(pad)
            .still(self.still)
            .scale_factor(self.scale_factor.unwrap_or(1.0));

        panel::floating(
            card(theme, content)
                .padding(Padding { bottom: 0.0, ..Padding::new(pad) })
                .max_width(CARD_WIDTH),
        )
    }

    fn filters<'a>(&self, theme: &'a Theme) -> Element<'a, panel::Message> {
        let colors = &theme.colors;
        let kinds = KINDS
            .iter()
            .zip(FILTER_TIPS.iter())
            .map(|(filter, label)| {
                let marked = self.kind == filter.kind && filter.kind.is_some();
                let face = pill_button(theme, filter.symbol, "")
                    .width(BUTTON)
                    .height(BUTTON)
                    .base(if marked { colors.container_high } else { Color::TRANSPARENT })
                    .ink(if marked { colors.text_primary } else { colors.text_secondary })
                    .fade_out(FULL_OUTPUT_FADE)
                    .on_press(msg(Message::SetKind(filter.kind)));
                tip(theme, face, label, Position::Bottom)
            });
        let clear = pill_button(theme, "delete_sweep", "")
            .width(BUTTON)
            .height(BUTTON)
            .base(colors.danger_container)
            .ink(colors.danger)
            .fade_out(FULL_OUTPUT_FADE)
            .on_press(msg(Message::Clear));
        Row::with_capacity(KINDS.len() + 4)
            .extend(kinds)
            .push(Space::new().width(6))
            .push(divider::vertical(theme).height(20))
            .push(Space::new().width(6))
            .push(tip(
                theme,
                clear,
                "Clear history  Ctrl+Delete",
                Position::Bottom,
            ))
            .spacing(2)
            .align_y(Alignment::Center)
            .into()
    }

    fn list<'a>(&'a self, theme: &'a Theme) -> Element<'a, panel::Message> {
        let rows = Column::with_children(
            self.filtered
                .iter()
                .enumerate()
                .map(|(position, &index)| self.row(theme, position, &self.entries[index])),
        )
        .spacing(ROW_SPACING);
        let current = (self.selected < self.filtered.len()).then_some(Current {
            index: self.selected,
            top: self.selected as f32 * (ROW_HEIGHT + ROW_SPACING),
            height: ROW_HEIGHT,
        });
        scroll(rows)
            .id(LIST)
            .current(current)
            .on_scroll(|viewport| {
                msg(Message::Scrolled {
                    offset: viewport.absolute_offset().y,
                    height: viewport.bounds().height,
                })
            })
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    fn row<'a>(
        &'a self,
        theme: &'a Theme,
        position: usize,
        entry: &'a Entry,
    ) -> Element<'a, panel::Message> {
        let colors = &theme.colors;
        let selected = position == self.selected;
        let mut texts = Column::with_capacity(2)
            .spacing(1)
            .width(Length::Fill)
            .push(clip_x(
                container(
                    text::mixed(
                        theme,
                        entry.title(),
                        Tone::Primary,
                        Weight::Semibold,
                    )
                    .size(14)
                    .wrapping(Wrapping::None),
                )
                .width(Length::Fill),
            ));
        if entry.kind != Kind::Text {
            texts = texts.push(clip_x(
                container(
                    text::mixed(
                        theme,
                        entry.subtitle(),
                        Tone::Secondary,
                        Weight::Normal,
                    )
                    .size(12)
                    .wrapping(Wrapping::None),
                )
                .width(Length::Fill),
            ));
        }
        let mut line = Row::with_capacity(3)
            .push(leading(theme, entry, selected))
            .push(texts)
            .spacing(14)
            .align_y(Alignment::Center);
        if selected {
            line = line.push(
                icon("keyboard_return")
                    .size(18.0)
                    .color(colors.accent),
            );
        }
        ListRow::new(
            container(line)
                .padding([0, 14])
                .center_y(Length::Fill),
            ROW_HEIGHT,
            inner_radius(theme, theme.sizes.card_padding),
            list_row::Colors { selected: colors.accent_container, hovered: colors.container },
            msg(Message::Select(position)),
            msg(Message::CopyRow(position)),
        )
        .selected(selected)
        .into()
    }

    fn preview<'a>(&'a self, theme: &'a Theme, entry: &'a Entry) -> Element<'a, panel::Message> {
        let colors = &theme.colors;
        let chip_background = colors.container_high;
        let chip = container(
            row![
                icon(entry.kind.symbol())
                    .size(16.0)
                    .color(colors.text_secondary),
                iced::widget::text(entry.chip())
                    .font(theme.font(Weight::Semibold))
                    .size(12)
                    .color(colors.text_secondary)
                    .wrapping(Wrapping::None),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .padding([0, 10])
        .height(28)
        .center_y(28)
        .style(move |_| container::Style {
            background: Some(Background::Color(chip_background)),
            border: Border { radius: 14.0.into(), ..Border::default() },
            ..container::Style::default()
        });
        let meta = container(
            text::label(
                theme,
                self.meta(),
                Tone::Secondary,
                Weight::Normal,
            )
            .size(12)
            .wrapping(Wrapping::None),
        )
        .width(Length::Fill)
        .clip(true);
        let info = container(
            row![chip, meta]
                .spacing(8)
                .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .clip(true);

        let open = (entry.kind == Kind::Link).then(|| {
            container(
                pill_button(theme, "open_in_new", "Open")
                    .height(PRIMARY)
                    .fade_out(FULL_OUTPUT_FADE)
                    .on_press(msg(Message::OpenLink)),
            )
            .padding(Padding { right: BAR_SPACING, ..Padding::ZERO })
        });
        let copy = pill_button(theme, "content_copy", "Copy")
            .base(colors.accent)
            .ink(colors.accent_text)
            .height(PRIMARY)
            .fade_out(FULL_OUTPUT_FADE)
            .on_press(msg(Message::Copy));
        let remove = tip(
            theme,
            remove_button(theme, msg(Message::Delete)),
            "Remove  Delete",
            Position::Top,
        );
        // Open comes and goes in front of the buttons that stay, so a second click on one finds it again.
        let bar = row![info, row![slot(open), remove].align_y(Alignment::Center), copy]
            .spacing(BAR_SPACING)
            .align_y(Alignment::Center);

        let well_background = colors.well;
        let radius = inner_radius(theme, theme.sizes.card_padding);
        let well = container(self.well(theme, entry))
            .width(Length::Fill)
            .height(Length::Fill)
            .clip(true)
            .style(move |_| container::Style {
                background: Some(Background::Color(well_background)),
                border: Border { radius: radius.into(), ..Border::default() },
                ..container::Style::default()
            });

        column![well, bar]
            .spacing(theme.sizes.card_padding)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    fn well<'a>(&'a self, theme: &'a Theme, entry: &'a Entry) -> Element<'a, panel::Message> {
        let colors = &theme.colors;
        match &entry.details {
            Details::Image { .. } => match self.image() {
                Some(Slot::Ready(decoded)) => container(Picture::new(
                    &decoded.handle,
                    image(&decoded.handle)
                        .content_fit(ContentFit::Contain)
                        .width(Length::Fill)
                        .height(Length::Fill),
                ))
                .padding(16)
                .into(),
                Some(Slot::Failed(_)) => placeholder(theme, "draft", "No preview for this data"),
                Some(Slot::Loading) | None => {
                    placeholder(theme, "hourglass_top", "Decoding image…")
                }
            },
            Details::Link { host } => {
                let circle_background = colors.accent_container;
                let circle = container(
                    icon("public")
                        .size(28.0)
                        .color(colors.accent),
                )
                .center(56)
                .style(move |_| container::Style {
                    background: Some(Background::Color(circle_background)),
                    border: Border { radius: 28.0.into(), ..Border::default() },
                    ..container::Style::default()
                });
                let host = clip_x(
                    container(
                        text::mixed(theme, host, Tone::Primary, Weight::Bold)
                            .size(26)
                            .wrapping(Wrapping::None),
                    )
                    .width(Length::Fill),
                );
                let url = clip_x(
                    container(
                        text::mixed(
                            theme,
                            self.link_text(entry),
                            Tone::Secondary,
                            Weight::Normal,
                        )
                        .size(13)
                        .font(mono(theme))
                        .wrapping(Wrapping::Glyph),
                    )
                    .width(Length::Fill)
                    .max_height(URL_LINE * 6.0),
                )
                .keep_bottom();
                container(
                    column![circle, host, url]
                        .spacing(14)
                        .width(Length::Fill),
                )
                .padding([0, 24])
                .center_y(Length::Fill)
                .width(Length::Fill)
                .into()
            }
            Details::Color { hex, rgb, hsl, channels: [r, g, b] } => {
                let swatch = Color::from_rgb8(*r, *g, *b);
                let inset = 12.0;
                let radius = inner_radius(theme, theme.sizes.card_padding + inset);
                let swatch = container(Space::new())
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .style(move |_| container::Style {
                        background: Some(Background::Color(swatch)),
                        border: Border { color: SWATCH_BORDER, width: 1.0, radius: radius.into() },
                        ..container::Style::default()
                    });
                let values = column![
                    value_card(theme, "HEX", hex, radius),
                    value_card(theme, "RGB", rgb, radius),
                    value_card(theme, "HSL", hsl, radius),
                ]
                .spacing(8);
                row![
                    swatch,
                    container(values)
                        .width(200)
                        .height(Length::Fill)
                        .center_y(Length::Fill),
                ]
                .spacing(inset)
                .padding(inset)
                .into()
            }
            Details::None if entry.kind == Kind::Binary => {
                placeholder(theme, "draft", "No preview for this data")
            }
            Details::None => {
                let body = text::mixed(
                    theme,
                    self.preview_text(),
                    Tone::Primary,
                    Weight::Normal,
                )
                .size(13)
                .font(mono(theme))
                .wrapping(Wrapping::WordOrGlyph);
                container(
                    scroll(container(body).width(Length::Fill))
                        .on_scroll(|_| msg(Message::PreviewScrolled))
                        .width(Length::Fill)
                        .height(Length::Fill),
                )
                .padding(16)
                .into()
            }
        }
    }

    fn link_text<'a>(&'a self, entry: &'a Entry) -> &'a str {
        if self.text_ready() {
            deskshell_core::launcher::text::trim(&self.text)
        } else {
            entry.preview()
        }
    }
}

fn leading<'a>(theme: &Theme, entry: &Entry, selected: bool) -> Element<'a, panel::Message> {
    let colors = &theme.colors;
    let (background, edge, glyph): (Color, f32, Element<'a, panel::Message>) = match &entry.details
    {
        Details::Color { channels: [r, g, b], .. } => (
            Color::from_rgb8(*r, *g, *b),
            1.0,
            Space::new().into(),
        ),
        _ => {
            let (background, ink) = if selected {
                (colors.accent, colors.accent_text)
            } else {
                (colors.container_high, colors.text_primary)
            };
            (
                background,
                0.0,
                icon(entry.kind.symbol())
                    .fill(selected)
                    .color(ink)
                    .into(),
            )
        }
    };
    container(glyph)
        .center(ICON_SIZE)
        .style(move |_| container::Style {
            background: Some(Background::Color(background)),
            border: Border { color: SWATCH_BORDER, width: edge, radius: (ICON_SIZE / 2.0).into() },
            ..container::Style::default()
        })
        .into()
}

fn remove_button<'a>(theme: &Theme, message: panel::Message) -> Element<'a, panel::Message> {
    let colors = &theme.colors;
    pressable(container(icon("delete")).center(Length::Fill))
        .width(BUTTON)
        .height(BUTTON)
        .fill(Color::TRANSPARENT, colors.danger_container)
        .ink(colors.text_secondary, colors.danger)
        .radius(BUTTON / 2.0)
        .fade_out(FULL_OUTPUT_FADE)
        .on_press(message)
        .into()
}

fn placeholder<'a>(theme: &Theme, symbol: &'a str, label: &'a str) -> Element<'a, panel::Message> {
    container(
        column![
            icon(symbol)
                .size(40.0)
                .color(theme.colors.text_muted),
            text::label(theme, label, Tone::Muted, Weight::Normal).size(13),
        ]
        .spacing(8)
        .align_x(Alignment::Center),
    )
    .center(Length::Fill)
    .into()
}

fn value_card<'a>(
    theme: &Theme,
    label: &'a str,
    value: &'a str,
    radius: f32,
) -> Element<'a, panel::Message> {
    let background = theme.colors.container;
    container(
        column![
            text::label(theme, label, Tone::Muted, Weight::Semibold).size(11),
            text::label(theme, value, Tone::Primary, Weight::Normal)
                .size(13)
                .font(mono(theme)),
        ]
        .spacing(2),
    )
    .padding([0, 14])
    .width(Length::Fill)
    .height(58)
    .center_y(58)
    .style(move |_| container::Style {
        background: Some(Background::Color(background)),
        border: Border { radius: radius.into(), ..Border::default() },
        ..container::Style::default()
    })
    .into()
}

/// The clipboard's own keys, for the keybindings cheat sheet.
pub const KEYS: Keys = &[
    ("Copy", &["Enter"]),
    ("Open the link", &["Ctrl", "Enter"]),
    ("Remove the entry", &["Delete"]),
    ("Clear the whole history", &["Ctrl", "Delete"]),
    (
        "All, text, images, links, colors",
        &["Ctrl", "1–5"],
    ),
    ("Previous / next", &["↑ ↓"]),
    ("Next", &["Tab"]),
    ("Previous", &["Shift", "Tab"]),
    ("Previous / next, Vim keys", &["Ctrl", "K / J"]),
    ("Previous / next, Emacs keys", &["Ctrl", "P / N"]),
];

/// Esc is left to the shell.
pub(super) fn key_message(key: &Key, modifiers: Modifiers) -> Option<panel::Message> {
    let shift = modifiers.shift();
    let ctrl = modifiers.control();
    let letter = |names: [&str; 2]| match key.as_ref() {
        Key::Character(c) => {
            ctrl && names
                .iter()
                .any(|name| c.eq_ignore_ascii_case(name))
        }
        _ => false,
    };
    let message = match key.as_ref() {
        Key::Named(key::Named::Enter) if ctrl => Message::OpenLink,
        Key::Named(key::Named::Enter) => Message::Copy,
        Key::Named(key::Named::ArrowDown) => Message::Move(1),
        Key::Named(key::Named::Tab) if !shift => Message::Move(1),
        _ if letter(["j", "n"]) => Message::Move(1),
        Key::Named(key::Named::ArrowUp | key::Named::Tab) => Message::Move(-1),
        _ if letter(["k", "p"]) => Message::Move(-1),
        Key::Named(key::Named::Delete) if ctrl => Message::Clear,
        Key::Named(key::Named::Delete) => Message::Delete,
        Key::Character(c) if ctrl => {
            let filter = c
                .parse::<usize>()
                .ok()
                .and_then(|digit| digit.checked_sub(1))
                .and_then(|index| KINDS.get(index))?;
            Message::SetKind(filter.kind)
        }
        _ => return None,
    };
    Some(msg(message))
}

#[cfg(test)]
mod tests {
    use super::{KEYS, key_message};
    use crate::panel::keybindings::check;

    #[test]
    fn the_cheat_sheet_lists_every_key() {
        check::assert_listed(KEYS, &[], key_message);
    }
}
