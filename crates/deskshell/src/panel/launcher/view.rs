//! The launcher card: a search bar near the top, with results under it once there is a query.

use std::time::Duration;

use deskshell_core::launcher::query::Mode;
use deskshell_core::launcher::rank;
use deskshell_ui::scroll::Current;
use deskshell_ui::text::{self, Tone};
use deskshell_ui::{Theme, app_icon, clip_x, icon, key_chip, pill_button, scroll, search_field};
use iced::font::Weight;
use iced::keyboard::{Key, Modifiers, key};
use iced::widget::text::Wrapping;
use iced::widget::{Column, Row, Space, column, container, mouse_area, opaque, tooltip};
use iced::{Alignment, Background, Border, Color, Element, Length, Shadow, Vector};

use super::row::{self, Row as ListRow};
use super::{
    FALLBACK_ICON, ICON_SIZE, Item, LIST, Launcher, Message, ROW_HEIGHT, ROW_SPACING, Shown, binds,
    list_height,
};
use crate::panel::keybindings::Keys;
use crate::panel::{self, Env};

const CARD_WIDTH: f32 = 680.0;
const CARD_MARGIN: f32 = 40.0;
const CARD_PADDING: f32 = 8.0;
const CARD_RADIUS: f32 = 28.0;
const ROW_RADIUS: f32 = CARD_RADIUS - CARD_PADDING;
const FIELD_HEIGHT: f32 = 56.0;
const FIELD_TEXT: f32 = 20.0;
const ANSWER_TEXT: f32 = 20.0;
const MODE_SIZE: f32 = 32.0;
const TOOLTIP_DELAY: Duration = Duration::from_millis(600);

const MODES: [(Mode, &str, &str); 4] = [
    (Mode::Apps, "Apps", "apps"),
    (Mode::Commands, "Commands  >", "terminal"),
    (Mode::Filters, "Filters  @", "filter_alt"),
    (Mode::Bangs, "Bangs  !", "travel_explore"),
];

fn msg(message: Message) -> panel::Message {
    panel::Message::Launcher(message)
}

#[derive(Debug, Clone, Default)]
pub(super) struct Info {
    pub placeholder: String,
    pub token: String,
    pub empty: &'static str,
}

impl Launcher {
    pub(super) fn describe(&mut self, env: &Env<'_>) {
        let info = &mut self.info;
        info.token.clear();
        info.placeholder.clear();
        match self.input.mode() {
            Mode::Apps => {
                info.placeholder
                    .push_str("Search apps, web, or calculate");
                info.empty = "No matching applications";
            }
            Mode::Commands => {
                info.placeholder
                    .push_str("Filter commands, or type one to run…");
                info.token.push_str(">  Commands");
                info.empty = "No matching commands";
            }
            Mode::Filters => match self.filter {
                Some(filter) => {
                    info.placeholder
                        .push_str(filter.description);
                    info.token.push('@');
                    info.token.push(filter.key);
                    info.token.push_str("  ");
                    info.token.push_str(filter.name);
                    info.empty = "No matching applications";
                }
                None => {
                    info.placeholder
                        .push_str("Pick a field…");
                    info.token.push_str("@  Filters");
                    info.empty = "No matching filters";
                }
            },
            Mode::Bangs => {
                let bang = self.input.bang().and_then(|trigger| {
                    deskshell_core::launcher::bangs::find(&env.bangs.list, trigger)
                });
                match bang {
                    Some(bang) => {
                        info.placeholder.push_str("Search ");
                        info.placeholder.push_str(&bang.site);
                        info.placeholder.push('…');
                        info.token.push('!');
                        info.token.push_str(&bang.trigger);
                    }
                    None => {
                        info.placeholder
                            .push_str("Find a site or bang…");
                        info.token.push_str("!  Bangs");
                    }
                }
                info.empty = if env.bangs.fetching {
                    "Downloading bang list…"
                } else {
                    "Bang list unavailable"
                };
            }
        }
    }

