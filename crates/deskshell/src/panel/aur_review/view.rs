//! The card of all updates: the system and the packages on the left. On the right are the files of a
//! package, the official updates or the run.

use deskshell_pacman::review::{Problem, Stand};
use deskshell_system::install::Kind;
use deskshell_ui::theme::{dim, lift};
use deskshell_ui::{
    FULL_OUTPUT_FADE, Theme, card, clip_x, divider, icon, inner_radius, pill_button, pressable,
    scroll,
};
use iced::font::Weight;
use iced::widget::text::{LineHeight, Wrapping};
use iced::widget::{Column, Row, Space, column, container, row, text};
use iced::{Alignment, Background, Border, Color, Element, Font, Length, Padding};

use super::cut::Cut;
use super::diff::Diff;
use super::fresh::Fresh;
use super::gate::Gate;
use super::texts::{FileText, Hue, ListRow, Need, System};
use super::{Action, AurReview, Fetched, Message, Side, inputs_of};
use crate::aur::Inputs;
use crate::aur::desk::Entry;
use crate::aur::step;
use crate::auth::inert::inert;
use crate::auth::{SheetKind, Surface};
use crate::bar::update::ring;
use crate::panel::clipboard::row::{Colors as RowColors, Row as PackageRow};
use crate::panel::launcher::focused_scale;
use crate::panel::updates::{self as progress, view_of};
use crate::panel::{self, Env};
use crate::updates::View;

const WIDTH: f32 = 1200.0;
const LIST: f32 = 280.0;
const PAD: f32 = 12.0;
const HEAD: f32 = 44.0;
const LABELS: f32 = 24.0;
/// Every package gets this much for its files and needs, so the diff below keeps its place.
const FACTS: f32 = 4.0 * LINE + 2.0 * FACTS_PAD;
const FACTS_PAD: f32 = 6.0;
const LINE: f32 = 22.0;
const DIFF_ROWS: f32 = 22.0;
const WELL_PAD: f32 = 8.0;
const FOOT: f32 = 40.0;
const GAP: f32 = 10.0;
const BODY: f32 =
    HEAD + LABELS + FACTS + DIFF_ROWS * super::ROW + 2.0 * WELL_PAD + FOOT + 4.0 * GAP + 2.0 * PAD;
const EMPTY: f32 = 120.0;
const PACKAGE: f32 = 70.0;
const BETWEEN: f32 = 2.0;
const HEADING: f32 = 26.0;
/// As wide as the form of the PIN sheet.
const RUN: f32 = 644.0;
const LOCKED: f32 = 0.45;

/// Plex's line box is 1.3 em.
pub(super) const PLEX: f32 = 1.3;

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
        .line_height(LineHeight::Relative(PLEX))
        .color(color)
        .wrapping(Wrapping::None)
}

fn hue(theme: &Theme, hue: Hue) -> (Color, Color) {
    let colors = &theme.colors;
    match hue {
        Hue::Calm => (colors.text_secondary, colors.container_high),
        Hue::Now => (colors.tint, colors.tint_container),
        Hue::Good => (colors.success, colors.success_container),
        Hue::Look => (colors.warning, colors.warning_container),
        Hue::Bad => (colors.danger, colors.danger_container),
    }
}

fn plate<'a>(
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

