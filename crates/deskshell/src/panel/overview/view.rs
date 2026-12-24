//! The overview card, its lanes and the window cards.

use deskshell_core::overview::{FOOTER, Hit, INSET, Lane, Layout, PADDING, RAIL, RAIL_GAP};
use deskshell_ui::text::{self, Tone};
use deskshell_ui::theme::{Colors, dim, tint};
use deskshell_ui::{Theme, app_icon, card_style, clip_x, icon};
use iced::font::Weight;
use iced::widget::image::Handle;
use iced::widget::text::Wrapping;
use iced::widget::{Row, Space, column, container, image, responsive, stack};
use iced::{
    Alignment, Background, Border, Color, ContentFit, Element, Length, Padding, Rectangle, border,
};

use super::cards::{Cards, Place};
use super::line::Line;
use super::pointer::Pointer;
use super::strip::{Axis, Strip};
use super::{Drag, Overview};
use crate::panel::launcher::focused_scale;
use crate::panel::{self, Env};

const HIGHLIGHT: Color = Color { r: 1.0, g: 1.0, b: 1.0, a: 13.0 / 255.0 };
const RADIUS: f32 = 12.0;
const PREVIEW_ICON: f32 = 64.0;
const PREVIEW_ICON_OPACITY: f32 = 0.6;
const FOOTER_ICON: f32 = 26.0;
const FOOTER_SIDE: f32 = 14.0;
const FOOTER_SPACING: f32 = 10.0;
const DOT: f32 = 8.0;
const DRAGGED_OPACITY: f32 = 0.3;
const FLOATING_OPACITY: f32 = 0.92;

#[derive(Debug, Clone, Copy)]
struct Look {
    selected: bool,
    highlighted: bool,
    border: Color,
    floating: bool,
    opacity: f32,
    /// The card left behind by a drag does not draw the thumbnail, so a capture target is
    /// drawn once per frame at one size.
    live: bool,
}

impl Overview {
    pub fn view<'a>(&'a self, env: &Env<'a>) -> Element<'a, panel::Message> {
        let env = *env;
        // The pointer's geometry is in the coordinates of its own layout, so it rises too.
        let cards = Pointer::new(
            self,
            responsive(move |size| self.sized(&env, (size.width, size.height))),
        );
        panel::dimmed(env.theme, container(panel::rising(&env, cards)))
    }

    fn sized<'a>(&'a self, env: &Env<'a>, surface: (f32, f32)) -> Element<'a, panel::Message> {
        let theme = env.theme;
        let fresh;
        let layout = if self.size == Some(surface) && self.layout.surface == surface {
            &self.layout
        } else {
            let mut built = Layout::default();
            built.build(
                &self.lanes,
                |index| self.windows[index].aspect(),
                surface,
            );
            fresh = built;
            &fresh
        };
        let drop = self.drag.map(|drag| {
            layout.hit(
                &self.lanes,
                drag.pointer.0,
                drag.pointer.1,
                self.list.position(),
                &self.lane_shown,
            )
        });

        let mut list = Strip::new(
            Axis::Vertical,
            self.list.position(),
            self.lanes.lanes.len(),
        );
        for (index, (lane, place)) in self
            .lanes
            .lanes
            .iter()
            .zip(&layout.lanes)
            .enumerate()
        {
            list = list.push(
                place.y,
                place.height,
                self.lane(env, index, lane, drop),
            );
        }
        let list = container(list)
            .width(Length::Fill)
            .height(layout.list.height);

        let style = card_style(theme, true);
        let card = container(list)
            .padding(PADDING)
            .width(layout.panel.width)
            .height(layout.panel.height)
            .style(move |_| style);
        let mut root = stack![container(card).center(Length::Fill), self.cards(env, layout, drop)];
        if let Some(drag) = &self.drag {
            root = root.push(self.preview(env, drag));
        }
        if env
            .capture
            .is_some_and(|capture| capture.needs_gpu())
        {
            root = root.push(deskshell_wl::gpu_probe());
        }
        root.into()
    }

