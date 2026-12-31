//! The bar's view: the left group, the tabs in the middle and the right group.

use std::sync::Arc;

use deskshell_ui::text::{self, Tone};
use deskshell_ui::{Picture, Theme, icon, presence_row, rounded_card, uncover_x};
use iced::advanced::widget::Id;
use iced::font::Weight;
use iced::widget::text::Wrapping;
use iced::widget::{Space, container, image, row};
use iced::{Alignment, Background, Border, Color, ContentFit, Element, Length, Padding};

use super::hypr::Dot;
use super::update::Update;
use super::widgets::{Button, Group, groups, spot};
use super::{Bars, Highlight, Hover, Message, Pill, Surface, in_use, media, recording, tabs, tray};

const MEDIA_PILL: Id = Id::new("bar-media-pill");
const UPDATE_PILL: Id = Id::new("bar-update-pill");
const MENU_ICON: Id = Id::new("bar-menu-icon");
const TIP_SPOT: Id = Id::new("bar-tip-spot");

const DOT_MARGIN: f32 = 5.0;

/// The plate behind an icon that has none at rest.
const PLATE: f32 = 28.0;

/// The items in the bar's rows. One that leaves stays in its row until it is closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Item {
    Avatar,
    Dots,
    Rule,
    Tray,
    Update,
    Right,
    Media,
    Recording,
    InUse,
    Cluster,
    Clock,
    Network,
    Bluetooth,
    Volume,
    Mic,
    KeepAwake,
    Bell,
    Lead,
    Glyph,
    Count,
    Trail,
    Ring,
    Label,
}

pub fn view<'a>(
    bars: &'a Bars,
    surface: &'a Surface,
    theme: &'a Theme,
    highlight: Highlight,
) -> Element<'a, Message> {
    let groups = groups(
        left(bars, surface, theme),
        move |max_width| tabs::view(bars, surface, theme, max_width),
        right(bars, surface, theme, highlight),
    )
    .on_max_width(Message::MaxWidth)
    .on_inset(MEDIA_PILL, |inset| {
        Message::PillInset(Pill::Media, inset)
    })
    .on_inset(UPDATE_PILL, |inset| {
        Message::PillInset(Pill::Updates, inset)
    })
    .on_place(
        MENU_ICON,
        surface.menu.as_ref().map(|menu| menu.x),
        Message::MenuPlace,
    )
    .report_again(bars.widths.stale(theme) || surface.anim.wants_width());
    let Some(tip) = bars.tip_on(surface.id) else {
        return groups.into();
    };
    let target = tip.target;
    let (group, moves) = match target {
        Hover::Chip(_) | Hover::Stack => (Group::Center, surface.anim.tabs_move()),
        Hover::InUse => (Group::Right, false),
    };
    groups
        .on_middle(TIP_SPOT, group, tip.x, moves, move |x| {
            Message::TipPlace(target, x)
        })
        .into()
}

/// The name of the spot the tooltip hangs from, if it is that of `target`.
pub fn tip_spot(bars: &Bars, surface: &Surface, target: Hover) -> Option<Id> {
    bars.tip_on(surface.id)
        .is_some_and(|tip| tip.target == target)
        .then_some(TIP_SPOT)
}

pub fn capsule<'a>(
    theme: &Theme,
    content: impl Into<Element<'a, Message>>,
    padding: Padding,
) -> container::Container<'a, Message> {
    let style = rounded_card(theme, theme.sizes.bar_pill_radius);
    container(content)
        .padding(padding)
        .height(theme.sizes.bar_pill_height)
        .center_y(theme.sizes.bar_pill_height)
        .style(move |_| style)
}

fn rule<'a>(theme: &Theme, height: f32) -> Element<'a, Message> {
    let color = theme.colors.border_muted;
    container(Space::new())
        .width(1)
        .height(height)
        .style(move |_| container::Style {
            background: Some(Background::Color(color)),
            ..container::Style::default()
        })
        .into()
}