impl AurReview {
    pub fn view<'a>(&'a self, env: &Env<'a>) -> Element<'a, panel::Message> {
        let theme = env.theme;
        let inputs = inputs_of(env);
        let desk = inputs.desk;
        let run = view_of(env);
        let side = self.side(env, env.pin.is_some());
        let on_run = side == Side::Run;
        let asks = env.pin.is_some();
        let on_package = side == Side::Package;
        let content: Element<'a, Message> = if desk.is_empty() && self.system.is_none() && !on_run {
            container(nothing(theme, inputs))
                .center_x(Length::Fill)
                .center_y(EMPTY)
                .into()
        } else {
            let shown = self
                .position(desk)
                .and_then(|at| Some((&desk.entries[at], self.list.get(at)?)));
            let right = if on_run {
                Some(Fresh::new(run_key(env), run_view(env)).into())
            } else if on_package {
                shown.map(|(entry, texts)| self.package(env, entry, texts))
            } else {
                self.system
                    .as_ref()
                    .map(|(system, texts)| self.official(theme, *system, texts))
            };
            let list = container(self.packages(env, side))
                .width(LIST)
                .padding(PAD);
            row![
                Element::from(inert(list, asks)),
                divider::vertical(theme),
                container(right)
                    .width(Length::Fill)
                    .padding(PAD),
            ]
            .height(BODY)
            .into()
        };
        let gate = Gate::new(
            card(theme, content)
                .padding(0)
                .max_width(WIDTH),
            on_package.then_some(self.token),
        )
        .off(asks)
        .waits(self.decision.is_some() && !self.due && on_package)
        .act((self.may_act() && on_package).then_some(Message::Act(self.token)))
        .skip((self.may_skip() && on_package).then_some(Message::Skip(self.showing)))
        .enter(if step::now(run).is_some() {
            Some(Message::ShowRun)
        } else if step::between(run, desk).is_some() {
            None
        } else {
            step::next(inputs).map(Message::Run)
        });
        panel::floating(Element::from(gate).map(panel::Message::AurReview))
    }

    fn packages<'a>(&'a self, env: &Env<'a>, side: Side) -> Element<'a, Message> {
        let theme = env.theme;
        let desk = inputs_of(env).desk;
        let on_system = side == Side::System;
        let on_run = side == Side::Run;
        let at = self
            .position(desk)
            .filter(|_| !on_system);
        let fade = if env.pin.is_some() { LOCKED } else { 1.0 };
        let title = container(line(
            theme,
            "Updates",
            15.0,
            Weight::Semibold,
            theme.colors.text_primary,
        ))
        .padding([0, 10])
        .center_y(HEAD - GAP);
        let system = self
            .system
            .as_ref()
            .map(|(_, texts)| package_row(theme, texts, Message::ShowSystem, on_system, fade));
        let heading = (!self.list.is_empty()).then(|| {
            container(line(
                theme,
                "AUR",
                11.0,
                Weight::Semibold,
                dim(theme.colors.text_muted, fade),
            ))
            .padding([0, 12])
            .center_y(HEADING)
        });
        let top = if system.is_some() { PACKAGE + BETWEEN } else { 0.0 } + HEADING + BETWEEN;
        let rows = Column::with_capacity(self.list.len() + 2)
            .push(system)
            .push(heading)
            .extend(
                self.list
                    .iter()
                    .enumerate()
                    .map(|(index, package)| {
                        let selected = at == Some(index) && !on_run;
                        package_row(
                            theme,
                            package,
                            Message::Select(index),
                            selected,
                            fade,
                        )
                    }),
            )
            .spacing(BETWEEN);
        let current = if on_system {
            Some(scroll::Current { index: 0, top: 0.0, height: PACKAGE })
        } else {
            at.map(|index| scroll::Current {
                index: index + 1,
                top: top + index as f32 * (PACKAGE + BETWEEN),
                height: PACKAGE,
            })
        };
        column![
            title,
            scroll(rows)
                .current(current)
                .width(Length::Fill)
                .height(Length::Fill),
            self.main(env, on_run),
        ]
        .spacing(GAP)
        .into()
    }

    /// The step after the review, or what runs now. A press that is held while one takes the place
    /// of another starts nothing.
    fn main<'a>(&'a self, env: &Env<'a>, on_run: bool) -> Element<'a, Message> {
        let theme = env.theme;
        let colors = &theme.colors;
        let run = view_of(env);
        let inputs = inputs_of(env);
        let goes_on =
            if run.active { Some(run.hub_text.as_str()) } else { step::between(run, inputs.desk) };
        if let Some(text) = goes_on {
            return Fresh::new(0, run_row(theme, run, text, on_run)).into();
        }
        match step::next(inputs) {
            Some(step) => Fresh::new(
                1 + step as u64,
                start_button(theme, &self.button, Message::Run(step)),
            )
            .into(),
            None => clip_x(
                container(line(
                    theme,
                    step::idle(inputs.desk),
                    12.0,
                    Weight::Normal,
                    colors.text_muted,
                ))
                .center_x(Length::Fill)
                .center_y(FOOT),
            )
            .into(),
        }
    }

    fn package<'a>(
        &'a self,
        env: &Env<'a>,
        entry: &'a Entry,
        texts: &'a ListRow,
    ) -> Element<'a, Message> {
        let theme = env.theme;
        let again = (entry.stand() == Stand::Failed)
            .then(|| step::again_waits(entry, inputs_of(env).desk, view_of(env)));
        let fetched = self.packages.get(&entry.waiting.base);
        let files = fetched.and_then(|fetched| fetched.as_ref().ok());
        let by = files.map_or("", |files| files.texts.by.as_str());
        let by_hand = files.is_some_and(|files| {
            let needs = &files.loaded.needs;
            files.binary().is_some() || !needs.aur_only.is_empty() || !needs.keys.is_empty()
        });
        column![
            head(theme, texts, by, by_hand),
            labels(theme, files),
            Fresh::new(
                self.showing,
                column![facts(theme, files), self.well(theme, entry, fetched)].spacing(GAP),
            ),
            self.foot(theme, entry, files, again),
        ]
        .spacing(GAP)
        .into()
    }

    /// There is nothing to approve, so it has no button.
    fn official<'a>(
        &'a self,
        theme: &'a Theme,
        system: System,
        texts: &'a ListRow,
    ) -> Element<'a, Message> {
        let colors = &theme.colors;
        let done = matches!(system, System::Done(_));
        let list = if done {
            notice(
                theme,
                "check_circle",
                "The system is updated",
                "",
                None,
            )
        } else {
            self.official
                .tall(theme, self.official_rows.0.clone())
        };
        let ground = if done { colors.well } else { colors.container };
        let (foot, ink) = match self.official.error() {
            "" => (system.foot(), colors.text_muted),
            error => (error, colors.warning),
        };
        column![
            head(
                theme,
                texts,
                if done { "" } else { &self.checked },
                false
            ),
            plate(list, ground, inner_radius(theme, PAD))
                .padding(WELL_PAD)
                .width(Length::Fill)
                .height(Length::Fill),
            clip_x(
                container(line(theme, foot, 12.0, Weight::Normal, ink))
                    .padding([0, 4])
                    .width(Length::Fill)
                    .center_y(FOOT),
            ),
        ]
        .spacing(GAP)
        .into()
    }

    fn well<'a>(
        &'a self,
        theme: &'a Theme,
        entry: &'a Entry,
        fetched: Option<&'a Result<Fetched, Problem>>,
    ) -> Element<'a, Message> {
        let content = match fetched {
            None => notice(
                theme,
                "hourglass_top",
                "Fetching the files…",
                "",
                None,
            ),
            Some(Err(Problem::Unreachable(reason))) => notice(
                theme,
                "cloud_off",
                "The AUR cannot be reached",
                reason,
                Some(
                    pill_button(theme, "refresh", "Retry")
                        .height(FOOT)
                        .fade_out(FULL_OUTPUT_FADE)
                        .on_press(Message::Retry)
                        .into(),
                ),
            ),
            Some(Err(Problem::Refused(reason))) => notice(
                theme,
                "block",
                "These files cannot be reviewed here",
                reason,
                Some(page_button(theme)),
            ),
            Some(Err(Problem::NotPublished)) => notice(
                theme,
                "schedule",
                "The AUR has not published the files yet",
                "The next update check tries again.",
                None,
            ),
            Some(Err(Problem::Done)) => notice(
                theme,
                "check_circle",
                "It is up to date",
                "",
                None,
            ),
            Some(Ok(files)) if files.loaded.changes.is_empty() => match entry.stand() {
                Stand::Failed => notice(
                    theme,
                    "error",
                    "The build failed",
                    entry.error.as_deref().unwrap_or(""),
                    None,
                ),
                Stand::Ready => notice(
                    theme,
                    "inventory_2",
                    "Built from the files that you approved",
                    "",
                    None,
                ),
                Stand::Approved | Stand::ToReview => notice(
                    theme,
                    "check_circle",
                    "You approved these files",
                    "",
                    None,
                ),
            },
            Some(Ok(files)) => scroll(Diff::new(
                theme,
                &files.loaded.changes,
                &files.document,
                self.showing,
            ))
            .id(self.diff.0.clone())
            .width(Length::Fill)
            .height(Length::Fill)
            .into(),
        };
        plate(
            content,
            theme.colors.well,
            inner_radius(theme, PAD),
        )
        .padding(WELL_PAD)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

    /// `again` is for a failed package, with the reason why it cannot be built again now.
    fn foot<'a>(
        &'a self,
        theme: &'a Theme,
        entry: &'a Entry,
        files: Option<&'a Fetched>,
        again: Option<Option<&'static str>>,
    ) -> Element<'a, Message> {
        let colors = &theme.colors;
        let action = self
            .decision
            .as_ref()
            .map(|decision| decision.action);
        let (reason, ink) = self
            .reason(theme, entry, files, action)
            .or_else(|| Some((again??.into(), colors.text_muted)))
            .unwrap_or(("".into(), colors.text_muted));
        let mut buttons = Row::with_capacity(5)
            .spacing(8)
            .align_y(Alignment::Center);
        buttons = buttons.push(clip_x(
            container(
                text(reason)
                    .font(theme.font(Weight::Normal))
                    .size(12)
                    .line_height(LineHeight::Relative(PLEX))
                    .color(ink)
                    .wrapping(Wrapping::None),
            )
            .padding([0, 4])
            .width(Length::Fill),
        ));
        if let Some(waits) = again {
            buttons = buttons
                .push(
                    pill_button(theme, "article", "Open log")
                        .height(FOOT)
                        .fade_out(FULL_OUTPUT_FADE)
                        .on_press(Message::OpenLog),
                )
                .push(
                    pill_button(theme, "refresh", "Build again")
                        .height(FOOT)
                        .fade_out(FULL_OUTPUT_FADE)
                        .on_press_maybe(
                            waits
                                .is_none()
                                .then_some(Message::BuildAgain),
                        ),
                );
        }
        if self.may_skip() {
            buttons = buttons.push(key_button(
                theme,
                "Skip",
                "S",
                (colors.container_high, colors.text_primary),
                90.0,
                Some(Message::Skip(self.showing)),
            ));
        }
        let act = self
            .may_act()
            .then_some(Message::Act(self.token));
        buttons = buttons.push(match action {
            Some(Action::TakeBack) => key_button(
                theme,
                "Take back",
                "A",
                (colors.container_high, colors.text_primary),
                130.0,
                act,
            ),
            _ => key_button(
                theme,
                "Approve",
                "A",
                (colors.accent, colors.accent_text),
                130.0,
                act,
            ),
        });
        buttons.height(FOOT).into()
    }

    fn reason<'a>(
        &'a self,
        theme: &Theme,
        entry: &Entry,
        files: Option<&'a Fetched>,
        action: Option<Action>,
    ) -> Option<(std::borrow::Cow<'a, str>, Color)> {
        let colors = &theme.colors;
        if let Some(error) = &self.error {
            return Some((
                format!("Not saved: {error}").into(),
                colors.danger,
            ));
        }
        if let (Some(files), Some(Action::Approve)) = (files, action) {
            if let Some(name) = files.binary() {
                return Some((
                    format!("{name} is no text, so this package stays by hand").into(),
                    colors.warning,
                ));
            }
            let left = files
                .seen
                .iter()
                .filter(|seen| !**seen)
                .count();
            if left > 0 {
                let reason = if left == 1 {
                    "Scroll to the end of the file to approve".into()
                } else {
                    format!("Scroll to the end of {left} files to approve").into()
                };
                return Some((reason, colors.text_muted));
            }
        }
        let blocks = match action {
            Some(Action::TakeBack) => entry.needs.blocks(),
            _ => files.is_some_and(|files| files.loaded.needs.blocks()),
        };
        blocks.then(|| {
            (
                "It is not built while something is missing".into(),
                colors.warning,
            )
        })
    }
}