    fn preview<'a>(&'a self, env: &Env<'a>, drag: &Drag) -> Element<'a, panel::Message> {
        let Some(window) = self
            .windows
            .iter()
            .position(|window| window.address == drag.address)
        else {
            return Space::new().into();
        };
        let look = Look {
            selected: true,
            highlighted: false,
            border: card_border(&env.theme.colors, true, false),
            floating: true,
            opacity: FLOATING_OPACITY,
            live: true,
        };
        let place = drag.place();
        // Strips give the card its full size near the surface's edges, where `pin` would
        // shrink it.
        let row = Strip::new(Axis::Horizontal, 0.0, 1).push(
            place.x,
            place.width,
            self.card(env, window, place.width, look),
        );
        Strip::new(Axis::Vertical, 0.0, 1)
            .push(place.y, place.height, row)
            .into()
    }

    fn lane<'a>(
        &'a self,
        env: &Env<'a>,
        index: usize,
        lane: &Lane,
        drop: Option<Hit>,
    ) -> Element<'a, panel::Message> {
        let theme = env.theme;
        let colors = &theme.colors;
        let text = &self.lane_texts[index];
        let drop_hovered = drop.is_some_and(|hit| hit.lane == Some(index));
        let background = if drop_hovered {
            colors.tint_container
        } else if lane.is_empty() {
            Color::TRANSPARENT
        } else {
            colors.container
        };
        let border = Border {
            color: self.drawn(
                &self.lane_borders,
                &lane.id,
                lane_border(colors, drop_hovered, text.active),
                colors,
            ),
            width: if drop_hovered { 2.0 } else { 1.0 },
            radius: RADIUS.into(),
        };
        let content: Element<'a, panel::Message> = if lane.is_empty() {
            self.empty_lane(theme, index, lane, drop_hovered)
        } else {
            container(self.rail(theme, index))
                .padding(INSET)
                .into()
        };
        container(content)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(move |_| container::Style {
                background: Some(Background::Color(background)),
                border,
                ..container::Style::default()
            })
            .into()
    }

    /// The overview stays on its output while the focus follows the pointer to another one.
    fn scale_factor(&self, env: &Env<'_>) -> f32 {
        let own = env.hypr_state.and_then(|state| {
            let state = state.borrow();
            let own = self.output.as_deref()?;
            state
                .monitors
                .iter()
                .find(|monitor| monitor.name == own && monitor.scale > 0.0)
                // Rounded as in `focused_scale`.
                .map(|monitor| (monitor.scale * 120.0).round().max(1.0) as f32 / 120.0)
        });
        own.or_else(|| focused_scale(env))
            .unwrap_or(1.0)
    }

    fn cards<'a>(
        &'a self,
        env: &Env<'a>,
        layout: &Layout,
        drop: Option<Hit>,
    ) -> Cards<'a, panel::Message> {
        let colors = &env.theme.colors;
        let list = layout.list;
        let left = list.x + (INSET + RAIL + RAIL_GAP);
        let strips =
            Rectangle { x: left, y: list.y, width: layout.area_width(), height: list.height };
        let mut cards = Cards::new(strips, RADIUS, self.lanes.order.len())
            .revision(self.revision)
            .landing(self.landing)
            .scale_factor(self.scale_factor(env));
        for ((lane, place), &scroll) in self
            .lanes
            .lanes
            .iter()
            .zip(&layout.lanes)
            .zip(&self.lane_shown)
        {
            let top = list.y + (place.y - self.list.position()) + INSET;
            for slot in lane.cards.clone() {
                let window = self.lanes.order[slot];
                let address = self.windows[window].address;
                let dragged = self
                    .drag
                    .is_some_and(|drag| drag.address == address);
                let (selected, highlighted) = self.card_flags(slot, drop);
                let look = Look {
                    selected,
                    highlighted,
                    border: self.drawn(
                        &self.card_borders,
                        &(lane.id, address),
                        card_border(colors, selected, highlighted),
                        colors,
                    ),
                    floating: false,
                    opacity: if dragged { DRAGGED_OPACITY } else { 1.0 },
                    live: !dragged,
                };
                let card = layout.cards[slot];
                let rest = Rectangle {
                    x: left + (card.x - scroll),
                    y: top,
                    width: card.width,
                    height: layout.card_height(),
                };
                cards.push(
                    Place { address, lane: lane.id, rest, along: card.x, scroll },
                    dim(colors.solid, look.opacity),
                    self.card(env, window, rest.width, look),
                );
            }
        }
        cards
    }

    fn rail<'a>(&'a self, theme: &Theme, index: usize) -> Element<'a, panel::Message> {
        let colors = &theme.colors;
        let text = &self.lane_texts[index];
        let (background, name_ink, count_ink) = if text.active {
            (
                colors.accent,
                colors.accent_text,
                dim(colors.accent_text, 0.7),
            )
        } else {
            (
                colors.container,
                colors.text_primary,
                colors.text_muted,
            )
        };
        let mut content = column![
            container(
                iced::widget::text(text.name.as_str())
                    .font(theme.font(Weight::Semibold))
                    .size(44)
                    .color(name_ink)
                    .wrapping(Wrapping::None)
            )
            .width(Length::Fill)
            .clip(true),
            iced::widget::text(text.count.as_str())
                .font(theme.font(Weight::Normal))
                .size(12)
                .color(count_ink)
                .wrapping(Wrapping::None),
        ]
        .spacing(2)
        .height(Length::Fill);
        if text.active {
            content = content
                .push(Space::new().height(Length::Fill))
                .push(
                    icon("radio_button_checked")
                        .fill(true)
                        .color(colors.accent_text),
                );
        }
        let radius = RADIUS;
        container(content)
            .width(RAIL)
            .height(Length::Fill)
            .padding(14)
            .style(move |_| container::Style {
                background: Some(Background::Color(background)),
                border: Border { radius: radius.into(), ..Border::default() },
                ..container::Style::default()
            })
            .into()
    }

    fn empty_lane<'a>(
        &'a self,
        theme: &Theme,
        index: usize,
        lane: &Lane,
        drop_hovered: bool,
    ) -> Element<'a, panel::Message> {
        let colors = &theme.colors;
        let text = &self.lane_texts[index];
        let symbol = if lane.phantom { "add" } else { "check_box_outline_blank" };
        let mut texts = column![
            iced::widget::text(text.label.as_str())
                .font(theme.font(Weight::Normal))
                .size(14)
                .color(colors.text_secondary)
                .wrapping(Wrapping::None)
        ]
        .spacing(2);
        if drop_hovered {
            texts = texts.push(
                iced::widget::text("Release to move the window here")
                    .font(theme.font(Weight::Normal))
                    .size(12)
                    .color(colors.text_muted),
            );
        }
        let mut line = Row::with_capacity(4)
            .push(
                icon(symbol)
                    .size(22.0)
                    .color(if drop_hovered { colors.tint } else { colors.text_secondary }),
            )
            .push(texts)
            .push(Space::new().width(Length::Fill))
            .spacing(14)
            .align_y(Alignment::Center);
        if text.active {
            let pill = colors.accent_container;
            line = line.push(
                container(
                    iced::widget::text("Active")
                        .font(theme.font(Weight::Bold))
                        .size(11)
                        .color(colors.accent),
                )
                .padding([0, 10])
                .height(24)
                .center_y(24)
                .style(move |_| container::Style {
                    background: Some(Background::Color(pill)),
                    border: Border { radius: 12.0.into(), ..Border::default() },
                    ..container::Style::default()
                }),
            );
        }
        container(line)
            .padding([0, 20])
            .center_y(Length::Fill)
            .into()
    }

    /// `width` is the card's at rest.
    fn card<'a>(
        &'a self,
        env: &Env<'a>,
        window: usize,
        width: f32,
        look: Look,
    ) -> Element<'a, panel::Message> {
        let theme = env.theme;
        let colors = &theme.colors;
        let card = &self.cards[window];
        let address = self.windows[window].address;
        let opacity = look.opacity;
        let background = if look.floating {
            colors.solid
        } else if look.selected {
            colors.container_highest
        } else if look.highlighted {
            tint(colors.container_high, HIGHLIGHT)
        } else {
            colors.container_high
        };
        let border_width = if look.selected { 2.0 } else { 1.0 };
        let handle = self.icon(&card.icon);

        let capture = env.capture.filter(|_| look.live);
        let thumbnail = capture
            .and_then(|capture| capture.target(address))
            .map(|(capture, id)| deskshell_wl::thumbnail(capture, id));
        let has_frame = capture.is_some_and(|capture| capture.has_frame(address));
        let placeholder = (!has_frame).then(|| {
            container(app(
                theme,
                handle,
                PREVIEW_ICON,
                PREVIEW_ICON_OPACITY * opacity,
            ))
            .center(Length::Fill)
        });
        let preview: Element<'a, panel::Message> = match (thumbnail, placeholder) {
            (Some(thumbnail), Some(placeholder)) => stack![thumbnail, placeholder].into(),
            (Some(thumbnail), None) => thumbnail,
            (None, Some(placeholder)) => placeholder.into(),
            (None, None) => Space::new().into(),
        };
        let well = dim(colors.well, opacity);
        let radius = RADIUS;
        let top = radius - border_width;
        let preview = container(preview)
            .width(Length::Fill)
            .height(Length::Fill)
            .clip(true)
            .style(move |_| container::Style {
                background: Some(Background::Color(well)),
                border: Border {
                    radius: border::Radius { top_left: top, top_right: top, ..Default::default() },
                    ..Border::default()
                },
                ..container::Style::default()
            });

        let title = if card.title.is_empty() { "Untitled" } else { card.title.as_str() };
        let active = self.active_window == Some(address);
        // What the row below leaves at rest, in the row's own order of subtraction.
        let inside = width - 2.0 * FOOTER_SIDE;
        let line_width = if active {
            inside - 2.0 * FOOTER_SPACING - FOOTER_ICON - DOT
        } else {
            inside - FOOTER_SPACING - FOOTER_ICON
        };
        let line = |text| clip_x(container(Line::new(text, line_width)).width(Length::Fill));
        let texts = column![
            line(
                text::mixed(theme, title, Tone::Primary, Weight::Bold)
                    .size(13)
                    .color(dim(colors.text_primary, opacity))
                    .wrapping(Wrapping::None)
            ),
            line(
                text::mixed(theme, &card.app, Tone::Muted, Weight::Normal)
                    .size(12)
                    .color(dim(colors.text_muted, opacity))
                    .wrapping(Wrapping::None)
            ),
        ]
        .width(Length::Fill);
        let mut footer = Row::with_capacity(3)
            .push(app(theme, handle, FOOTER_ICON, opacity))
            .push(texts)
            .spacing(FOOTER_SPACING)
            .align_y(Alignment::Center);
        if active {
            let dot = dim(colors.tint, opacity);
            footer = footer.push(
                container(Space::new())
                    .width(DOT)
                    .height(DOT)
                    .style(move |_| container::Style {
                        background: Some(Background::Color(dot)),
                        border: Border { radius: 4.0.into(), ..Border::default() },
                        ..container::Style::default()
                    }),
            );
        }
        let footer = container(footer)
            .width(Length::Fill)
            .height(FOOTER)
            .padding(Padding { top: 16.0, right: FOOTER_SIDE, bottom: 10.0, left: FOOTER_SIDE })
            .center_y(FOOTER);

        let background = dim(background, opacity);
        let border_color = dim(look.border, opacity);
        container(column![
            container(preview)
                .padding(Padding {
                    top: border_width,
                    right: border_width,
                    bottom: 0.0,
                    left: border_width,
                })
                .height(Length::Fill),
            footer,
        ])
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |_| container::Style {
            background: Some(Background::Color(background)),
            border: Border { color: border_color, width: border_width, radius: radius.into() },
            ..container::Style::default()
        })
        .into()
    }
}

pub(super) fn card_border(colors: &Colors, selected: bool, highlighted: bool) -> Color {
    if selected {
        colors.accent
    } else if highlighted {
        colors.border
    } else {
        colors.border_muted
    }
}

pub(super) fn lane_border(colors: &Colors, drop_hovered: bool, active: bool) -> Color {
    if drop_hovered {
        colors.accent
    } else if active {
        colors.accent_container
    } else {
        colors.container_high
    }
}

fn app<'a>(
    theme: &Theme,
    handle: Option<&Handle>,
    size: f32,
    opacity: f32,
) -> Element<'a, panel::Message> {
    match handle {
        Some(handle) => image(handle.clone())
            .width(size)
            .height(size)
            .content_fit(ContentFit::Contain)
            .opacity(opacity)
            .into(),
        None => app_icon(theme, None, None, size),
    }
}
