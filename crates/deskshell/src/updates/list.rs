//! The pending packages with the version change highlighted, as the updates sheet's details.

use std::fmt::Write as _;
use std::time::{SystemTime, UNIX_EPOCH};

use deskshell_pacman::review::{Ready, Tool, shown};
use deskshell_system::Updates;
use deskshell_ui::fade_through::{self, inked};
use deskshell_ui::{Theme, clip_x, icon, scroll};
use iced::font::Weight;
use iced::widget::text::{LineHeight, Wrapping};
use iced::widget::{Column, Id, Space, container, row, text};
use iced::{Alignment, Background, Border, Color, Element, Length, Padding};

use crate::aur::desk;

pub const ROW: f32 = 32.0;
const HEADER_ROW: f32 = 26.0;
const VISIBLE_ROWS: f32 = 6.0;
const LIST_MARGIN: f32 = 6.0;
const NAME_WIDTH: f32 = 230.0;
const LINE: f32 = 1.3;

pub fn pkgver(version: &str) -> &str {
    match version.rfind('-') {
        Some(index) if index > 0 => &version[..index],
        _ => version,
    }
}

pub fn version_parts<'a>(old: &'a str, new: &'a str) -> (&'a str, &'a str, &'a str) {
    let same = pkgver(old) == pkgver(new);
    let (from, to) = if same { (old, new) } else { (pkgver(old), pkgver(new)) };
    let mut shared = 0;
    for (index, (a, b)) in from.bytes().zip(to.bytes()).enumerate() {
        if a != b {
            break;
        }
        if b".-:+_~".contains(&a) {
            shared = index + 1;
        }
    }
    (from, &to[..shared], &to[shared..])
}