/// What goes on, and a press on it shows more.
fn run_row<'a>(
    theme: &'a Theme,
    run: &'a View,
    text: &'a str,
    selected: bool,
) -> Element<'a, Message> {
    let colors = &theme.colors;
    let (rest, ink) = if selected {
        (colors.accent_container, colors.text_primary)
    } else {
        (colors.container, colors.text_secondary)
    };
    let spins = run.indeterminate || !run.active;
    pressable(
        row![
            ring(
                run.progress,
                spins,
                true,
                false,
                colors.container_highest,
                colors.accent,
            ),
            Cut::new(text, theme.font(Weight::Normal), 12.0, ink),
        ]
        .spacing(8)
        .height(Length::Fill)
        .align_y(Alignment::Center),
    )
    .padding(Padding { left: 8.0, right: 14.0, ..Padding::ZERO })
    .width(Length::Fill)
    .height(FOOT)
    .fill(rest, colors.container_high)
    .radius(FOOT / 2.0)
    .fade_out(FULL_OUTPUT_FADE)
    .on_press_maybe(
        step::now(run)
            .is_some()
            .then_some(Message::ShowRun),
    )
    .into()
}

fn start_button<'a>(theme: &'a Theme, label: &'a str, message: Message) -> Element<'a, Message> {
    let colors = &theme.colors;
    let ink = colors.accent_text;
    let key = plate(
        icon("keyboard_return")
            .size(14.0)
            .color(ink),
        dim(ink, 0.14),
        6.0,
    )
    .center_x(20)
    .center_y(20);
    pressable(
        container(
            row![line(theme, label, 13.0, Weight::Semibold, ink), key]
                .spacing(8)
                .align_y(Alignment::Center),
        )
        .center(Length::Fill),
    )
    .width(Length::Fill)
    .height(FOOT)
    .fill(colors.accent, lift(colors.accent))
    .radius(FOOT / 2.0)
    .fade_out(FULL_OUTPUT_FADE)
    .on_press(message)
    .into()
}

