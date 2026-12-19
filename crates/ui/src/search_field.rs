//! A search field for the top of a card: an icon, a mode chip, the input and trailing content.

use iced::font::Weight;
use iced::keyboard;
use iced::widget::text::Wrapping;
use iced::widget::{Row, container, text};
use iced::{Alignment, Background, Border, Color, Element, Length, Padding};

use crate::text_input::{self, OnKey, TextInput};
use crate::{Theme, icon};

pub const HEIGHT: f32 = 56.0;
const ICON: f32 = 22.0;
const ICON_BOX: f32 = 36.0;
const TOKEN_HEIGHT: f32 = 28.0;
const TOKEN_TEXT: f32 = 12.0;
const PLACEHOLDER_INDENT: f32 = 6.0;
const SPACING: f32 = 14.0;
const LEFT: f32 = 14.0;
const RIGHT: f32 = 7.0;

pub struct SearchField<'a, Message> {
    theme: &'a Theme,
    value: &'a str,
    placeholder: &'a str,
    token: &'a str,
    height: f32,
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
        height: HEIGHT,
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

    pub fn height(mut self, height: f32) -> Self {
        self.height = height;
        self
    }

    /// Drawn at the right end.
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
            height,
            trailing,
            id,
            on_input,
            on_key,
        } = field;
        let colors = theme.colors;
        let search = container(
            icon("search")
                .size(ICON)
                .color(colors.text_muted),
        )
        .center_x(ICON_BOX);
        let mut row = Row::with_capacity(4)
            .spacing(SPACING)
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
            .size(theme.sizes.text_title)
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
        if let Some(trailing) = trailing {
            row = row.push(trailing);
        }
        container(row)
            .padding(Padding { top: 0.0, right: RIGHT, bottom: 0.0, left: LEFT })
            .height(height)
            .center_y(height)
            .width(Length::Fill)
            .into()
    }
}