pub fn ago(now: SystemTime, time: SystemTime, out: &mut String) {
    let ms = |at: SystemTime| {
        at.duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_millis() as i128)
    };
    let minutes = (ms(now) - ms(time)).div_euclid(60_000);
    if minutes < 1 {
        out.push_str("just now");
    } else if minutes < 60 {
        let _ = write!(out, "{minutes} min ago");
    } else {
        let _ = write!(out, "{} h ago", minutes / 60);
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Row {
    name: String,
    from: String,
    shared: String,
    rest: String,
    reboot: bool,
}

#[derive(Debug, Default)]
pub struct List {
    header: String,
    error: String,
    empty: &'static str,
    rows: Vec<Row>,
    /// So many of the first rows are build tools. Below the updates they would be out of sight.
    tools: usize,
}

fn write_row(name: &str, old: &str, new: &str, out: &mut Row) {
    out.name = shown(name);
    let (old, new) = (shown(old), shown(new));
    let (from, shared, rest) = version_parts(&old, &new);
    out.from.clear();
    let _ = write!(out.from, "{from} → ");
    shared.clone_into(&mut out.shared);
    rest.clone_into(&mut out.rest);
}

impl List {
    /// The AUR packages are not in it, because this run does not touch them.
    pub fn sync(&mut self, updates: &Updates, known: bool, tools: &[Tool], now: SystemTime) {
        let packages = if known { &updates.packages[..] } else { &[] };
        let (official, _) = deskshell_system::split_updates(packages);
        self.empty = if updates.checking {
            "Looking for pending packages…"
        } else if known {
            "No pending updates found."
        } else {
            "The pending packages are not known."
        };
        self.header.clear();
        if updates.checking {
            self.header
                .push_str("Checking for updates…");
        } else if known {
            let count = official.len();
            let _ = write!(
                self.header,
                "{count} package{} · checked ",
                if count == 1 { "" } else { "s" }
            );
            ago(
                now,
                updates.checked_at.unwrap_or(UNIX_EPOCH),
                &mut self.header,
            );
        } else {
            self.header
                .push_str("Updates not counted yet");
        }
        self.error.clear();
        // A check that counted has a list. Its warning is about the AUR, which is not in here.
        if let Some(error) = &updates.error
            && updates.answered != updates.counted
        {
            let _ = write!(self.error, "The last check failed: {error}");
        }
        self.tools = tools.len();
        self.rows
            .resize_with(tools.len() + official.len(), Row::default);
        let (first, rest) = self.rows.split_at_mut(tools.len());
        for (tool, out) in tools.iter().zip(first) {
            write_row(&tool.name, "", "", out);
            out.from.clear();
            out.rest = shown(&tool.version);
            out.reboot = false;
        }
        for (package, out) in official.into_iter().zip(rest) {
            write_row(&package.name, &package.old, &package.new, out);
            out.reboot = package.reboot;
        }
    }

    /// What a build left, as the install run takes it.
    pub fn sync_ready(&mut self, ready: Option<&Ready>) {
        self.empty = "The list of built packages cannot be read.";
        self.header.clear();
        self.error.clear();
        match ready {
            Some(ready) => {
                self.header
                    .push_str("Built from the files that you approved");
                self.rows
                    .resize_with(desk::packages(ready).count(), Row::default);
                for (package, out) in desk::packages(ready).zip(&mut self.rows) {
                    write_row(&package.name, &package.old, &package.version, out);
                    out.reboot = false;
                }
            }
            None => self.rows.clear(),
        }
        self.tools = 0;
    }

    pub fn header(&self) -> &str {
        &self.header
    }

    pub fn error(&self) -> &str {
        &self.error
    }

    pub fn highlights(&self) -> impl Iterator<Item = (&str, &str, &str)> {
        self.rows.iter().map(|row| {
            (
                row.from.as_str(),
                row.shared.as_str(),
                row.rest.as_str(),
            )
        })
    }

    pub fn content_height(&self) -> f32 {
        if self.rows.is_empty() {
            return ROW;
        }
        let headings = self.headings().iter().flatten().count();
        self.rows.len() as f32 * ROW + headings as f32 * HEADER_ROW
    }

    /// The rows with a heading above them. Without build tools the updates need none.
    fn headings(&self) -> [Option<(usize, &'static str)>; 2] {
        let updates = self.tools > 0 && self.rows.len() > self.tools;
        [
            (self.tools > 0).then_some((0, "Build tools for the AUR packages")),
            updates.then_some((self.tools, "System updates")),
        ]
    }

    fn rows<'a, M: 'a>(&'a self, theme: &'a Theme) -> Column<'a, M> {
        let mut rows = Column::with_capacity(self.rows.len() + 2);
        if self.rows.is_empty() {
            rows = rows.push(
                container(
                    text(self.empty)
                        .font(theme.font(Weight::Normal))
                        .size(12)
                        .style(inked(theme.colors.text_muted)),
                )
                .padding(Padding { left: 10.0, ..Padding::ZERO })
                .height(ROW)
                .center_y(ROW),
            );
        }
        let headings = self.headings();
        for (index, entry) in self.rows.iter().enumerate() {
            if let Some((_, title)) = headings
                .iter()
                .flatten()
                .find(|(first, _)| *first == index)
            {
                rows = rows.push(heading(theme, title));
            }
            rows = rows.push(package_row(theme, entry));
        }
        rows
    }

    /// The rows alone, as high as their place.
    pub fn tall<'a, M: 'a>(&'a self, theme: &'a Theme, id: Id) -> Element<'a, M> {
        scroll(self.rows(theme))
            .id(id)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    pub fn view<'a, M: 'a>(&'a self, theme: &'a Theme) -> Element<'a, M> {
        let colors = &theme.colors;
        let header = clip_x(
            container(
                text(self.header.as_str())
                    .font(theme.font(Weight::Normal))
                    .size(12)
                    .line_height(LineHeight::Relative(LINE))
                    .style(inked(colors.text_secondary))
                    .wrapping(Wrapping::None),
            )
            .width(Length::Fill)
            .center_y(28),
        );

        let height = self
            .content_height()
            .min(ROW * VISIBLE_ROWS);
        let background = colors.container;
        let list = container(
            scroll(self.rows(theme))
                .width(Length::Fill)
                .height(height),
        )
        .padding(LIST_MARGIN)
        .width(Length::Fill)
        .height(height + 2.0 * LIST_MARGIN)
        .style(move |_| container::Style {
            background: Some(Background::Color(fade_through::ink(background))),
            border: Border { radius: 16.0.into(), ..Border::default() },
            ..container::Style::default()
        });
        let error = (!self.error.is_empty()).then(|| {
            clip_x(
                container(
                    text(self.error.as_str())
                        .font(theme.font(Weight::Normal))
                        .size(12)
                        .line_height(LineHeight::Relative(LINE))
                        .style(inked(colors.warning))
                        .wrapping(Wrapping::None),
                )
                .width(Length::Fill),
            )
        });
        Column::with_capacity(3)
            .push(header)
            .push(error)
            .push(list)
            .spacing(8)
            .width(Length::Fill)
            .into()
    }
}

