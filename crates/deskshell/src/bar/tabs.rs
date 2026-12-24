//! The window tabs, the OSD level that takes their place, the OSD popup and the tab tooltip.

use deskshell_core::bar::title_max_width;
use deskshell_ui::anim::Lerp as _;
use deskshell_ui::text::{self, Tone};
use deskshell_ui::{Picture, Theme, clip_x, icon, rounded_card};
use iced::advanced::widget::Id;
use iced::alignment::Horizontal;
use iced::font::Weight;
use iced::widget::text::Wrapping;
use iced::widget::{Row, Space, column, container, image, row};
use iced::{Alignment, Background, Border, Color, ContentFit, Element, Length, Padding};

use super::anim::{self, ChipKey, Part, Piece};
use super::hypr::Monitor;
use super::osd::Osd;
use super::view::{capsule, filled, tip_spot};
use super::widgets::{Button, Place, bracket, clip, spot};
use super::{Bars, Hover, Message, Surface};

// iced has no group opacity, so an opacity is multiplied into each colour drawn.
pub fn fade(color: Color, alpha: f32) -> Color {
    Color { a: color.a * alpha, ..color }
}

// The pill and chips are clip boxes, so content keeps its natural size while a box resizes.
// A layer at opacity 0 is not built, so it takes no input.
pub fn view<'a>(
    bars: &'a Bars,
    surface: &'a Surface,
    theme: &'a Theme,
    max_width: f32,
) -> Element<'a, Message> {
    let monitor = surface
        .monitor
        .as_deref()
        .and_then(|name| bars.hypr.monitor(name));
    let osd_here = monitor.is_some_and(|monitor| bars.osd_in_pill(&monitor.name));
    let anim = &surface.anim;
    let (tabs_alpha, osd_alpha) = anim.layers(osd_here);
    let chips: Element<'a, Message> = if tabs_alpha > 0.0 {
        tabs(
            bars, monitor, surface, theme, max_width, tabs_alpha,
        )
    } else {
        Space::new().into()
    };
    let level: Element<'a, Message> = if osd_alpha > 0.0 {
        level(
            &bars.osd,
            theme,
            anim.level(bars.osd.level),
            osd_alpha,
        )
    } else {
        Space::new().into()
    };
    let pill = clip(anim.pill(), theme.sizes.bar_pill_height)
        .push(chips, Place::Center { pad: anim::PILL_PAD })
        .push(level, Place::Center { pad: anim::OSD_PAD });
    spot(capsule(theme, pill, Padding::ZERO))
        .on_scroll(Message::Tabs)
        .into()
}

fn tabs<'a>(
    bars: &'a Bars,
    monitor: Option<&'a Monitor>,
    surface: &'a Surface,
    theme: &'a Theme,
    max_width: f32,
    alpha: f32,
) -> Element<'a, Message> {
    let anim = &surface.anim;
    let present = anim.parts(monitor);
    let mut bracketed = monitor.and_then(bracketed);
    let mut content = row![].align_y(Alignment::Center);
    let mut inner: Option<Row<'a, Message>> = None;
    for piece in anim.pieces(&present) {
        let opens = bracketed.is_some_and(|(first, _)| first == piece.part);
        let gap = gap(piece.gap);
        let part = part(
            bars, monitor, surface, theme, max_width, alpha, piece,
        );
        match &mut inner {
            None if opens => {
                content = content.push(gap);
                inner = Some(row![part].align_y(Alignment::Center));
            }
            None => content = content.push(gap).push(part),
            Some(_) => inner = inner.map(|row| row.push(gap).push(part)),
        }
        if bracketed.is_some_and(|(_, last)| last == piece.part) {
            bracketed = None;
            if let Some(row) = inner.take() {
                let primary = theme.colors.text_primary;
                content = content.push(bracket(
                    row,
                    fade(primary, 0.05 * alpha),
                    fade(primary, 0.3 * alpha),
                    16.0,
                ));
            }
        }
    }
    container(content)
        .height(32)
        .center_y(32)
        .into()
}

// A row drops a child whose width is fixed at 0, and then every chip behind it loses its state.
fn gap(width: f32) -> Space {
    if width > 0.0 { Space::new().width(width) } else { Space::new() }
}