    pub fn view<'a>(&'a self, env: &Env<'a>) -> Element<'a, panel::Message> {
        let theme = env.theme;
        let colors = &theme.colors;
        let info = &self.info;

        let can_step_back = self.input.text().is_empty() && self.input.mode() != Mode::Apps;
        let field = search_field(theme, self.input.text())
            .placeholder(&info.placeholder)
            .token(&info.token)
            .esc_hint(false)
            .pill(false)
            .height(FIELD_HEIGHT)
            .text_size(FIELD_TEXT)
            .trailing(self.modes(theme))
            .on_input(|text| msg(Message::Input(text)))
            .on_key(move |key, modifiers| key_message(key, modifiers, can_step_back));

        let mut card = Column::with_capacity(3)
            .push(field)
            .spacing(8);
        if !self.collapsed() {
            let divider = colors.border_muted;
            card = card
                .push(
                    container(Space::new())
                        .width(Length::Fill)
                        .height(1)
                        .style(move |_| container::Style {
                            background: Some(Background::Color(divider)),
                            ..container::Style::default()
                        }),
                )
                .push(self.list(env));
        }

        let surface = colors.glass_dense;
        let border = colors.border;
        let card = container(card)
            .padding(CARD_PADDING)
            .max_width(CARD_WIDTH)
            .style(move |_| container::Style {
                background: Some(Background::Color(surface)),
                border: Border { color: border, width: 1.0, radius: CARD_RADIUS.into() },
                // The shader peaks at half this alpha, 0.18, under the glass rule's
                // `ignore_alpha = 0.2`. More and Hyprland blurs a halo around the card.
                shadow: Shadow {
                    color: Color::from_rgba(0.0, 0.0, 0.0, 0.36),
                    offset: Vector::new(0.0, 10.0),
                    blur_radius: 30.0,
                },
                ..container::Style::default()
            });

        mouse_area(
            column![
                Space::new().height(Length::FillPortion(1)),
                container(opaque(card))
                    .center_x(Length::Fill)
                    .height(Length::FillPortion(4)),
            ]
            .padding([0.0, CARD_MARGIN])
            .width(Length::Fill)
            .height(Length::Fill),
        )
        .on_press(panel::Message::Backdrop)
        .into()
    }

    fn modes<'a>(&self, theme: &'a Theme) -> Element<'a, panel::Message> {
        let colors = &theme.colors;
        let active = self.input.mode();
        Row::with_children(
            MODES
                .iter()
                .map(|&(mode, label, symbol)| {
                    let marked = mode == active && mode != Mode::Apps;
                    let face = pill_button(theme, symbol, "")
                        .width(MODE_SIZE)
                        .height(MODE_SIZE)
                        .base(if marked { colors.container_high } else { Color::TRANSPARENT })
                        .ink(if marked { colors.text_primary } else { colors.text_secondary })
                        .on_press(msg(Message::SetMode(mode)));
                    let (surface, edge) = (colors.solid, colors.border);
                    tooltip(
                        face,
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
                        tooltip::Position::Bottom,
                    )
                    .gap(6)
                    .delay(TOOLTIP_DELAY)
                    .into()
                }),
        )
        .spacing(2)
        .align_y(Alignment::Center)
        .into()
    }

    fn list<'a>(&'a self, env: &Env<'a>) -> Element<'a, panel::Message> {
        let theme = env.theme;
        if self.rows.is_empty() {
            return container(
                text::label(
                    theme,
                    self.info.empty,
                    Tone::Secondary,
                    Weight::Normal,
                )
                .size(14),
            )
            .padding([0, 14])
            .height(ROW_HEIGHT)
            .center_y(ROW_HEIGHT)
            .into();
        }
        let armed = self.last_pointer.is_some();
        let rows = Column::with_children(
            self.rows
                .iter()
                .enumerate()
                .map(|(index, shown)| self.row(env, index, shown, armed)),
        )
        .spacing(ROW_SPACING);
        let current = (self.selected < self.rows.len()).then_some(Current {
            index: self.selected,
            top: self.selected as f32 * (ROW_HEIGHT + ROW_SPACING),
            height: ROW_HEIGHT,
        });
        let list = scroll(rows)
            .id(LIST)
            .current(current)
            .on_scroll(|viewport| msg(Message::Scrolled(viewport.absolute_offset().y)))
            .width(Length::Fill)
            .height(Length::Fill);
        // A fixed height. A `Fill` child of a column gets the leftover height as its minimum,
        // which `max_height` cannot lower.
        container(list)
            .width(Length::Fill)
            .height(list_height(self.rows.len()))
            .into()
    }

    fn row<'a>(
        &'a self,
        env: &Env<'a>,
        index: usize,
        shown: &'a Shown,
        armed: bool,
    ) -> Element<'a, panel::Message> {
        let theme = env.theme;
        let colors = &theme.colors;
        let selected = index == self.selected;
        let answer = matches!(shown.item, Item::Calculator { .. });
        let (title, detail, leading): (&str, &str, Element<'a, panel::Message>) = match &shown.item
        {
            Item::App(app) => match self.app(*app) {
                Some(entry) => (
                    entry.name.as_str(),
                    rank::description(
                        Some(&shown.detail),
                        &entry.generic_name,
                        &entry.comment,
                        &entry.id,
                    ),
                    app_icon(
                        theme,
                        self.icon(rank::icon(&entry.icon)),
                        self.icon(FALLBACK_ICON),
                        ICON_SIZE,
                    ),
                ),
                None => ("", "", Space::new().into()),
            },
            item => {
                let symbol = symbol(self, env, item);
                let (background, ink) = if selected {
                    (colors.accent, colors.accent_text)
                } else {
                    (colors.container_high, colors.text_primary)
                };
                let title = match item {
                    Item::Action(action) => self
                        .actions
                        .get(*action)
                        .map_or("", |action| action.name),
                    _ => shown.title.as_str(),
                };
                (
                    title,
                    shown.detail.as_str(),
                    container(icon(symbol).fill(selected).color(ink))
                        .center(ICON_SIZE)
                        .style(move |_| container::Style {
                            background: Some(Background::Color(background)),
                            border: Border {
                                radius: (ICON_SIZE / 2.0).into(),
                                ..Border::default()
                            },
                            ..container::Style::default()
                        })
                        .into(),
                )
            }
        };
        let texts = column![
            clip_x(
                container(
                    text::mixed(theme, title, Tone::Primary, Weight::Semibold)
                        .size(if answer { ANSWER_TEXT } else { 14.0 })
                        .wrapping(Wrapping::None)
                )
                .width(Length::Fill)
            ),
            clip_x(
                container(
                    text::mixed(theme, detail, Tone::Secondary, Weight::Normal)
                        .size(12)
                        .wrapping(Wrapping::None)
                )
                .width(Length::Fill)
            ),
        ]
        .spacing(1)
        .width(Length::Fill);

        let mut line = Row::with_capacity(4)
            .push(leading)
            .push(texts)
            .spacing(14)
            .align_y(Alignment::Center);
        let chips: &[String] = match &shown.item {
            Item::Action(action) => self
                .actions
                .get(*action)
                .map_or(&[], |action| {
                    binds::keys_for(&self.binds, action.bind)
                }),
            Item::Bang(_) => std::slice::from_ref(&shown.chip),
            _ => &[],
        };
        if !chips.is_empty() {
            line = line.push(
                Row::with_children(
                    chips
                        .iter()
                        .map(|chip| key_chip(theme, chip.as_str(), false)),
                )
                .spacing(4),
            );
        }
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
            ROW_RADIUS,
            row::Colors { selected: colors.accent_container, hovered: colors.container },
            move |position| msg(Message::Hover { index, position }),
            move |alternate| msg(Message::Click { index, alternate }),
        )
        .selected(selected)
        .armed(armed)
        .into()
    }
}