fn left<'a>(bars: &'a Bars, surface: &'a Surface, theme: &'a Theme) -> Element<'a, Message> {
    let avatar: Element<'a, Message> = match &bars.avatar {
        Some(handle) => Picture::new(
            handle,
            image(handle.clone())
                .width(32)
                .height(32)
                .content_fit(ContentFit::Contain),
        )
        .into(),
        None => container(
            icon("account_circle")
                .size(28.0)
                .fill(true)
                .color(theme.colors.text_secondary),
        )
        .center(32)
        .into(),
    };
    let colors = &theme.colors;
    let still = surface.anim.still();
    let avatar = spot(avatar)
        .hover(colors.container_high)
        .radius(16.0)
        .over()
        .on_press(|button, _| match button {
            Button::Left | Button::Right => Some(Message::Launcher(button)),
            Button::Middle => None,
        });

    let dots = presence_row()
        .still(still)
        .extend(
            surface
                .anim
                .dots(&bars.hypr.dots)
                .map(|(dot, leaving)| {
                    (
                        dot.id,
                        leaving,
                        workspace_dot(dot, surface, theme, still),
                    )
                }),
        );
    let dots = spot(dots).on_scroll(Message::Workspaces);

    let menu = surface
        .menu
        .as_ref()
        .map(|menu| menu.item.as_str());
    // A rule is 1 px wide, so by itself it would come only with the last pixel.
    let items = presence_row()
        .spacing(8)
        .align(Alignment::Center)
        .still(still)
        .push(
            None,
            bars.tray.items.is_empty(),
            uncover_x(
                container(rule(theme, 18.0)).padding(Padding { right: 2.0, ..Padding::ZERO }),
            ),
        )
        .extend(
            bars.tray
                .leaving
                .merge(&bars.tray.items, |item| &item.key)
                .map(|(item, leaving)| {
                    (
                        Some(Arc::clone(&item.key)),
                        leaving,
                        uncover_x(tray_item(bars, item, theme, menu)).into(),
                    )
                }),
        );
    let content = presence_row()
        .spacing(10)
        .align(Alignment::Center)
        .still(still)
        .push(Item::Avatar, false, avatar)
        .push(Item::Dots, false, dots)
        .push(Item::Tray, false, items);
    capsule(
        theme,
        content,
        Padding { top: 0.0, right: 12.0, bottom: 0.0, left: 4.0 },
    )
    .into()
}

fn workspace_dot<'a>(
    dot: &Dot,
    surface: &Surface,
    theme: &Theme,
    still: bool,
) -> Element<'a, Message> {
    let colors = &theme.colors;
    let (base, hover) = if dot.urgent {
        (colors.danger, colors.danger)
    } else if dot.focused {
        (colors.text_primary, colors.text_primary)
    } else {
        (
            Color { a: colors.text_primary.a * 0.32, ..colors.text_primary },
            colors.text_secondary,
        )
    };
    let id = dot.id;
    spot(
        Space::new()
            .width(surface.anim.dot(id, dot.focused) + 2.0 * DOT_MARGIN)
            .height(32),
    )
    .inset(DOT_MARGIN, 8.0)
    .base(base)
    .hover(hover)
    .ease(still)
    .radius(4.0)
    .on_press(move |button, _| (button == Button::Left).then_some(Message::Workspace(id)))
    .into()
}

fn tray_item<'a>(
    bars: &'a Bars,
    item: &'a tray::TrayItem,
    theme: &Theme,
    menu: Option<&str>,
) -> Element<'a, Message> {
    let opacity: f32 = if item.passive { 0.55 } else { 1.0 };
    let picture = |handle: &'a image::Handle| -> Element<'a, Message> {
        Picture::new(
            handle,
            image(handle.clone())
                .width(tray::ICON_PX as f32)
                .height(tray::ICON_PX as f32)
                .content_fit(ContentFit::Contain)
                .opacity(opacity),
        )
        .into()
    };
    let icon: Element<'a, Message> = match (
        bars.tray.handle(&item.icon),
        bars.tray.handle(&item.overlay),
    ) {
        (Some(icon), Some(overlay)) => iced::widget::stack![picture(icon), picture(overlay)].into(),
        (Some(icon), None) | (None, Some(icon)) => picture(icon),
        (None, None) => Space::new()
            .width(tray::ICON_PX as f32)
            .height(tray::ICON_PX as f32)
            .into(),
    };
    let key = &*item.key;
    let side = tray::ICON_PX as f32;
    spot(
        container(icon)
            .width(side)
            .height(32)
            .center_y(32),
    )
    .hover(theme.colors.container_high)
    .inset((side - PLATE) / 2.0, PLATE)
    .radius(PLATE / 2.0)
    .on_press(move |button, bounds| Some(Message::Tray(key.to_owned(), button, bounds)))
    .on_scroll(move |angle| Message::TrayWheel(key.to_owned(), angle))
    .id((menu == Some(key)).then_some(MENU_ICON))
    .into()
}