/// The same while nothing takes the place of a button on it.
fn run_key(env: &Env<'_>) -> u64 {
    2 * view_of(env).kind as u64 + u64::from(env.pin.is_some())
}

/// The PIN and touch step of the run, or its progress, under the steps that it leads through.
fn run_view<'a>(env: &Env<'a>) -> Element<'a, Message> {
    let theme = env.theme;
    let run = view_of(env);
    let content: Element<'a, Message> = if let Some(auth) = env.pin {
        let width = Surface::Sheet(SheetKind::Updates).width() as f32;
        container(
            auth.updates_step(theme, focused_scale(env).unwrap_or(1.0))
                .map(Message::Pin),
        )
        .width(width)
        .height(Length::Fill)
        .into()
    } else {
        let progress = match step::between(run, inputs_of(env).desk) {
            Some(text) if !run.active => progress::gap(theme, text),
            _ => progress::run(theme, run),
        };
        container(progress.map(Message::Progress))
            .width(RUN)
            .into()
    };
    column![
        way(env),
        container(content)
            .center(Length::Fill)
            // In the middle of the card and not of the place below the steps.
            .padding(Padding { bottom: HEAD + GAP, ..Padding::ZERO }),
    ]
    .spacing(GAP)
    .into()
}

fn way<'a>(env: &Env<'a>) -> Element<'a, Message> {
    let theme = env.theme;
    let colors = &theme.colors;
    let steps = &inputs_of(env).way.steps;
    let now = step::now(view_of(env));
    let at = steps
        .iter()
        .position(|(kind, _)| Some(*kind) == now);
    let mut chips = Row::with_capacity(2 * steps.len())
        .spacing(8)
        .align_y(Alignment::Center);
    for (index, (kind, label)) in steps.iter().enumerate() {
        let done = at.is_some_and(|at| index < at);
        let (ink, ground) = if done {
            (colors.success, colors.success_container)
        } else if at == Some(index) {
            (colors.accent_text, colors.accent)
        } else {
            (colors.text_muted, colors.container_high)
        };
        let symbol =
            if done { Some("check") } else { (*kind != Kind::AurBuild).then_some("passkey") };
        if index > 0 {
            chips = chips.push(
                plate(Space::new(), colors.border, 1.0)
                    .width(16)
                    .height(2),
            );
        }
        chips = chips.push(
            plate(
                Row::with_capacity(2)
                    .push(symbol.map(|symbol| icon(symbol).size(16.0).color(ink)))
                    .push(line(theme, label, 12.0, Weight::Semibold, ink))
                    .spacing(6)
                    .align_y(Alignment::Center),
                ground,
                14.0,
            )
            .padding([0, 12])
            .center_y(28),
        );
    }
    container(chips)
        .center_x(Length::Fill)
        .center_y(HEAD)
        .into()
}