fn heading<'a, M: 'a>(theme: &Theme, title: &'static str) -> Element<'a, M> {
    let colors = &theme.colors;
    let line = colors.border_muted;
    row![
        Space::new().width(10),
        text(title)
            .font(theme.font(Weight::Semibold))
            .size(11)
            .style(inked(colors.text_muted)),
        Space::new().width(8),
        container(Space::new())
            .width(Length::Fill)
            .height(1)
            .style(move |_| container::Style {
                background: Some(Background::Color(fade_through::ink(line))),
                ..container::Style::default()
            }),
        Space::new().width(10),
    ]
    .align_y(Alignment::Center)
    .height(HEADER_ROW)
    .into()
}

fn package_row<'a, M: 'a>(theme: &'a Theme, entry: &'a Row) -> Element<'a, M> {
    let colors = &theme.colors;
    let name = clip_x(
        container(
            text(entry.name.as_str())
                .font(theme.font(Weight::Semibold))
                .size(13)
                .line_height(LineHeight::Relative(LINE))
                .style(inked(colors.text_primary))
                .wrapping(Wrapping::None),
        )
        .width(NAME_WIDTH),
    );
    // Three texts, not one rich text: cosmic-text shapes a word in one font, so a bold
    // span inside "6.17.9" would stay regular.
    let part = |content: &'a str, weight: Weight, color: Color| {
        text(content)
            .font(theme.font(weight))
            .size(12)
            .line_height(LineHeight::Relative(LINE))
            .style(inked(color))
            .wrapping(Wrapping::None)
    };
    let version = clip_x(
        container(row![
            part(&entry.from, Weight::Normal, colors.text_muted),
            part(
                &entry.shared,
                Weight::Normal,
                colors.text_secondary
            ),
            part(&entry.rest, Weight::Bold, colors.info),
        ])
        .width(Length::Fill),
    );
    let mut content = row![
        icon("package_2")
            .size(16.0)
            .color(colors.text_muted),
        name,
        version,
    ]
    .spacing(10)
    .align_y(Alignment::Center);
    if entry.reboot {
        content = content.push(reboot_chip(theme));
    }
    container(content)
        .padding(Padding { left: 10.0, right: 8.0, ..Padding::ZERO })
        .width(Length::Fill)
        .height(ROW)
        .center_y(ROW)
        .into()
}

fn reboot_chip<'a, M: 'a>(theme: &Theme) -> Element<'a, M> {
    let colors = &theme.colors;
    let ink: Color = colors.warning;
    let base = colors.warning_container;
    container(
        row![
            icon("restart_alt")
                .size(14.0)
                .color(ink),
            text("Reboot")
                .font(theme.font(Weight::Semibold))
                .size(11)
                .style(inked(ink)),
        ]
        .spacing(4)
        .align_y(Alignment::Center),
    )
    .padding(Padding { left: 7.0, right: 7.0, ..Padding::ZERO })
    .height(22)
    .center_y(22)
    .style(move |_| container::Style {
        background: Some(Background::Color(fade_through::ink(base))),
        border: Border { radius: 11.0.into(), ..Border::default() },
        ..container::Style::default()
    })
    .into()
}