fn right<'a>(
    bars: &'a Bars,
    surface: &'a Surface,
    theme: &'a Theme,
    highlight: Highlight,
) -> Element<'a, Message> {
    let colors = &theme.colors;
    let still = surface.anim.still();
    let clock = row![
        text::label(theme, &bars.time, Tone::Primary, Weight::Bold)
            .size(15)
            .wrapping(Wrapping::None),
        text::label(theme, &bars.date, Tone::Muted, Weight::Normal)
            .size(12)
            .wrapping(Wrapping::None),
    ]
    .spacing(6)
    .align_y(Alignment::End);
    let clock = spot(
        container(clock)
            .padding([0, 12])
            .height(32)
            .center_y(32),
    )
    .hover(colors.container_high)
    .radius(16.0)
    .on_press(|button, _| (button == Button::Left).then_some(Message::Clock));

    let media = &bars.media;
    let player = if media.active {
        Some((media.art.as_ref(), &media.levels))
    } else {
        media
            .leaving
            .get(&())
            .map(|gone| (gone.art.as_ref(), &gone.levels))
    };
    let users = if bars.in_use.is_empty() {
        bars.in_use.leaving.get(&()).copied()
    } else {
        Some(bars.in_use.dots())
    };
    let pill = presence_row()
        .spacing(2)
        .align(Alignment::Center)
        .still(still)
        .extend(player.map(|(art, levels)| {
            (
                Item::Media,
                !media.active,
                media_pill(
                    art,
                    levels,
                    theme,
                    highlight.media,
                    surface.anim.flash.value(),
                ),
            )
        }))
        .push(
            Item::Rule,
            !media.active,
            uncover_x(container(rule(theme, 18.0)).padding([0, 4])),
        )
        .extend(bars.recording.text().map(|text| {
            (
                Item::Recording,
                bars.recording.began().is_none(),
                spot(recording::pill(text, theme))
                    .hover(colors.container_high)
                    .radius(16.0)
                    .on_press(|button, _| (button == Button::Left).then_some(Message::Recording))
                    .into(),
            )
        }))
        .extend(users.map(|users| {
            (
                Item::InUse,
                bars.in_use.is_empty(),
                spot(in_use::dots(users, theme, still))
                    .hover(colors.container_high)
                    .radius(16.0)
                    .on_hover(|entered, bounds| Message::Hover(Hover::InUse, entered, bounds))
                    .id(tip_spot(bars, surface, Hover::InUse))
                    .into(),
            )
        }))
        .push(
            Item::Cluster,
            false,
            cluster(bars, theme, highlight.hub, still),
        )
        .push(Item::Clock, false, clock);
    let pill = capsule(
        theme,
        pill,
        Padding { top: 0.0, right: 4.0, bottom: 0.0, left: 4.0 },
    );
    let update = &bars.update;
    let shows_update = update.active || update.leaving.get(&()).is_some();
    presence_row()
        .spacing(8)
        .align(Alignment::Center)
        .still(still)
        .extend(shows_update.then(|| {
            (
                Item::Update,
                !update.active,
                update_pill(update, theme, highlight.updates, surface),
            )
        }))
        .push(Item::Right, false, pill)
        .into()
}