/// The first and last chip in the bracket around the windows on screen.
fn bracketed(monitor: &Monitor) -> Option<(Part, Part)> {
    let tabs = &monitor.tabs;
    if !tabs.show_bracket() {
        return None;
    }
    let chip = |position: usize| {
        let address = monitor.chips[tabs.tiled[position]].address;
        Part::Chip(ChipKey { address, float: false })
    };
    tabs.first_visible()
        .map(chip)
        .zip(tabs.last_visible().map(chip))
}

// A part that opens or closes is cut at its width. The plate of a chip fills that width.
fn part<'a>(
    bars: &'a Bars,
    monitor: Option<&'a Monitor>,
    surface: &'a Surface,
    theme: &'a Theme,
    max_width: f32,
    alpha: f32,
    piece: Piece,
) -> Element<'a, Message> {
    let look = surface.anim.look(piece.part);
    let content = match piece.part {
        Part::Chip(key) => {
            return chip(
                bars, monitor, surface, theme, max_width, alpha, key, piece,
            );
        }
        Part::Idle => {
            let desktop = if piece.leaving {
                look.is_some_and(|look| look.desktop)
            } else {
                monitor.is_none_or(|monitor| monitor.tabs.desktop_idle())
            };
            idle(bars, theme, desktop, alpha)
        }
        Part::Separator => container(filled(
            Space::new().width(1).height(18),
            fade(theme.colors.border_muted, alpha),
            0.0,
        ))
        .width(anim::SEPARATOR)
        .center_x(anim::SEPARATOR)
        .into(),
        Part::Stack => {
            let count = match (look, monitor) {
                (Some(look), _) if piece.leaving => &look.count,
                (_, Some(monitor)) => &monitor.stack_count,
                _ => "",
            };
            let id = tip_spot(bars, surface, Hover::Stack);
            stack(count, theme, alpha, piece.leaving, id)
        }
    };
    if piece.shown < 1.0 {
        clip(Some(piece.width), 32.0)
            .push(content, UNCOVER)
            .into()
    } else {
        content
    }
}

const UNCOVER: Place = Place::Start { left: 0.0, right: 0.0 };

fn idle<'a>(bars: &'a Bars, theme: &'a Theme, desktop: bool, alpha: f32) -> Element<'a, Message> {
    let content: Element<'a, Message> = if desktop {
        row![
            icon("desktop_windows")
                .size(anim::ICON)
                .color(fade(theme.colors.text_secondary, alpha)),
            text::label(
                theme,
                anim::DESKTOP,
                Tone::Secondary,
                Weight::Normal
            )
            .size(anim::LABEL_SIZE)
            .color(fade(theme.colors.text_secondary, alpha))
            .wrapping(Wrapping::None),
        ]
        .spacing(anim::ROW_GAP)
        .align_y(Alignment::Center)
        .into()
    } else {
        flag(bars)
    };
    container(content)
        .padding([0.0, anim::IDLE_PAD])
        .into()
}

// The wgpu text pipeline draws colour glyphs in their own colours, so the flag cannot fade.
fn flag<'a>(bars: &'a Bars) -> Element<'a, Message> {
    iced::widget::text(bars.hypr.flag)
        .size(anim::FLAG_SIZE)
        .wrapping(Wrapping::None)
        .into()
}