fn package_row<'a>(
    theme: &'a Theme,
    package: &'a ListRow,
    message: Message,
    selected: bool,
    fade: f32,
) -> Element<'a, Message> {
    let colors = &theme.colors;
    let fade = if package.skipped { 0.6 * fade } else { fade };
    let (ink, _) = hue(theme, package.hue);
    let cut =
        |content, size, weight, ink| Cut::new(content, theme.font(weight), size, dim(ink, fade));
    let texts = column![
        cut(
            &package.base,
            14.0,
            Weight::Semibold,
            colors.text_primary
        ),
        cut(
            &package.change,
            12.0,
            Weight::Normal,
            colors.text_secondary
        ),
        cut(&package.label, 12.0, Weight::Normal, ink),
    ]
    .width(Length::Fill);
    let content = row![
        icon(package.symbol)
            .size(20.0)
            .color(dim(ink, fade)),
        texts,
    ]
    .spacing(GAP)
    .align_y(Alignment::Center);
    PackageRow::new(
        container(content)
            .padding([0, 12])
            .center_y(Length::Fill),
        PACKAGE,
        inner_radius(theme, PAD),
        RowColors { selected: colors.accent_container, hovered: colors.container },
        message.clone(),
        message,
    )
    .selected(selected)
    .into()
}

