//! The keybindings cheat sheet: Hyprland binds, folded, searched and split into columns.

#[cfg(test)]
pub(super) mod check;
mod view;

use std::fmt::Write as _;
use std::ops::Range;

use deskshell_core::keybindings::{
    self, CLIPBOARD, COLUMNS, Group, LAUNCHER, LINE, LINE_SPACING, OVERVIEW, POWER, Row, SHARE,
    Searchable, TABLE,
};
use deskshell_core::launcher::text::normalize;
use deskshell_hypr::{Bind, Client, Error};
use iced::Task;
use iced::widget::{Id, operation, scrollable};
use tracing::debug;

use super::{Env, clipboard, launcher, overview, power, share};

/// A panel's own keys: a description and its key chips per row.
pub type Keys = &'static [(&'static str, &'static [&'static str])];

/// Panels' own keys, which no Hyprland bind lists.
const OWN_KEYS: [(&str, Keys); 5] = [
    (LAUNCHER, launcher::KEYS),
    (CLIPBOARD, clipboard::KEYS),
    (OVERVIEW, overview::KEYS),
    (POWER, power::KEYS),
    (SHARE, share::KEYS),
];

pub const FLICK: f32 = 480.0;
const BODY: Id = Id::new("keybindings-body");

#[derive(Debug, Clone)]
pub enum Message {
    Input(String),
    Flick(i32),
    Scrolled,
    Viewport(f32),
    Binds(Option<Vec<Bind>>),
}

#[derive(Debug, Default)]
pub struct Keybindings {
    query: String,
    normalized: String,
    rows: Vec<Row>,
    searchable: Vec<Searchable>,
    ranks: Vec<Option<usize>>,
    groups: Vec<Group>,
    counts: Vec<String>,
    weights: Vec<usize>,
    columns: Vec<Range<usize>>,
    tallest: usize,
    viewport: Option<f32>,
}

impl Keybindings {
    pub fn open(&mut self, env: &Env<'_>) -> Task<Message> {
        self.query.clear();
        if self.rows.is_empty() {
            self.set_binds(&[]);
        } else if !self.normalized.is_empty() {
            self.regroup();
        }
        self.fetch(env)
    }

    pub fn fetch(&self, env: &Env<'_>) -> Task<Message> {
        match env.hypr {
            Some(client) => Task::perform(read(client.clone()), Message::Binds),
            None => Task::none(),
        }
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub fn groups(&self) -> &[Group] {
        &self.groups
    }

    pub fn columns(&self) -> &[Range<usize>] {
        &self.columns
    }

    pub fn tallest(&self) -> usize {
        self.tallest
    }

    pub fn update(&mut self, message: Message, _env: &Env<'_>) -> Task<Message> {
        match message {
            Message::Input(text) => {
                self.query = text;
                self.regroup();
                Task::none()
            }
            Message::Flick(direction) => operation::scroll_by(
                BODY,
                scrollable::AbsoluteOffset { x: 0.0, y: self.flick() * direction.signum() as f32 },
            )
            // iced applies a scroll operation without drawing it.
            .chain(Task::done(Message::Scrolled)),
            Message::Scrolled => Task::none(),
            Message::Viewport(height) => {
                self.viewport = Some(height);
                Task::none()
            }
            Message::Binds(Some(binds)) => {
                self.set_binds(&binds);
                Task::none()
            }
            Message::Binds(None) => Task::none(),
        }
    }

    fn flick(&self) -> f32 {
        let line = f32::from(LINE + LINE_SPACING);
        self.viewport.map_or(FLICK, |height| {
            FLICK
                .min(height - line)
                .max(line)
                .min(height)
        })
    }

    pub fn set_binds(&mut self, binds: &[Bind]) {
        let described: Vec<keybindings::Bind<'_>> = binds
            .iter()
            .filter(|bind| !bind.description.is_empty())
            .map(|bind| keybindings::Bind {
                description: &bind.description,
                modmask: bind.modmask,
                submap: &bind.submap,
                key: &bind.key,
            })
            .collect();
        self.rows = keybindings::fold(&described);
        self.searchable = self
            .rows
            .iter()
            .map(|row| Searchable::new(&TABLE, row))
            .collect();
        for (title, own) in OWN_KEYS {
            let Some(category) = TABLE.position(title) else {
                continue;
            };
            for (description, keys) in own {
                let row = Row {
                    description: (*description).to_owned(),
                    keys: keys
                        .iter()
                        .map(|key| (*key).to_owned())
                        .collect(),
                };
                self.searchable
                    .push(Searchable::in_category(&TABLE, &row, category));
                self.rows.push(row);
            }
        }
        self.normalized.clear();
        self.split();
        self.tallest = keybindings::tallest(&self.weights, &self.columns);
        self.normalized
            .push_str(&normalize(&self.query));
        if !self.normalized.is_empty() {
            self.split();
        }
        self.count();
    }

    fn regroup(&mut self) {
        self.normalized.clear();
        self.normalized
            .push_str(&normalize(&self.query));
        self.split();
        self.count();
    }

    fn count(&mut self) {
        self.counts
            .resize_with(self.groups.len(), String::new);
        for (count, group) in self.counts.iter_mut().zip(&self.groups) {
            count.clear();
            let _ = write!(count, "{}", group.rows.len());
        }
    }

    fn split(&mut self) {
        if self.ranks.is_empty() {
            self.ranks = TABLE.display_ranks();
        }
        keybindings::group(
            &self.searchable,
            &self.ranks,
            &self.normalized,
            &mut self.groups,
        );
        self.weights.clear();
        self.weights.extend(
            self.groups
                .iter()
                .map(keybindings::weight),
        );
        self.columns = keybindings::partition(&self.weights, COLUMNS);
    }
}

async fn read(client: Client) -> Option<Vec<Bind>> {
    let binds: Result<Vec<Bind>, Error> = client.json("binds").await;
    binds
        .map_err(|err| debug!(%err, "cannot read Hyprland binds"))
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_flick_never_skips_a_line() {
        let mut sheet = Keybindings::default();
        assert_eq!(
            sheet.flick(),
            FLICK,
            "before the body is measured"
        );
        sheet.viewport = Some(451.0);
        assert_eq!(sheet.flick(), 451.0 - 32.0);
        sheet.viewport = Some(1200.0);
        assert_eq!(sheet.flick(), FLICK);
        sheet.viewport = Some(40.0);
        assert_eq!(sheet.flick(), 32.0);
        sheet.viewport = Some(23.0);
        assert_eq!(sheet.flick(), 23.0, "never past the viewport");
    }
}
