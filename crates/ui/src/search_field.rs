//! A search field: an icon, a mode chip and the input, with an optional pill, Esc chip and trailing content.

use iced::font::Weight;
use iced::keyboard;
use iced::widget::text::Wrapping;
use iced::widget::{Row, container, text};
use iced::{Alignment, Background, Border, Color, Element, Length, Padding};

use crate::text_input::{self, OnKey, TextInput};
use crate::{Theme, icon, key_chip};

pub const HEIGHT: f32 = 52.0;
const ICON: f32 = 22.0;
const TOKEN_HEIGHT: f32 = 28.0;
const TOKEN_TEXT: f32 = 12.0;
const INPUT_TEXT: f32 = 15.0;
const PLACEHOLDER_INDENT: f32 = 6.0;
/// Without the pill the icon and the text line up with list rows that have 14 px padding
/// and a 36 px icon.
const BARE_ICON_BOX: f32 = 36.0;
const BARE_SPACING: f32 = 14.0;
const BARE_LEFT: f32 = 14.0;
const BARE_RIGHT: f32 = 7.0;

pub struct SearchField<'a, Message> {
    theme: &'a Theme,
    value: &'a str,
    placeholder: &'a str,
    token: &'a str,
    esc_hint: bool,
    height: f32,
    text_size: f32,
    pill: bool,
    trailing: Option<Element<'a, Message>>,
    id: Option<iced::widget::Id>,
    on_input: Option<Box<dyn Fn(String) -> Message + 'a>>,
    on_key: Option<OnKey<'a, Message>>,
}

pub fn search_field<'a, Message>(theme: &'a Theme, value: &'a str) -> SearchField<'a, Message> {
    SearchField {
        theme,
        value,
        placeholder: "",
        token: "",
        esc_hint: true,
        height: HEIGHT,
        text_size: INPUT_TEXT,
        pill: true,
        trailing: None,
        id: None,
        on_input: None,
        on_key: None,
    }
}

impl<'a, Message: Clone + 'a> SearchField<'a, Message> {
    pub fn placeholder(mut self, placeholder: &'a str) -> Self {
        self.placeholder = placeholder;
        self
    }

    pub fn token(mut self, token: &'a str) -> Self {
        self.token = token;
        self
    }

    pub fn esc_hint(mut self, shown: bool) -> Self {
        self.esc_hint = shown;
        self
    }

    pub fn height(mut self, height: f32) -> Self {
        self.height = height;
        self
    }

    pub fn text_size(mut self, size: f32) -> Self {
        self.text_size = size;
        self
    }

    /// Without the pill, for a field that is the top of its card.
    pub fn pill(mut self, shown: bool) -> Self {
        self.pill = shown;
        self
    }

    /// Drawn at the right end, after the Esc chip.
    pub fn trailing(mut self, content: impl Into<Element<'a, Message>>) -> Self {
        self.trailing = Some(content.into());
        self
    }

    pub fn id(mut self, id: impl Into<iced::widget::Id>) -> Self {
        self.id = Some(id.into());
        self
    }

    pub fn on_input(mut self, on_input: impl Fn(String) -> Message + 'a) -> Self {
        self.on_input = Some(Box::new(on_input));
        self
    }

    /// Sees each key press before the input edits. A returned message takes the key.
    pub fn on_key(
        mut self,
        on_key: impl Fn(&keyboard::Key, keyboard::Modifiers) -> Option<Message> + 'a,
    ) -> Self {
        self.on_key = Some(Box::new(on_key));
        self
    }
}

impl<'a, Message: Clone + 'a> From<SearchField<'a, Message>> for Element<'a, Message> {
    fn from(field: SearchField<'a, Message>) -> Self {
        let SearchField {
            theme,
            value,
            placeholder,
            token,
            esc_hint,
            height,
            text_size,
            pill,
            trailing,
            id,
            on_input,
            on_key,
        } = field;
        let colors = theme.colors;
        let (spacing, left, right) =
            if pill { (10.0, 16.0, 12.0) } else { (BARE_SPACING, BARE_LEFT, BARE_RIGHT) };
        let search = icon("search")
            .size(ICON)
            .color(colors.text_muted);
        let search: Element<'a, Message> = if pill {
            search.into()
        } else {
            container(search)
                .center_x(BARE_ICON_BOX)
                .into()
        };
        let mut row = Row::with_capacity(5)
            .spacing(spacing)
            .align_y(Alignment::Center)
            .push(search);
        if !token.is_empty() {
            let background = colors.accent_container;
            row = row.push(
                container(
                    text(token)
                        .font(theme.font(Weight::Semibold))
                        .size(TOKEN_TEXT)
                        .color(colors.accent)
                        .wrapping(Wrapping::None),
                )
                .padding([0, 10])
                .height(TOKEN_HEIGHT)
                .center_y(TOKEN_HEIGHT)
                .style(move |_| container::Style {
                    background: Some(Background::Color(background)),
                    border: Border { radius: (TOKEN_HEIGHT / 2.0).into(), ..Border::default() },
                    ..container::Style::default()
                }),
            );
        }
        let mut input: TextInput<'a, Message> = TextInput::new(placeholder, value)
            .keep_focus(true)
            .font(theme.font(Weight::Normal))
            .thai_font(theme.thai_font(Weight::Normal))
            .size(text_size)
            .placeholder_indent(PLACEHOLDER_INDENT)
            .width(Length::Fill)
            .style(move |_, _| text_input::Style {
                background: Background::Color(Color::TRANSPARENT),
                border: Border::default(),
                placeholder: colors.text_muted,
                value: colors.text_primary,
                selection: colors.accent,
                caret: colors.tint,
            });
        if let Some(id) = id {
            input = input.id(id);
        }
        if let Some(on_input) = on_input {
            input = input.on_input(on_input);
        }
        if let Some(on_key) = on_key {
            input = input.on_key(on_key);
        }
        row = row.push(input);
        if esc_hint {
            row = row.push(key_chip(theme, "Esc", false));
        }
        if let Some(trailing) = trailing {
            row = row.push(trailing);
        }
        let background = if pill { colors.container_high } else { Color::TRANSPARENT };
        container(row)
            .padding(Padding { top: 0.0, right, bottom: 0.0, left })
            .height(height)
            .center_y(height)
            .width(Length::Fill)
            .style(move |_| container::Style {
                background: Some(Background::Color(background)),
                border: Border { radius: (height / 2.0).into(), ..Border::default() },
                ..container::Style::default()
            })
            .into()
    }
}