fn head<'a>(
    theme: &'a Theme,
    package: &'a ListRow,
    by: &'a str,
    by_hand: bool,
) -> Element<'a, Message> {
    let colors = &theme.colors;
    let texts = column![
        row![
            line(
                theme,
                &package.base,
                18.0,
                Weight::Semibold,
                colors.text_primary
            ),
            line(
                theme,
                &package.change,
                13.0,
                Weight::Normal,
                colors.info
            ),
        ]
        .spacing(GAP)
        .align_y(Alignment::End),
        line(theme, by, 12.0, Weight::Normal, colors.text_muted),
    ]
    .width(Length::Fill);
    row![clip_x(container(texts).width(Length::Fill)), by_hand.then(|| page_button(theme))]
        .spacing(GAP)
        .height(HEAD)
        .align_y(Alignment::Center)
        .into()
}

fn labels<'a>(theme: &'a Theme, files: Option<&'a Fetched>) -> Element<'a, Message> {
    let labels = files.map_or(&[][..], |files| &files.texts.labels);
    let pills = labels.iter().map(|(label, tone)| {
        let (ink, ground) = hue(theme, *tone);
        plate(
            line(theme, label, 12.0, Weight::Semibold, ink),
            ground,
            LABELS / 2.0,
        )
        .padding([0, 10])
        .center_y(LABELS)
        .into()
    });
    clip_x(
        container(Row::with_children(pills).spacing(6))
            .width(Length::Fill)
            .height(LABELS),
    )
    .into()
}

/// The changed files, and beside them what the package needs first.
fn facts<'a>(theme: &'a Theme, files: Option<&'a Fetched>) -> Element<'a, Message> {
    let shown = |files: &&Fetched| !(files.texts.files.is_empty() && files.texts.needs.is_empty());
    let Some(files) = files.filter(shown) else {
        return Space::new().height(FACTS).into();
    };
    let ground = theme.colors.container;
    let radius = inner_radius(theme, PAD);
    let area = |rows: Column<'a, Message>, share| {
        plate(
            scroll(rows)
                .width(Length::Fill)
                .height(Length::Fill),
            ground,
            radius,
        )
        .padding(FACTS_PAD)
        .width(Length::FillPortion(share))
        .height(FACTS)
    };
    let names = Column::with_children(
        files
            .texts
            .files
            .iter()
            .zip(&files.seen)
            .enumerate()
            .map(|(index, (file, seen))| file_row(theme, index, file, *seen)),
    );
    let needs = (!files.texts.needs.is_empty()).then(|| {
        let rows = files
            .texts
            .needs
            .iter()
            .map(|need| need_row(theme, need));
        area(Column::with_children(rows), 3)
    });
    row![area(names, 2), needs]
        .spacing(GAP)
        .into()
}

fn file_row<'a>(
    theme: &'a Theme,
    index: usize,
    file: &'a FileText,
    seen: bool,
) -> Element<'a, Message> {
    let colors = &theme.colors;
    let mono = |content: &'a str, ink| {
        text(content)
            .font(Font::with_name(theme.fonts.mono))
            .size(12)
            .color(ink)
            .wrapping(Wrapping::None)
    };
    let (symbol, ink) =
        if seen { ("check", colors.success) } else { ("arrow_downward", colors.text_muted) };
    pressable(
        row![
            icon(symbol).size(14.0).color(ink),
            clip_x(container(mono(&file.name, colors.text_primary)).width(Length::Fill)),
            mono(&file.added, colors.success),
            mono(&file.removed, colors.danger),
        ]
        .spacing(8)
        .height(Length::Fill)
        .align_y(Alignment::Center),
    )
    .padding(Padding { left: 6.0, right: 8.0, ..Padding::ZERO })
    .width(Length::Fill)
    .height(LINE)
    .fill(Color::TRANSPARENT, colors.container_high)
    .radius(LINE / 2.0)
    .fade_out(FULL_OUTPUT_FADE)
    .on_press(Message::Jump(index))
    .into()
}