fn app_icon<'a>(bars: &'a Bars, name: &str, opacity: f32) -> Element<'a, Message> {
    match bars.icons.get(name) {
        Some(handle) => Picture::new(
            handle,
            image(handle.clone())
                .width(anim::ICON)
                .height(anim::ICON)
                .content_fit(ContentFit::Contain)
                .opacity(opacity),
        )
        .into(),
        None => Space::new()
            .width(anim::ICON)
            .height(anim::ICON)
            .into(),
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "a chip reads the bar, its monitor, its surface and the theme"
)]
fn chip<'a>(
    bars: &'a Bars,
    monitor: Option<&'a Monitor>,
    surface: &'a Surface,
    theme: &'a Theme,
    max_width: f32,
    alpha: f32,
    key: ChipKey,
    piece: Piece,
) -> Element<'a, Message> {
    let colors = &theme.colors;
    let anim = &surface.anim;
    let address = key.address;
    let present = monitor
        .filter(|_| !piece.leaving)
        .and_then(|monitor| Some((monitor, monitor.chip(address)?)));
    let (icon, label, thai, focused, visible) = match (present, anim.look(piece.part)) {
        (Some((monitor, (index, chip))), _) => (
            chip.icon.as_str(),
            chip.label.as_str(),
            chip.label_thai,
            monitor.tabs.focused == Some(index),
            monitor.tabs.visible_on_screen(index),
        ),
        (None, Some(look)) => (
            look.icon.as_str(),
            look.label.as_str(),
            look.thai,
            look.focused,
            true,
        ),
        (None, None) => return Space::new().into(),
    };
    let hovered = surface.hovered == Some(Hover::Chip(address));
    let resting = if visible || hovered { 1.0 } else { anim::OFF_SCREEN };
    let alpha = alpha
        * anim
            .chip_opacity(key)
            .unwrap_or(resting);
    let width = anim.chip(key);
    let content = if focused {
        let ink = fade(colors.text_primary, alpha);
        let label: Element<'a, Message> = if thai {
            text::mixed(theme, label, Tone::Primary, Weight::Medium)
                .size(anim::LABEL_SIZE)
                .color(ink)
                .wrapping(Wrapping::None)
                .into()
        } else {
            text::label(theme, label, Tone::Primary, Weight::Medium)
                .size(anim::LABEL_SIZE)
                .color(ink)
                .wrapping(Wrapping::None)
                .into()
        };
        let title_width = monitor.map_or(f32::INFINITY, |monitor| {
            title_max_width(
                max_width,
                monitor.tabs.tiled.len(),
                monitor.tabs.floating.len(),
            )
        });
        clip(width, 32.0).push(
            row![
                flag(bars),
                app_icon(bars, icon, alpha),
                clip_x(container(label).max_width(title_width)),
            ]
            .spacing(anim::ROW_GAP)
            .align_y(Alignment::Center),
            Place::Start { left: anim::FOCUSED_LEFT, right: anim::FOCUSED_RIGHT },
        )
    } else {
        clip(width, 32.0).push(
            app_icon(bars, icon, alpha),
            Place::Center { pad: (anim::CHIP - anim::ICON) / 2.0 },
        )
    };
    let content = if piece.shown < 1.0 {
        clip(Some(piece.width), 32.0).push(content, UNCOVER)
    } else {
        content
    };
    let mut area = spot(content).radius(16.0);
    let focus = anim
        .chip_focus(key)
        .unwrap_or(if focused { 1.0 } else { 0.0 });
    if focus > 0.0 {
        area = area.base(fade(colors.surface_active, alpha * focus));
    }
    if piece.leaving {
        return area.into();
    }
    if focus < 1.0 {
        let hover = colors
            .container_high
            .lerp(colors.surface_active, focus);
        area = area.hover(fade(hover, alpha));
    }
    area.on_press(move |button, _| (button == Button::Left).then_some(Message::Tab(address)))
        .on_hover(move |entered, bounds| Message::Hover(Hover::Chip(address), entered, bounds))
        .id(tip_spot(bars, surface, Hover::Chip(address)))
        .into()
}

fn stack<'a>(
    count: &'a str,
    theme: &'a Theme,
    alpha: f32,
    leaving: bool,
    id: Option<Id>,
) -> Element<'a, Message> {
    let area = spot(
        container(
            row![
                icon("layers")
                    .size(anim::ICON)
                    .color(fade(theme.colors.text_primary, alpha)),
                text::label(theme, count, Tone::Primary, Weight::Semibold)
                    .size(anim::LABEL_SIZE)
                    .color(fade(theme.colors.text_primary, alpha))
                    .wrapping(Wrapping::None),
            ]
            .spacing(anim::STACK_GAP)
            .align_y(Alignment::Center),
        )
        .padding([0.0, anim::IDLE_PAD])
        .height(30)
        .center_y(30),
    )
    .radius(15.0);
    if leaving {
        return area.into();
    }
    area.hover(fade(theme.colors.surface_active, alpha))
        .on_press(|button, _| (button == Button::Left).then_some(Message::Stack))
        .on_hover(|entered, bounds| Message::Hover(Hover::Stack, entered, bounds))
        .id(id)
        .into()
}

