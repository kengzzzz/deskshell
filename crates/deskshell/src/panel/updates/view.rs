//! The layout of a run's progress.

use deskshell_system::install::{Kind, StepState};
use deskshell_ui::{Theme, clip_x, icon, pill_button};
use iced::font::Weight;
use iced::widget::text::{LineHeight, Span, Wrapping};
use iced::widget::{Row, Space, column, container, rich_text, row, text};
use iced::{Alignment, Background, Border, Color, Element, Length, padding};

use super::Message;
use super::progress::progress_bar;
use crate::updates::{STEP_CHIPS, View};

/// Plex's line box is 1.3 em.
const LINE: f32 = 1.3;
const TEXT_MARGIN: f32 = 16.0;
const SPACING: f32 = 14.0;
const STEP: f32 = 32.0;
const BUTTON: f32 = 40.0;
const BADGE: f32 = 44.0;
const PERCENT: f32 = 24.0;
const PERCENT_SIGN: f32 = PERCENT * 0.8;

pub fn run<'a>(theme: &'a Theme, view: &'a View) -> Element<'a, Message> {
    let icon = if view.auth_visible { "passkey" } else { "deployed_code" };
    let title = if view.auth_visible {
        "Waiting for authorization"
    } else if view.kind == Kind::AurBuild {
        "Building"
    } else {
        "Installing"
    };
    let percent = (!view.indeterminate).then_some(view.percent.as_str());
    column![
        header(theme, icon, title, &view.subtitle, percent),
        bar(theme, view.progress, view.indeterminate),
        // A build has no steps. Their place stays, so the bar does not move between the runs.
        if view.kind == Kind::AurBuild {
            Space::new().height(STEP).into()
        } else {
            steps(theme, view)
        },
        buttons(theme, view),
    ]
    .spacing(SPACING)
    .width(Length::Fill)
    .into()
}

/// The time between two runs, as high as a run.
pub fn gap<'a>(theme: &'a Theme, text: &'a str) -> Element<'a, Message> {
    column![
        header(theme, "deployed_code", text, "", None),
        bar(theme, 0.0, true),
        Space::new().height(STEP),
        Space::new().height(BUTTON),
    ]
    .spacing(SPACING)
    .width(Length::Fill)
    .into()
}

fn bar<'a>(theme: &Theme, progress: f32, indeterminate: bool) -> Element<'a, Message> {
    let colors = &theme.colors;
    progress_bar(
        progress,
        indeterminate,
        colors.container_highest,
        colors.accent,
    )
}

fn line<'a>(
    theme: &Theme,
    content: &'a str,
    size: f32,
    weight: Weight,
    color: Color,
) -> text::Text<'a> {
    text(content)
        .font(theme.font(weight))
        .size(size)
        .line_height(LineHeight::Relative(LINE))
        .color(color)
        .wrapping(Wrapping::None)
}

fn header<'a>(
    theme: &'a Theme,
    symbol: &'a str,
    title: &'a str,
    subtitle: &'a str,
    percent: Option<&'a str>,
) -> Element<'a, Message> {
    let colors = &theme.colors;
    let tint = colors.tint_container;
    let badge = container(
        icon(symbol)
            .size(22.0)
            .fill(true)
            .color(colors.tint),
    )
    .center(BADGE)
    .style(move |_| container::Style {
        background: Some(Background::Color(tint)),
        border: Border { radius: (BADGE / 2.0).into(), ..Border::default() },
        ..container::Style::default()
    });
    let texts = column![
        line(
            theme,
            title,
            16.0,
            Weight::Semibold,
            colors.text_primary
        ),
        clip_x(
            container(line(
                theme,
                subtitle,
                12.0,
                Weight::Normal,
                colors.text_muted
            ))
            .width(Length::Fill)
        ),
    ]
    .width(Length::Fill);
    let mut header = Row::with_capacity(3)
        .push(badge)
        .push(texts)
        .spacing(SPACING)
        .align_y(Alignment::Center)
        .height(BADGE);
    if let Some(percent) = percent {
        let spans: [Span<'a, (), iced::Font>; 2] = [
            Span::new(percent).color(colors.text_primary),
            Span::new("%")
                .size(PERCENT_SIGN)
                .color(colors.text_muted),
        ];
        header = header.push(
            container(
                rich_text(spans)
                    .font(theme.font(Weight::Semibold))
                    .size(PERCENT)
                    .line_height(LineHeight::Relative(LINE))
                    .wrapping(Wrapping::None),
            )
            .padding(padding::right(text_inset(theme))),
        );
    }
    header.into()
}

fn steps<'a>(theme: &'a Theme, view: &'a View) -> Element<'a, Message> {
    let colors = &theme.colors;
    Row::with_children(
        STEP_CHIPS
            .iter()
            .zip(view.steps)
            .map(|((_, label), state)| {
                let (base, ink, symbol) = match state {
                    StepState::Done => (colors.success_container, colors.success, "check"),
                    StepState::Active => (
                        colors.accent,
                        colors.accent_text,
                        "progress_activity",
                    ),
                    StepState::Todo => (
                        colors.container,
                        colors.text_muted,
                        "radio_button_unchecked",
                    ),
                };
                container(
                    row![
                        icon(symbol)
                            .size(15.0)
                            .fill(state != StepState::Todo)
                            .color(ink),
                        line(theme, label, 12.0, Weight::Semibold, ink),
                    ]
                    .spacing(4)
                    .align_y(Alignment::Center),
                )
                .center_x(Length::FillPortion(1))
                .center_y(STEP)
                .style(move |_| container::Style {
                    background: Some(Background::Color(base)),
                    border: Border { radius: 16.0.into(), ..Border::default() },
                    ..container::Style::default()
                })
                .into()
            }),
    )
    .spacing(6)
    .width(Length::Fill)
    .into()
}

fn buttons<'a>(theme: &'a Theme, view: &'a View) -> Row<'a, Message> {
    let colors = &theme.colors;
    let mut buttons = Row::with_capacity(3)
        .push(
            pill_button(theme, "article", "Log")
                .ink(colors.text_primary)
                .height(BUTTON)
                .on_press(Message::Log),
        )
        .spacing(8)
        .align_y(Alignment::Center)
        .height(BUTTON);
    if view.can_stop {
        buttons = buttons
            .push(Space::new().width(Length::Fill))
            .push(
                pill_button(theme, "stop", "Stop")
                    .base(colors.danger_container)
                    .ink(colors.danger)
                    .height(BUTTON)
                    .on_press(Message::Stop),
            );
    } else {
        buttons = buttons.push(clip_x(
            container(line(
                theme,
                "Can't stop while pacman runs",
                12.0,
                Weight::Normal,
                colors.text_muted,
            ))
            .align_right(Length::Fill),
        ));
    }
    buttons
}

fn text_inset(theme: &Theme) -> f32 {
    (TEXT_MARGIN - theme.sizes.panel_padding).max(0.0)
}