fn need_row<'a>(theme: &'a Theme, need: &'a Need) -> Element<'a, Message> {
    let colors = &theme.colors;
    let copy = need.key.map(|key| {
        pill_button(theme, "", "Copy command")
            .height(LINE)
            .fade_out(FULL_OUTPUT_FADE)
            .on_press(Message::CopyKey(key))
    });
    let symbol = icon(need.symbol)
        .size(14.0)
        .color(colors.text_secondary);
    row![
        container(symbol).center_y(LINE),
        container(
            line(
                theme,
                &need.text,
                12.0,
                Weight::Normal,
                colors.text_primary
            )
            .wrapping(Wrapping::WordOrGlyph)
        )
        .padding([(LINE - 12.0 * PLEX) / 2.0, 0.0])
        .width(Length::Fill),
        copy,
    ]
    .spacing(8)
    .padding([0, 6])
    .into()
}

fn page_button(theme: &Theme) -> Element<'_, Message> {
    pill_button(theme, "open_in_new", "Open the AUR page")
        .height(36.0)
        .fade_out(FULL_OUTPUT_FADE)
        .on_press(Message::OpenPage)
        .into()
}

/// In place of the list. Only a good check can say that no updates wait.
fn nothing<'a>(theme: &'a Theme, inputs: Inputs<'a>) -> Element<'a, Message> {
    let colors = &theme.colors;
    let check = inputs.system;
    let error = check
        .error
        .as_deref()
        .filter(|_| !check.checking);
    let (symbol, color, title) = if error.is_some() {
        (
            "warning",
            colors.warning,
            "The last check had a problem",
        )
    } else if check.checking || inputs.official.is_none() {
        (
            "sync",
            colors.text_secondary,
            "Checking for updates…",
        )
    } else {
        (
            "check_circle",
            colors.success,
            "No updates wait for you",
        )
    };
    let reason = error.map(|error| {
        line(
            theme,
            error,
            12.0,
            Weight::Normal,
            colors.text_muted,
        )
    });
    row![
        icon(symbol).size(24.0).color(color),
        column![
            line(
                theme,
                title,
                14.0,
                Weight::Normal,
                colors.text_secondary
            ),
            reason,
        ],
    ]
    .spacing(GAP)
    .align_y(Alignment::Center)
    .into()
}

fn notice<'a>(
    theme: &'a Theme,
    symbol: &'a str,
    title: &'a str,
    reason: &'a str,
    button: Option<Element<'a, Message>>,
) -> Element<'a, Message> {
    let colors = &theme.colors;
    let reason = (!reason.is_empty()).then(|| {
        text(reason)
            .font(theme.font(Weight::Normal))
            .size(12)
            .color(colors.text_muted)
            .align_x(Alignment::Center)
            .wrapping(Wrapping::WordOrGlyph)
    });
    container(
        column![
            icon(symbol)
                .size(40.0)
                .color(colors.text_muted),
            line(
                theme,
                title,
                14.0,
                Weight::Normal,
                colors.text_secondary
            ),
            reason,
            button,
        ]
        .spacing(GAP)
        .max_width(560)
        .align_x(Alignment::Center),
    )
    .center(Length::Fill)
    .into()
}

/// A button that shows its key.
fn key_button<'a>(
    theme: &'a Theme,
    label: &'a str,
    key: &'a str,
    (base, ink): (Color, Color),
    width: f32,
    on_press: Option<Message>,
) -> Element<'a, Message> {
    const DISABLED: f32 = 0.45;
    let fade = if on_press.is_some() { 1.0 } else { DISABLED };
    let (rest, ink) = (dim(base, fade), dim(ink, fade));
    let chip = plate(
        line(theme, key, 11.0, Weight::Bold, ink),
        dim(ink, 0.14),
        6.0,
    )
    .center_x(20)
    .center_y(20);
    pressable(
        container(
            row![line(theme, label, 14.0, Weight::Semibold, ink), chip]
                .spacing(8)
                .align_y(Alignment::Center),
        )
        .center(Length::Fill),
    )
    .width(width)
    .height(FOOT)
    .fill(rest, lift(base))
    .radius(FOOT / 2.0)
    .fade_out(FULL_OUTPUT_FADE)
    .on_press_maybe(on_press)
    .into()
}