fn cluster<'a>(bars: &'a Bars, theme: &'a Theme, hub: bool, still: bool) -> Element<'a, Message> {
    let colors = &theme.colors;
    let status = &bars.status;
    let size = theme.sizes.icon_bar;
    let mic_ink = match (status.source, status.mic_muted) {
        (false, _) => colors.text_muted,
        (true, true) => colors.danger,
        (true, false) => colors.text_secondary,
    };
    let mut mic = spot(
        icon(status.mic)
            .size(size)
            .fill(true)
            .color(mic_ink),
    )
    .inset((size - PLATE) / 2.0, PLATE)
    .radius(PLATE / 2.0)
    .hit_margin(7.0);
    if status.source {
        mic = mic
            .hover(colors.container_high)
            .on_press(|button, _| (button == Button::Left).then_some(Message::Mic));
    }
    let icons = presence_row()
        .spacing(12)
        .align(Alignment::Center)
        .still(still)
        .push(
            Item::Network,
            false,
            icon(status.network)
                .size(size)
                .fill(true)
                .color(if status.network_on { colors.text_secondary } else { colors.text_muted }),
        )
        .push(
            Item::Bluetooth,
            false,
            icon(status.bluetooth)
                .size(size)
                .color(if status.bluetooth_on { colors.tint } else { colors.text_secondary }),
        )
        .push(
            Item::Volume,
            false,
            icon(status.volume)
                .size(size)
                .fill(true)
                .color(if status.volume_muted { colors.danger } else { colors.text_secondary }),
        )
        .push(Item::Mic, false, mic)
        .push(
            Item::KeepAwake,
            !bars.keep_awake,
            uncover_x(
                icon("coffee")
                    .size(size)
                    .fill(true)
                    .color(colors.warning),
            ),
        )
        .push(Item::Bell, false, bell(bars, theme, still));
    let (base, hover) = if hub {
        (
            Some(colors.container_highest),
            colors.container_highest,
        )
    } else {
        (None, colors.container_high)
    };
    let mut area = spot(
        container(icons)
            .padding([0, 10])
            .height(32)
            .center_y(32),
    )
    .hover(hover)
    .radius(16.0)
    .on_press(|button, _| (button == Button::Left).then_some(Message::Cluster))
    .on_scroll(Message::Volume);
    if let Some(base) = base {
        area = area.base(base);
    }
    area.into()
}

const BELL: f32 = 26.0;
const BELL_GLYPH: f32 = 16.0;

fn bell<'a>(bars: &'a Bars, theme: &'a Theme, still: bool) -> Element<'a, Message> {
    let colors = &theme.colors;
    let status = &bars.status;
    let (name, color) = if status.dnd {
        ("notifications_paused", colors.danger)
    } else if status.count > 0 {
        ("notifications", colors.text_primary)
    } else {
        ("notifications", colors.text_secondary)
    };
    let side = || Space::new().width(9.0);
    let empty = !status.bell_filled();
    let count = text::label(
        theme,
        &status.count_text,
        Tone::Primary,
        Weight::Semibold,
    )
    .size(13)
    .wrapping(Wrapping::None);
    let content = presence_row()
        .align(Alignment::Center)
        .still(still)
        .push(Item::Lead, empty, side())
        .push(
            Item::Glyph,
            false,
            icon(name)
                .size(BELL_GLYPH)
                .fill(status.count > 0)
                .color(color),
        )
        .push(
            Item::Count,
            status.count == 0,
            uncover_x(container(count).padding(Padding { left: 4.0, ..Padding::ZERO })),
        )
        .push(Item::Trail, empty, side());
    let chip = spot(
        container(content)
            .height(BELL)
            .center_y(BELL),
    )
    .radius(BELL / 2.0)
    .least(BELL)
    .hit_margin(if empty { (BELL - BELL_GLYPH) / 2.0 } else { 0.0 })
    .ease(still)
    .on_press(|button, _| Some(Message::Bell(button)));
    if status.dnd {
        chip.base(colors.danger_container)
    } else if status.count > 0 {
        chip.base(colors.container_highest)
    } else {
        chip.hover(colors.container_high)
    }
    .into()
}