fn symbol(launcher: &Launcher, env: &Env<'_>, item: &Item) -> &'static str {
    match item {
        Item::App(_) => "bolt",
        Item::Filter(key) => deskshell_core::launcher::query::find_filter(*key)
            .map_or("bolt", |filter| filter.symbol),
        Item::Action(action) => launcher
            .actions
            .get(*action)
            .map_or("bolt", |action| action.symbol),
        Item::Run(_) => "terminal",
        Item::Calculator { .. } => "calculate",
        Item::Bang(bang) | Item::BangSearch { bang, .. } => env
            .bangs
            .list
            .get(*bang)
            .map_or("travel_explore", |bang| bang.symbol),
        Item::Web(_) => "travel_explore",
    }
}

/// The launcher's own keys, for the keybindings cheat sheet.
pub const KEYS: Keys = &[
    ("Open, run or copy", &["Enter"]),
    (
        "Float the app, or run in a terminal",
        &["Shift", "Enter"],
    ),
    ("Previous / next", &["↑ ↓"]),
    ("Next", &["Tab"]),
    ("Previous", &["Shift", "Tab"]),
    ("Previous / next, Vim keys", &["Ctrl", "K / J"]),
    ("Previous / next, Emacs keys", &["Ctrl", "P / N"]),
    ("Commands mode", &[">"]),
    ("Filters mode", &["@"]),
    ("Bangs mode", &["!"]),
    (
        "Leave the mode from an empty field",
        &["Backspace"],
    ),
    ("Close", &["Esc"]),
];

/// Esc is left to the shell.
pub(super) fn key_message(
    key: &Key,
    modifiers: Modifiers,
    can_step_back: bool,
) -> Option<panel::Message> {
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
        Key::Named(key::Named::Backspace) if can_step_back => Message::StepBack,
        Key::Named(key::Named::Enter) => Message::Activate { alternate: shift },
        Key::Named(key::Named::ArrowDown) => Message::Move(1),
        Key::Named(key::Named::ArrowUp) => Message::Move(-1),
        Key::Named(key::Named::Tab) => Message::Move(if shift { -1 } else { 1 }),
        _ if letter(["j", "n"]) => Message::Move(1),
        _ if letter(["k", "p"]) => Message::Move(-1),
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
        check::assert_listed(KEYS, &[">", "@", "!", "Esc"], |key, modifiers| {
            key_message(key, modifiers, true)
        });
    }
}