pub fn level<'a, M: 'a>(osd: &'a Osd, theme: &'a Theme, fill: f32, alpha: f32) -> Element<'a, M> {
    let colors = &theme.colors;
    let (badge, ink) = if osd.muted {
        (colors.danger_container, colors.danger)
    } else {
        (colors.accent, colors.accent_text)
    };
    let badge = fade(badge, alpha);
    let badge = container(
        icon(osd.icon)
            .size(18.0)
            .fill(true)
            .color(fade(ink, alpha)),
    )
    .center(30)
    .style(move |_| container::Style {
        background: Some(Background::Color(badge)),
        border: Border { radius: 15.0.into(), ..Border::default() },
        ..container::Style::default()
    });
    if osd.text {
        let line = text::label(theme, &osd.label, Tone::Primary, Weight::Semibold)
            .size(14)
            .color(fade(colors.text_primary, alpha))
            .wrapping(Wrapping::None);
        return row![badge, line]
            .spacing(12)
            .align_y(Alignment::Center)
            .into();
    }
    let (track, accent) = (
        fade(colors.container_highest, alpha),
        fade(colors.accent, alpha),
    );
    let fill = container(Space::new())
        .width(200.0 * fill.clamp(0.0, 1.0))
        .height(8)
        .style(move |_| container::Style {
            background: Some(Background::Color(accent)),
            border: Border { radius: 4.0.into(), ..Border::default() },
            ..container::Style::default()
        });
    let track = container(fill)
        .width(200)
        .height(8)
        .style(move |_| container::Style {
            background: Some(Background::Color(track)),
            border: Border { radius: 4.0.into(), ..Border::default() },
            ..container::Style::default()
        });
    let label = text::label(theme, &osd.label, Tone::Primary, Weight::Semibold)
        .size(14)
        .color(fade(colors.text_primary, alpha))
        .wrapping(Wrapping::None)
        .width(48)
        .align_x(Horizontal::Right);
    row![badge, track, label]
        .spacing(12)
        .align_y(Alignment::Center)
        .into()
}

pub fn popup<'a, M: 'a>(osd: &'a Osd, theme: &'a Theme, opacity: f32, fill: f32) -> Element<'a, M> {
    let card = rounded_card(theme, theme.sizes.bar_pill_radius);
    let style = container::Style {
        background: card
            .background
            .map(|background| background.scale_alpha(opacity)),
        border: Border { color: fade(card.border.color, opacity), ..card.border },
        ..card
    };
    container(level(osd, theme, fill, opacity))
        .center(Length::Fill)
        .style(move |_| style)
        .into()
}

pub fn tooltip<'a, M: 'a>(
    title: &'a str,
    title_thai: bool,
    detail: &'a str,
    theme: &'a Theme,
) -> Element<'a, M> {
    let title: Element<'a, M> = if title_thai {
        text::mixed(theme, title, Tone::Primary, Weight::Medium)
            .size(13)
            .wrapping(Wrapping::None)
            .into()
    } else {
        text::label(theme, title, Tone::Primary, Weight::Medium)
            .size(13)
            .wrapping(Wrapping::None)
            .into()
    };
    let style = rounded_card(theme, TIP_RADIUS);
    container(
        column![
            clip_x(container(title).max_width(TIP_TITLE_MAX)),
            text::label(theme, detail, Tone::Muted, Weight::Normal)
                .size(11)
                .wrapping(Wrapping::None),
        ]
        .spacing(1),
    )
    .padding([0, 14])
    .width(Length::Fill)
    .height(Length::Fill)
    .center_y(Length::Fill)
    .style(move |_| style)
    .into()
}

pub const TIP_RADIUS: f32 = 14.0;
pub const TIP_TITLE_MAX: f32 = 532.0;
pub const TIP_MAX: f32 = 560.0;
pub const TIP_HEIGHT: u32 = 52;
pub const TIP_GAP: f32 = 11.0;