/// The track flash lies over the hover background and under the content.
fn media_pill<'a>(
    art: Option<&'a image::Handle>,
    levels: &[f32; media::BARS],
    theme: &'a Theme,
    panel: bool,
    flash: f32,
) -> Element<'a, Message> {
    let colors = &theme.colors;
    let art: Element<'a, Message> = match art {
        Some(handle) => Picture::new(
            handle,
            image(handle.clone())
                .width(28)
                .height(28)
                .content_fit(ContentFit::Cover)
                .border_radius(9.0),
        )
        .into(),
        None => text::label(theme, "\u{f001}", Tone::Primary, Weight::Normal)
            .font(iced::Font::with_name(theme.fonts.mono))
            .size(12)
            .color(colors.accent)
            .into(),
    };
    let surface = colors.surface_active;
    let art = container(art)
        .center(28)
        .style(move |_| container::Style {
            background: Some(Background::Color(surface)),
            border: Border { radius: 9.0.into(), ..Border::default() },
            ..container::Style::default()
        });
    let (tint, muted) = (colors.tint, colors.border_muted);
    let levels = row(levels.iter().map(|&level| {
        let color = if level > 0.02 { tint } else { muted };
        container(Space::new())
            .width(3)
            .height(3.0 + level * media::GROWTH)
            .style(move |_| container::Style {
                background: Some(Background::Color(color)),
                border: Border { radius: 1.5.into(), ..Border::default() },
                ..container::Style::default()
            })
            .into()
    }))
    .spacing(2)
    .height(18)
    .align_y(Alignment::End);
    let highlight = (flash > 0.0).then(|| tabs::fade(colors.tint, 0.16 * flash));
    let mut pill = spot(
        container(uncover_x(
            row![art, levels]
                .spacing(9)
                .align_y(Alignment::Center),
        ))
        .padding(Padding { top: 0.0, right: 12.0, bottom: 0.0, left: 2.0 })
        .height(32)
        .center_y(32)
        .style(move |_| container::Style {
            background: highlight.map(Background::Color),
            border: Border { radius: 16.0.into(), ..Border::default() },
            ..container::Style::default()
        }),
    )
    .hover(if panel { colors.container_highest } else { colors.container_high })
    .radius(16.0)
    .on_press(|button, _| match button {
        Button::Left | Button::Right => Some(Message::Media(button)),
        Button::Middle => None,
    })
    .id(MEDIA_PILL);
    if panel {
        pill = pill.base(colors.container_highest);
    }
    pill.into()
}

fn update_pill<'a>(
    update: &'a Update,
    theme: &'a Theme,
    panel: bool,
    surface: &Surface,
) -> Element<'a, Message> {
    let colors = &theme.colors;
    let ring = super::update::ring(
        update.progress,
        update.indeterminate,
        update.active,
        surface.anim.covered(),
        colors.container_highest,
        colors.accent,
    );
    let content = presence_row()
        .spacing(8)
        .align(Alignment::Center)
        .still(surface.anim.still())
        .push(Item::Ring, false, ring)
        .push(
            Item::Label,
            false,
            text::label(theme, update.label(), Tone::Primary, Weight::Bold)
                .size(13)
                .wrapping(Wrapping::None),
        )
        .push(
            Item::Count,
            !update.shows_count(),
            uncover_x(
                text::label(
                    theme,
                    &update.count,
                    Tone::Secondary,
                    Weight::Normal,
                )
                .size(12)
                .wrapping(Wrapping::None),
            ),
        );
    let inset = 4.0;
    let mut area = spot(
        container(uncover_x(content))
            .padding(Padding { top: 0.0, right: 10.0 + inset, bottom: 0.0, left: 2.0 + inset })
            .center_y(Length::Fill),
    )
    .hover(if panel { colors.container_highest } else { colors.container_high })
    .radius(theme.sizes.bar_pill_radius - inset)
    .shrink(inset)
    .on_press(|button, _| (button == Button::Left).then_some(Message::Updates))
    .id(UPDATE_PILL);
    if panel {
        area = area.base(colors.container_highest);
    }
    capsule(theme, area, Padding::ZERO).into()
}

pub fn filled<'a>(
    content: impl Into<Element<'a, Message>>,
    color: Color,
    radius: f32,
) -> container::Container<'a, Message> {
    container(content).style(move |_| container::Style {
        background: Some(Background::Color(color)),
        border: Border { radius: radius.into(), ..Border::default() },
        ..container::Style::default()
    })
}
