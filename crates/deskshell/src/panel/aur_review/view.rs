//! The review card: the packages on the left, and the files of one of them on the right.

use deskshell_pacman::review::{Problem, Stand};
use deskshell_ui::theme::{dim, lift};
use deskshell_ui::{
    FULL_OUTPUT_FADE, Theme, card, clip_x, divider, icon, inner_radius, pill_button, pressable,
    scroll,
};
use iced::font::Weight;
use iced::widget::text::{LineHeight, Wrapping};
use iced::widget::{Column, Row, Space, column, container, row, text};
use iced::{Alignment, Background, Border, Color, Element, Font, Length, Padding};

use super::diff::Diff;
use super::fresh::Fresh;
use super::gate::Gate;
use super::texts::{FileText, Hue, ListRow, Need};
use super::{Action, AurReview, Fetched, Message, inputs_of};
use crate::aur::desk::Entry;
use crate::aur::step;
use crate::panel::clipboard::row::{Colors as RowColors, Row as PackageRow};
use crate::panel::updates::view_of;
use crate::panel::{self, Env};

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

/// Plex's line box is 1.3 em.
const PLEX: f32 = 1.3;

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
        let desk = inputs_of(env).desk;
        let content: Element<'a, Message> = if desk.is_empty() {
            container(
                row![
                    icon("check_circle")
                        .size(24.0)
                        .color(theme.colors.success),
                    line(
                        theme,
                        "No AUR updates wait for you",
                        14.0,
                        Weight::Normal,
                        theme.colors.text_secondary,
                    ),
                ]
                .spacing(GAP)
                .align_y(Alignment::Center),
            )
            .center_x(Length::Fill)
            .center_y(EMPTY)
            .into()
        } else {
            let shown = self
                .position(desk)
                .and_then(|at| Some((&desk.entries[at], self.list.get(at)?)));
            row![
                container(self.packages(env))
                    .width(LIST)
                    .padding(PAD),
                divider::vertical(theme),
                container(shown.map(|(entry, texts)| self.package(env, entry, texts)))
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
            self.token,
        )
        .waits(self.decision.is_some() && !self.due)
        .act(
            self.may_act()
                .then_some(Message::Act(self.token)),
        )
        .skip(Some(Message::Skip(self.showing)));
        panel::floating(Element::from(gate).map(panel::Message::AurReview))
    }

    fn packages<'a>(&'a self, env: &Env<'a>) -> Element<'a, Message> {
        let theme = env.theme;
        let desk = inputs_of(env).desk;
        let at = self.position(desk);
        let title = container(line(
            theme,
            "AUR updates",
            15.0,
            Weight::Semibold,
            theme.colors.text_primary,
        ))
        .padding([0, 10])
        .center_y(HEAD - GAP);
        let rows = Column::with_children(
            self.list
                .iter()
                .enumerate()
                .map(|(index, package)| package_row(theme, index, package, at == Some(index))),
        )
        .spacing(2);
        let current = at.map(|index| scroll::Current {
            index,
            top: index as f32 * (PACKAGE + 2.0),
            height: PACKAGE,
        });
        column![
            title,
            scroll(rows)
                .current(current)
                .width(Length::Fill)
                .height(Length::Fill),
            self.main(env),
        ]
        .spacing(GAP)
        .into()
    }

    /// The step after the review, or what runs now.
    fn main<'a>(&'a self, env: &Env<'a>) -> Element<'a, Message> {
        let theme = env.theme;
        let colors = &theme.colors;
        let run = view_of(env);
        let note = |content: &'a str| -> Element<'a, Message> {
            clip_x(
                container(line(
                    theme,
                    content,
                    12.0,
                    Weight::Normal,
                    colors.text_muted,
                ))
                .center_x(Length::Fill)
                .center_y(FOOT),
            )
            .into()
        };
        if run.active {
            return note(&run.hub_text);
        }
        let inputs = inputs_of(env);
        if let Some(text) = step::between(run, inputs.desk) {
            return note(text);
        }
        match step::next(inputs) {
            Some(step) => pill_button(theme, "", &self.button)
                .base(colors.accent)
                .ink(colors.accent_text)
                .height(FOOT)
                .width(LIST - 2.0 * PAD)
                .fade_out(FULL_OUTPUT_FADE)
                .on_press(Message::Run(step))
                .into(),
            None => note(step::idle(inputs.desk)),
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
        column![
            head(theme, texts, files),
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
        if action != Some(Action::TakeBack) {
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

fn package_row<'a>(
    theme: &'a Theme,
    index: usize,
    package: &'a ListRow,
    selected: bool,
) -> Element<'a, Message> {
    let colors = &theme.colors;
    let fade = if package.skipped { 0.6 } else { 1.0 };
    let (ink, _) = hue(theme, package.hue);
    let cut = |content| clip_x(container(content).width(Length::Fill));
    let texts = column![
        cut(line(
            theme,
            &package.base,
            14.0,
            Weight::Semibold,
            dim(colors.text_primary, fade),
        )),
        cut(line(
            theme,
            &package.change,
            12.0,
            Weight::Normal,
            dim(colors.text_secondary, fade),
        )),
        cut(line(
            theme,
            &package.label,
            12.0,
            Weight::Normal,
            dim(ink, fade)
        )),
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
        Message::Select(index),
        Message::Select(index),
    )
    .selected(selected)
    .into()
}

fn head<'a>(
    theme: &'a Theme,
    package: &'a ListRow,
    files: Option<&'a Fetched>,
) -> Element<'a, Message> {
    let colors = &theme.colors;
    let by = files.map_or("", |files| files.texts.by.as_str());
    let by_hand = files.is_some_and(|files| {
        let needs = &files.loaded.needs;
        files.binary().is_some() || !needs.aur_only.is_empty() || !needs.keys.is_empty()
    });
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
