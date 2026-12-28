//! The Hub notification column: the history grouped by app, with stacked and expanded cards.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use deskshell_apps::{IconTheme, Index, Snapshot};
use deskshell_notify::{Command, Entry, Image, group_by_app, relative_time};
use deskshell_ui::anim::clock;
use deskshell_ui::image::{self as ui_image, Cache};
use deskshell_ui::theme::lift;
use deskshell_ui::{Leaving, Picture, Theme, icon, presence_column, pressable, scroll, uncover_y};
use iced::font::Weight;
use iced::widget::image::Handle;
use iced::widget::{Row, Space, column, container, image, mouse_area, row, stack};
use iced::{Alignment, Color, ContentFit, Element, Length, Padding, Task};
use jiff::ZonedDateTime;
use jiff::tz::TimeZone;
use tracing::debug;

use super::Effect;
use super::widgets::{self, Round, card, label, module_radius, nested_radius, round_button, slot};
use crate::bar::hold;
use crate::notification::{self, Body, Content, Outcome, REACH, Settings, pixels};
use crate::panel::Effect as PanelEffect;

pub const WIDTH: f32 = 480.0;
const PADDING: f32 = 16.0;
const CARD: f32 = WIDTH - 2.0 * PADDING;
const CONTENT: f32 = CARD - 14.0 - 10.0;
const BADGE: f32 = 40.0;
pub const COLLAPSED_ENTRY: f32 = CONTENT - BADGE - 12.0;
pub const EXPANDED_ENTRY: f32 = CONTENT - 12.0 - 8.0;
const SIDE: f32 = 28.0 + 8.0;
const THUMBNAIL: f32 = 64.0 + 8.0;
const LABEL_MAX: f32 = 140.0;
const COLLAPSED_LINES: u16 = 3;
pub const BADGE_PX: u32 = 80;
pub const IMAGE_PX: u32 = 128;
const IMAGE_BUDGET: usize = 8 << 20;
const SCROLL: &str = "hub-notifications";
/// The keys of the entries start at 1.
const HEADER: u64 = 0;

#[derive(Debug, Clone)]
pub enum Message {
    Entry(u64, notification::Message),
    /// The key of a closed group or of an entry in an open one.
    Hover(u64, bool),
    ToggleGroup(u64),
    DismissGroup(u64),
    ToggleDnd,
    Clear,
}

#[derive(Debug, Clone)]
pub struct Loaded {
    kind: Kind,
    source: String,
    path: Option<Arc<Path>>,
    image: Option<Result<ui_image::Image, ui_image::Error>>,
    generation: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Badge,
    Image,
}

impl Kind {
    fn size(self) -> u32 {
        match self {
            Self::Badge => BADGE_PX,
            Self::Image => IMAGE_PX,
        }
    }
}

#[derive(Debug, Clone)]
enum Asset {
    Pending,
    Missing,
    Found(Arc<Path>),
}

#[derive(Debug)]
struct Prepared {
    key: u64,
    entry: Arc<Entry>,
    body: Body,
    pixels: Option<Handle>,
    image: Option<String>,
    state: notification::State,
    time: String,
    label: String,
    measured: Option<(f32, String)>,
    truncated: bool,
    flat: bool,
    dismissal: Dismissal,
}

/// The service takes the entries of a dismissed group out one by one. They leave together, with
/// the first of them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Dismissal {
    #[default]
    None,
    Asked,
    Hidden,
}

impl Prepared {
    fn new(key: u64, entry: &Arc<Entry>) -> Self {
        let mut prepared = Self {
            key,
            entry: Arc::clone(entry),
            body: Body::default(),
            pixels: None,
            image: None,
            state: notification::State::default(),
            time: String::new(),
            label: String::new(),
            measured: None,
            truncated: false,
            flat: false,
            dismissal: Dismissal::None,
        };
        prepared.prepare();
        prepared
    }

    fn prepare(&mut self) {
        let entry = &self.entry;
        self.body = Body::parse(&entry.body);
        self.pixels = None;
        self.image = None;
        self.measured = None;
        match &entry.image {
            Some(Image::Pixels(raw)) => match pixels::handle(raw, IMAGE_PX) {
                Ok(handle) => self.pixels = Some(handle),
                Err(err) => debug!(%err, uid = entry.uid, "notification image rejected"),
            },
            Some(Image::Path(text)) => self.image = Some(text.clone()),
            None => {}
        }
    }
}

#[derive(Debug)]
struct Group {
    key: u64,
    name: String,
    icon: String,
    critical: bool,
    /// By key, as in the rows.
    entries: Vec<u64>,
    expanded: bool,
    rows: Vec<Line>,
    leaving: Leaving<u64, Line>,
}

/// A row of a group's card: its header, or an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Line {
    slot: u64,
    entry: Option<u64>,
}

impl Group {
    fn new(key: u64, name: &str) -> Self {
        Self {
            key,
            name: name.to_owned(),
            icon: String::new(),
            critical: false,
            entries: Vec::new(),
            expanded: false,
            rows: Vec::new(),
            leaving: Leaving::new(),
        }
    }

    fn multiple(&self) -> bool {
        self.entries.len() > 1
    }

    fn face(&self) -> Option<u64> {
        self.entries.first().copied()
    }

    /// Lines the rows up with the entries. An entry keeps its slot, and a new face takes the
    /// slot of the old one, so it swaps in place.
    fn arrange(&mut self, expanded: bool, next_key: &mut u64, now: Instant, hold: Duration) {
        let was_expanded = std::mem::replace(&mut self.expanded, expanded);
        let old = std::mem::take(&mut self.rows);
        let shown = if expanded { self.entries.len() } else { 1 };
        if expanded {
            self.leaving.take(&HEADER);
            self.rows
                .push(Line { slot: HEADER, entry: None });
        }
        for &entry in self.entries.iter().take(shown) {
            let entry = Some(entry);
            let held = old
                .iter()
                .find(|line| line.entry == entry)
                .or_else(|| {
                    old.first()
                        .filter(|_| !was_expanded && !expanded)
                })
                .or_else(|| {
                    self.leaving
                        .merge(&[], |line| &line.slot)
                        .map(|(line, _)| line)
                        .find(|line| line.entry == entry)
                })
                .map(|line| line.slot);
            let slot = held.unwrap_or_else(|| {
                *next_key += 1;
                *next_key
            });
            self.leaving.take(&slot);
            self.rows.push(Line { slot, entry });
        }
        let mut front = None;
        for line in old {
            if !self
                .rows
                .iter()
                .any(|row| row.slot == line.slot)
            {
                self.leaving
                    .push(line.slot, line, front.as_ref(), now, hold);
            }
            front = Some(line.slot);
        }
    }

    fn draws(&self, entry: u64) -> bool {
        self.leaving
            .merge(&self.rows, |line| &line.slot)
            .any(|(line, _)| line.entry == Some(entry))
    }
}

#[derive(Debug)]
pub struct Notifications {
    entries: Vec<Prepared>,
    groups: Vec<Group>,
    leaving: Leaving<u64, Group>,
    /// Removed entries that a leaving group or row still draws.
    gone: Vec<Prepared>,
    group_keys: HashMap<String, u64>,
    next_key: u64,
    hovered: Option<u64>,
    expanded_groups: HashSet<String>,
    expanded_entries: HashSet<String>,
    count: String,
    now: i64,
    zone: TimeZone,
    index: Arc<Index>,
    icon_theme: Option<Arc<IconTheme>>,
    generation: u64,
    icons: HashMap<String, Asset>,
    images: HashMap<String, Asset>,
    decoded: Cache,
}

impl Default for Notifications {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            groups: Vec::new(),
            leaving: Leaving::new(),
            gone: Vec::new(),
            group_keys: HashMap::new(),
            next_key: 0,
            hovered: None,
            expanded_groups: HashSet::new(),
            expanded_entries: HashSet::new(),
            count: String::new(),
            now: 0,
            zone: TimeZone::UTC,
            index: Arc::default(),
            icon_theme: None,
            generation: 0,
            icons: HashMap::new(),
            images: HashMap::new(),
            decoded: Cache::new(IMAGE_BUDGET),
        }
    }
}

impl Notifications {
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn groups(&self) -> impl Iterator<Item = (&str, usize)> {
        self.groups
            .iter()
            .map(|group| (group.name.as_str(), group.entries.len()))
    }

    pub fn label(&self, uid: &str) -> Option<&str> {
        self.find_uid(uid)
            .map(|prepared| prepared.label.as_str())
    }

    pub fn truncated(&self, uid: &str) -> Option<bool> {
        self.find_uid(uid)
            .map(|prepared| prepared.truncated)
    }

    pub fn entry_key(&self, uid: &str) -> Option<u64> {
        self.find_uid(uid)
            .map(|prepared| prepared.key)
    }

    pub fn group_key(&self, name: &str) -> Option<u64> {
        self.groups
            .iter()
            .find(|group| group.name == name)
            .map(|group| group.key)
    }

    pub fn group_expanded(&self, name: &str) -> bool {
        self.groups
            .iter()
            .find(|group| group.name == name)
            .is_some_and(|group| group.expanded)
    }

    pub fn entry_expanded(&self, uid: &str) -> bool {
        self.expanded_entries.contains(uid)
    }

    fn find_uid(&self, uid: &str) -> Option<&Prepared> {
        self.entries
            .iter()
            .find(|prepared| prepared.entry.uid == uid)
    }

    fn drawn(&self, key: u64) -> Option<&Prepared> {
        self.entries
            .iter()
            .chain(&self.gone)
            .find(|prepared| prepared.key == key)
    }

    pub fn next_deadline(&self) -> Option<Instant> {
        self.groups
            .iter()
            .filter_map(|group| group.leaving.next_deadline())
            .chain(self.leaving.next_deadline())
            .min()
    }

    /// Drops what has left by now and says whether that was anything.
    pub fn expire(&mut self, now: Instant) -> bool {
        let mut any = self.leaving.expire(now);
        for group in &mut self.groups {
            any |= group.leaving.expire(now);
        }
        if any {
            self.forget_gone();
        }
        any
    }

    /// Ends every exit and says whether one ran.
    pub fn end_exits(&mut self) -> bool {
        let any = self.next_deadline().is_some();
        self.leaving.clear();
        for group in &mut self.groups {
            group.leaving.clear();
        }
        self.gone.clear();
        any
    }

    fn forget_gone(&mut self) {
        let Self { groups, leaving, gone, .. } = self;
        gone.retain(|prepared| {
            leaving
                .merge(groups, |group| &group.key)
                .any(|(group, _)| group.draws(prepared.key))
        });
    }

    pub fn sync<M: Send + 'static>(
        &mut self,
        history: &[Arc<Entry>],
        theme: &Theme,
        apps: &Snapshot,
        now: &ZonedDateTime,
        wrap: fn(Box<Loaded>) -> M,
    ) -> Task<M> {
        let theme_changed = self.sync_icon_theme(apps);
        let same = history.len() == self.entries.len()
            && history
                .iter()
                .zip(&self.entries)
                .all(|(entry, prepared)| Arc::ptr_eq(entry, &prepared.entry));
        if !same || theme_changed {
            self.rebuild(history);
        }
        self.retime(now);
        self.relabel(theme);
        self.load_missing(wrap)
    }

    pub fn tick(&mut self, theme: &Theme, now: &ZonedDateTime) {
        self.retime(now);
        self.relabel(theme);
    }

    fn rebuild(&mut self, history: &[Arc<Entry>]) {
        let mut old: HashMap<String, Prepared> = self
            .entries
            .drain(..)
            .map(|prepared| (prepared.entry.uid.clone(), prepared))
            .collect();
        for entry in history {
            let prepared = match old.remove(&entry.uid) {
                Some(mut prepared) => {
                    if !Arc::ptr_eq(&prepared.entry, entry) {
                        prepared.entry = Arc::clone(entry);
                        prepared.dismissal = Dismissal::None;
                        prepared.state.entry_changed();
                        prepared.prepare();
                    }
                    prepared
                }
                None => {
                    self.next_key += 1;
                    Prepared::new(self.next_key, entry)
                }
            };
            self.entries.push(prepared);
        }
        self.hide_dismissed(&old);
        self.gone.extend(old.into_values());

        let now = clock::now();
        let hold = hold();
        let mut before = std::mem::take(&mut self.groups);
        let order: Vec<u64> = before
            .iter()
            .map(|group| group.key)
            .collect();
        for group in group_by_app(history) {
            let entries: Vec<u64> = group
                .entries
                .iter()
                .filter_map(|entry| {
                    self.entries
                        .iter()
                        .find(|prepared| Arc::ptr_eq(&prepared.entry, entry))
                })
                .filter(|prepared| prepared.dismissal != Dismissal::Hidden)
                .map(|prepared| prepared.key)
                .collect();
            if entries.is_empty() {
                continue;
            }
            let icon = if group.app_icon.is_empty() {
                self.index
                    .by_id(group.desktop_entry)
                    .map(|desktop| desktop.icon.clone())
                    .unwrap_or_default()
            } else {
                group.app_icon.to_owned()
            };
            let key = match self.group_keys.get(group.key) {
                Some(&key) => key,
                None => {
                    self.next_key += 1;
                    self.group_keys
                        .insert(group.key.to_owned(), self.next_key);
                    self.next_key
                }
            };
            let mut ours = before
                .iter()
                .position(|before| before.key == key)
                .map(|at| before.remove(at))
                .or_else(|| self.leaving.take(&key))
                .unwrap_or_else(|| Group::new(key, group.key));
            ours.icon = icon;
            ours.critical = group.critical;
            ours.entries = entries;
            let expanded = ours.multiple()
                && self
                    .expanded_groups
                    .contains(&ours.name);
            ours.arrange(expanded, &mut self.next_key, now, hold);
            self.groups.push(ours);
        }
        for group in before {
            let front = order
                .iter()
                .position(|key| *key == group.key)
                .and_then(|at| at.checked_sub(1))
                .map(|front| &order[front]);
            self.leaving
                .push(group.key, group, front, now, hold);
        }
        self.forget_gone();
        self.count.clear();
        if !history.is_empty() {
            use std::fmt::Write as _;
            let _ = write!(self.count, "{}", history.len());
        }
    }

    fn hide_dismissed(&mut self, removed: &HashMap<String, Prepared>) {
        for group in &self.groups {
            if removed.values().any(|prepared| {
                prepared.dismissal == Dismissal::Asked && group.entries.contains(&prepared.key)
            }) {
                for prepared in &mut self.entries {
                    if prepared.dismissal == Dismissal::Asked
                        && group.entries.contains(&prepared.key)
                    {
                        prepared.dismissal = Dismissal::Hidden;
                    }
                }
            }
        }
    }

    fn retime(&mut self, now: &ZonedDateTime) {
        self.now = now.timestamp().as_millisecond();
        if self.zone != *now.time_zone() {
            self.zone = now.time_zone().clone();
        }
        for prepared in &mut self.entries {
            prepared.time = relative_time(self.now, prepared.entry.received_at, &self.zone);
        }
    }

    fn relabel(&mut self, theme: &Theme) {
        let Self { entries, groups, icons, images, decoded, .. } = self;
        let mut label = String::new();
        for group in groups.iter() {
            let expanded = group.expanded;
            let badge_image =
                !group.critical && handle(icons, decoded, &group.icon, BADGE_PX).is_some();
            for line in &group.rows {
                let Some(prepared) = entries
                    .iter_mut()
                    .find(|prepared| line.entry == Some(prepared.key))
                else {
                    continue;
                };
                let app = if expanded || badge_image { "" } else { group.name.as_str() };
                label.clear();
                label.push_str(app);
                if !app.is_empty() && !prepared.time.is_empty() {
                    label.push_str(" · ");
                }
                label.push_str(&prepared.time);
                let width = if expanded { EXPANDED_ENTRY } else { COLLAPSED_ENTRY };
                let image = prepared.pixels.is_some()
                    || prepared
                        .image
                        .as_deref()
                        .and_then(|source| handle(images, decoded, source, IMAGE_PX))
                        .is_some();
                let text_width = width - SIDE - if image { THUMBNAIL } else { 0.0 };
                if prepared.label != label {
                    prepared.label.clone_from(&label);
                }
                if prepared
                    .measured
                    .as_ref()
                    .is_some_and(|(width, measured)| *width == text_width && *measured == label)
                {
                    continue;
                }
                let reserve = match notification::label_width(theme, &label) {
                    0.0 => 0.0,
                    width => width.min(LABEL_MAX) + 8.0,
                };
                prepared.truncated = notification::truncated(
                    theme,
                    &prepared.entry,
                    &prepared.body,
                    text_width - reserve,
                    text_width,
                    COLLAPSED_LINES,
                );
                prepared.flat = !image
                    && notification::flat(theme, &prepared.entry, &prepared.body, text_width);
                prepared.measured = Some((text_width, label.clone()));
            }
        }
    }

    fn sync_icon_theme(&mut self, apps: &Snapshot) -> bool {
        let index_changed = !Arc::ptr_eq(&self.index, &apps.index);
        if index_changed {
            self.index = Arc::clone(&apps.index);
        }
        let same_theme = match (&self.icon_theme, &apps.icons) {
            (Some(ours), Some(theirs)) => Arc::ptr_eq(ours, theirs),
            (None, None) => true,
            _ => false,
        };
        if !same_theme {
            self.icon_theme = apps.icons.clone();
            self.generation += 1;
            self.icons.clear();
            self.images.clear();
            self.decoded.clear();
        }
        index_changed || !same_theme
    }

    fn wanted(&self, pending: bool) -> Vec<(Kind, String)> {
        let missing = |assets: &HashMap<String, Asset>, source: &str| match assets.get(source) {
            None => true,
            Some(Asset::Pending) => pending,
            Some(Asset::Missing | Asset::Found(_)) => false,
        };
        let mut wanted = Vec::new();
        for group in &self.groups {
            if !group.icon.is_empty() && missing(&self.icons, &group.icon) {
                wanted.push((Kind::Badge, group.icon.clone()));
            }
        }
        for prepared in &self.entries {
            if let Some(source) = &prepared.image
                && missing(&self.images, source)
            {
                wanted.push((Kind::Image, source.clone()));
            }
        }
        wanted
    }

    fn load_missing<M: Send + 'static>(&mut self, wrap: fn(Box<Loaded>) -> M) -> Task<M> {
        let wanted = self.wanted(false);
        if wanted.is_empty() {
            return Task::none();
        }
        let mut tasks = Vec::with_capacity(wanted.len());
        for (kind, source) in wanted {
            let assets = match kind {
                Kind::Badge => &mut self.icons,
                Kind::Image => &mut self.images,
            };
            if assets.contains_key(&source) {
                continue;
            }
            assets.insert(source.clone(), Asset::Pending);
            let theme = self.icon_theme.clone();
            let generation = self.generation;
            tasks.push(Task::perform(
                async move {
                    let fallback = Loaded {
                        kind,
                        source: source.clone(),
                        path: None,
                        image: None,
                        generation,
                    };
                    tokio::task::spawn_blocking(move || {
                        load(theme.as_deref(), kind, source, generation)
                    })
                    .await
                    .unwrap_or(fallback)
                },
                move |loaded| wrap(Box::new(loaded)),
            ));
        }
        Task::batch(tasks)
    }

    pub fn load_now(&mut self, theme: &Theme) {
        for (kind, source) in self.wanted(true) {
            let loaded = load(
                self.icon_theme.as_deref(),
                kind,
                source,
                self.generation,
            );
            self.loaded(loaded, theme);
        }
    }

    /// A load still running would report to a surface that is gone and its asset would wait
    /// forever. The pointer leaves with the surface, so no card hears it leave.
    pub fn release(&mut self) {
        let done = |_: &String, asset: &mut Asset| !matches!(asset, Asset::Pending);
        self.icons.retain(done);
        self.images.retain(done);
        self.hovered = None;
        let mut hidden = false;
        for prepared in &mut self.entries {
            hidden |= prepared.dismissal == Dismissal::Hidden;
            prepared.dismissal = Dismissal::None;
        }
        // A dismissal that never came through shows again.
        if hidden {
            let history: Vec<Arc<Entry>> = self
                .entries
                .iter()
                .map(|prepared| Arc::clone(&prepared.entry))
                .collect();
            self.rebuild(&history);
        }
        self.end_exits();
    }

    pub fn loaded(&mut self, loaded: Loaded, theme: &Theme) {
        if loaded.generation != self.generation {
            return;
        }
        let asset = match &loaded.path {
            Some(path) => Asset::Found(Arc::clone(path)),
            None => Asset::Missing,
        };
        if let (Some(path), Some(image)) = (&loaded.path, loaded.image) {
            if let Err(err) = &image {
                debug!(source = loaded.source, %err, "Hub notification image failed");
            }
            self.decoded
                .finish(path, loaded.kind.size(), image);
        }
        let assets = match loaded.kind {
            Kind::Badge => &mut self.icons,
            Kind::Image => &mut self.images,
        };
        assets.insert(loaded.source, asset);
        self.relabel(theme);
    }

    pub fn update(
        &mut self,
        message: Message,
        theme: &Theme,
        effects: &mut Vec<Effect>,
        panel: &mut Vec<PanelEffect>,
    ) {
        match message {
            Message::Hover(key, true) => self.hovered = Some(key),
            // The next card can tell of its hover first.
            Message::Hover(key, false) => {
                self.hovered
                    .take_if(|hovered| *hovered == key);
            }
            Message::ToggleDnd => effects.push(Effect::Notify(Command::ToggleDnd)),
            Message::Clear => effects.push(Effect::Notify(Command::Clear)),
            Message::ToggleGroup(key) => {
                if let Some(group) = self
                    .groups
                    .iter_mut()
                    .find(|group| group.key == key)
                {
                    let expanded = !self.expanded_groups.remove(&group.name);
                    if expanded {
                        self.expanded_groups
                            .insert(group.name.clone());
                    }
                    group.arrange(
                        expanded && group.multiple(),
                        &mut self.next_key,
                        clock::now(),
                        hold(),
                    );
                }
                self.relabel(theme);
            }
            Message::DismissGroup(key) => self.dismiss_group(key, effects),
            Message::Entry(key, message) => self.entry_message(key, message, theme, effects, panel),
        }
    }

    fn dismiss_group(&mut self, key: u64, effects: &mut Vec<Effect>) {
        let Some(group) = self
            .groups
            .iter()
            .find(|group| group.key == key)
        else {
            return;
        };
        for &key in &group.entries {
            if let Some(prepared) = self
                .entries
                .iter_mut()
                .find(|prepared| prepared.key == key)
            {
                prepared.dismissal = Dismissal::Asked;
                effects.push(Effect::Notify(Command::Dismiss(
                    prepared.entry.uid.clone(),
                )));
            }
        }
    }

    fn entry_message(
        &mut self,
        key: u64,
        message: notification::Message,
        theme: &Theme,
        effects: &mut Vec<Effect>,
        panel: &mut Vec<PanelEffect>,
    ) {
        let Some(prepared) = self
            .entries
            .iter_mut()
            .find(|prepared| prepared.key == key)
        else {
            return;
        };
        let Some(outcome) = prepared
            .state
            .update(message, &prepared.entry, &prepared.body)
        else {
            return;
        };
        let uid = prepared.entry.uid.clone();
        match outcome {
            Outcome::Close => {
                let stacked = self
                    .groups
                    .iter()
                    .find(|group| group.face() == Some(key))
                    .filter(|group| group.multiple() && !group.expanded)
                    .map(|group| group.key);
                match stacked {
                    Some(group) => self.dismiss_group(group, effects),
                    None => effects.push(Effect::Notify(Command::Dismiss(uid))),
                }
            }
            Outcome::ToggleExpand => {
                if !self.expanded_entries.remove(&uid) {
                    self.expanded_entries.insert(uid);
                }
                self.relabel(theme);
            }
            Outcome::ToggleGroup => {}
            Outcome::Invoke(identifier) => {
                effects.push(Effect::Notify(Command::Invoke(uid, identifier)));
                panel.push(PanelEffect::Close);
            }
            Outcome::Reply(text) => effects.push(Effect::Notify(Command::Reply(uid, text))),
            Outcome::OpenLink(url) => {
                panel.push(PanelEffect::Spawn { argv: crate::panel::open_url(url), cwd: None })
            }
        }
    }

    pub fn view<'a>(&'a self, theme: &'a Theme, dnd: bool) -> Element<'a, Message> {
        let colors = &theme.colors;
        let mut header = Row::with_capacity(5)
            .spacing(10)
            .height(36)
            .align_y(Alignment::Center)
            .push(label(
                theme,
                "Notifications",
                17.0,
                Weight::Semibold,
                colors.text_primary,
            ));
        let count = (!self.is_empty()).then(|| {
            card(
                label(
                    theme,
                    &self.count,
                    12.0,
                    Weight::Semibold,
                    colors.text_primary,
                ),
                colors.container_highest,
                11.0,
            )
            .padding([0, 8])
            .height(22)
            .center_y(22)
        });
        let clear = (!self.is_empty()).then(|| {
            round_button(
                "clear_all",
                Round::new(theme, 36.0),
                Some(Message::Clear),
            )
        });
        // In front of the button that stays, so a second click finds nothing there.
        header = header
            .push(slot(count))
            .push(Space::new().width(Length::Fill))
            .push(slot(clear));
        let dnd_look = if dnd {
            Round {
                ink: colors.danger,
                base: colors.danger_container,
                hover: colors.danger_container,
                ..Round::new(theme, 36.0)
            }
        } else {
            Round::new(theme, 36.0)
        };
        header = header.push(round_button(
            "notifications_paused",
            dnd_look,
            Some(Message::ToggleDnd),
        ));

        let groups = presence_column()
            .cross(Length::Fill)
            .spacing(10)
            .extend(
                self.leaving
                    .merge(&self.groups, |group| &group.key)
                    .map(|(group, leaving)| (group.key, leaving, self.group_view(theme, group))),
            );
        let mut body = stack![
            scroll(groups)
                .id(SCROLL)
                .width(Length::Fill)
                .height(Length::Fill)
        ];
        if self.groups.is_empty() && self.leaving.is_empty() {
            let (symbol, text) = if dnd {
                ("notifications_paused", "Do not disturb is on")
            } else {
                ("notifications_none", "All caught up")
            };
            body = body.push(
                container(
                    column![
                        icon(symbol)
                            .size(56.0)
                            .color(colors.text_muted),
                        label(
                            theme,
                            text,
                            14.0,
                            Weight::Semibold,
                            colors.text_muted
                        ),
                    ]
                    .spacing(8)
                    .align_x(Alignment::Center),
                )
                .center(Length::Fill),
            );
        }

        card(
            column![header, body].spacing(10),
            colors.container,
            module_radius(theme),
        )
        .padding(PADDING)
        .width(WIDTH)
        .height(Length::Fill)
        .into()
    }

    fn badge_view<'a>(&'a self, theme: &Theme, group: &Group) -> Element<'a, Message> {
        let colors = &theme.colors;
        if !group.critical
            && let Some(handle) = handle(&self.icons, &self.decoded, &group.icon, BADGE_PX)
        {
            let picture = image(handle.clone())
                .width(BADGE)
                .height(BADGE)
                .content_fit(ContentFit::Contain);
            return container(Picture::new(handle, picture))
                .width(BADGE)
                .height(BADGE)
                .into();
        }
        let (symbol, ink, background) = if group.critical {
            ("warning", colors.accent_text, colors.danger)
        } else {
            (
                "notifications",
                colors.tint,
                colors.tint_container,
            )
        };
        card(
            icon(symbol)
                .size(20.0)
                .fill(true)
                .color(ink),
            background,
            12.0,
        )
        .center(BADGE)
        .into()
    }

    fn entry_view<'a>(
        &'a self,
        theme: &'a Theme,
        prepared: &'a Prepared,
        group_count: usize,
        hovered: bool,
    ) -> Element<'a, Message> {
        let image = prepared.pixels.as_ref().or_else(|| {
            prepared
                .image
                .as_deref()
                .and_then(|source| handle(&self.images, &self.decoded, source, IMAGE_PX))
        });
        let settings = Settings {
            time_label: &prepared.label,
            expanded: self
                .expanded_entries
                .contains(&prepared.entry.uid),
            group_count,
            show_close: hovered,
            flat: prepared.flat,
            ..Settings::default()
        };
        let key = prepared.key;
        notification::view(
            theme,
            Content {
                entry: &prepared.entry,
                body: &prepared.body,
                image,
                truncated: prepared.truncated,
            },
            &prepared.state,
            &settings,
            1.0,
        )
        .map(move |message| Message::Entry(key, message))
    }

    fn header_view<'a>(&'a self, theme: &'a Theme, group: &'a Group) -> Element<'a, Message> {
        row![
            self.badge_view(theme, group),
            widgets::elided(
                theme,
                &group.name,
                14.0,
                Weight::Semibold,
                theme.colors.text_primary
            ),
            round_button(
                "expand_less",
                Round::new(theme, 28.0),
                Some(Message::ToggleGroup(group.key)),
            ),
            round_button(
                "close",
                Round {
                    base: Color::TRANSPARENT,
                    hover: Color::TRANSPARENT,
                    ..Round::new(theme, 28.0)
                },
                Some(Message::DismissGroup(group.key)),
            ),
        ]
        .spacing(12)
        .align_y(Alignment::Center)
        .into()
    }

    fn line_view<'a>(
        &'a self,
        theme: &'a Theme,
        group: &'a Group,
        line: Line,
        leaving: bool,
    ) -> Element<'a, Message> {
        let Some(key) = line.entry else {
            return uncover_y(self.header_view(theme, group)).into();
        };
        let Some(prepared) = self.drawn(key) else {
            return Space::new().into();
        };
        let nested = group.expanded || leaving;
        let count = if nested { 0 } else { group.entries.len() };
        let hovered = self.hovered == Some(if nested { key } else { group.key });
        // The reach of the buttons is inside of what is uncovered, so no motion cuts them.
        let reach = if nested { REACH } else { 0.0 };
        // A press on the old face must not reach the one that takes its slot.
        let entry = presence_column()
            .cross(Length::Fill)
            .still(true)
            .padding([reach, 0.0])
            .push(
                key,
                false,
                self.entry_view(theme, prepared, count, hovered),
            );
        if nested {
            let color = theme.colors.container;
            pressable(uncover_y(entry))
                .padding(Padding {
                    top: 12.0 - REACH,
                    right: 8.0,
                    bottom: 12.0 - REACH,
                    left: 12.0,
                })
                .width(Length::Fill)
                .fill(color, lift(color))
                .radius(nested_radius(theme, 14.0))
                .on_hover(move |hovered| Message::Hover(key, hovered))
                .into()
        } else {
            row![container(self.badge_view(theme, group)).align_top(Length::Shrink), entry]
                .spacing(12)
                .into()
        }
    }

    // One structure for every group, so that its rows keep their state when it opens.
    fn group_view<'a>(&'a self, theme: &'a Theme, group: &'a Group) -> Element<'a, Message> {
        let colors = &theme.colors;
        let stacked = group.multiple() && !group.expanded;
        let color = if group.critical {
            colors.danger_container
        } else if !group.expanded
            && group
                .face()
                .and_then(|key| self.drawn(key))
                .is_some_and(|face| {
                    self.expanded_entries
                        .contains(&face.entry.uid)
                })
        {
            colors.container_highest
        } else {
            colors.container_high
        };
        let lines = presence_column()
            .cross(Length::Fill)
            .spacing(8)
            .padding(Padding { top: REACH, ..Padding::ZERO })
            .extend(
                group
                    .leaving
                    .merge(&group.rows, |line| &line.slot)
                    .map(|(line, leaving)| {
                        (
                            line.slot,
                            leaving,
                            self.line_view(theme, group, *line, leaving),
                        )
                    }),
            );
        // In an open group the rows light up instead.
        let lit = if group.expanded { color } else { lift(color) };
        let key = group.key;
        let group_card = pressable(uncover_y(lines))
            .padding(Padding { top: 16.0 - REACH, right: 10.0, bottom: 16.0, left: 14.0 })
            .width(Length::Fill)
            .fill(color, lit)
            .radius(nested_radius(theme, 18.0))
            .on_hover(move |hovered| Message::Hover(key, hovered));
        let shadow = card(
            Space::new(),
            if stacked { colors.container } else { Color::TRANSPARENT },
            nested_radius(theme, 14.0),
        )
        .width(Length::Fill)
        .height(24);
        let shadow = container(shadow)
            .padding(Padding { left: 14.0, right: 14.0, ..Padding::ZERO })
            .height(Length::Fill)
            .align_bottom(Length::Fill);
        let below = if stacked { 8.0 } else { 0.0 };
        let group_card = container(group_card).padding(Padding { bottom: below, ..Padding::ZERO });
        let item = mouse_area(
            stack![group_card]
                .push_under(shadow)
                .width(Length::Fill),
        );
        if stacked {
            item.on_press(Message::ToggleGroup(group.key))
                .interaction(iced::mouse::Interaction::Pointer)
                .into()
        } else {
            item.into()
        }
    }
}

fn handle<'a>(
    assets: &HashMap<String, Asset>,
    decoded: &'a Cache,
    source: &str,
    size: u32,
) -> Option<&'a Handle> {
    match assets.get(source)? {
        Asset::Found(path) => decoded.handle(path, size),
        Asset::Pending | Asset::Missing => None,
    }
}

fn load(theme: Option<&IconTheme>, kind: Kind, source: String, generation: u64) -> Loaded {
    let size = kind.size();
    let path = match pixels::source(&source) {
        Some(pixels::Source::File(path)) => Some(Arc::from(path.as_path())),
        Some(pixels::Source::Icon(name)) => theme.and_then(|theme| theme.lookup(name, size, 1)),
        None => None,
    };
    let image = path
        .as_deref()
        .map(|path| ui_image::load(path, size));
    Loaded { kind, source, path, image, generation }
}

#[cfg(test)]
mod tests {
    use std::assert_matches;

    use deskshell_notify::Urgency;
    use deskshell_ui::anim::motion;

    use super::*;

    fn entry(uid: &str, app: &str, icon: &str, image: Option<&str>) -> Arc<Entry> {
        Arc::new(Entry {
            uid: uid.to_owned(),
            server_id: 1,
            received_at: 0,
            app_name: app.to_owned(),
            app_icon: icon.to_owned(),
            desktop_entry: String::new(),
            category: String::new(),
            summary: String::from("Summary"),
            body: String::new(),
            image: image.map(|path| Image::Path(path.to_owned())),
            urgency: Urgency::Normal,
            actions: Vec::new(),
            inline_reply: None,
            live: true,
        })
    }

    #[test]
    fn closing_forgets_loads_that_never_came_back() {
        let theme = Theme::default();
        let apps = Snapshot::default();
        let now: ZonedDateTime = "2026-11-13T09:41:00+07:00[Asia/Bangkok]"
            .parse()
            .unwrap();
        let history = [entry(
            "1-1",
            "Chat",
            "/nowhere/icon.png",
            Some("/nowhere/photo.png"),
        )];
        let mut notes = Notifications::default();
        let _ = notes.sync(&history, &theme, &apps, &now, |_| ());
        assert_matches!(
            notes.icons.get("/nowhere/icon.png"),
            Some(Asset::Pending)
        );
        assert_matches!(
            notes.images.get("/nowhere/photo.png"),
            Some(Asset::Pending)
        );
        assert!(
            notes.wanted(false).is_empty(),
            "a running load is not started twice"
        );
        notes.release();
        assert!(notes.icons.is_empty() && notes.images.is_empty());
        assert_eq!(
            notes.wanted(false).len(),
            2,
            "the next sync starts both again"
        );
        notes.load_now(&theme);
        assert_matches!(
            notes.icons.get("/nowhere/icon.png"),
            Some(Asset::Found(_))
        );
        notes.release();
        assert_eq!(notes.icons.len(), 1, "finished loads stay");
    }

    #[test]
    fn closing_forgets_the_hover() {
        let theme = Theme::default();
        let now: ZonedDateTime = "2026-11-13T09:41:00+07:00[Asia/Bangkok]"
            .parse()
            .unwrap();
        let history = [entry("1-1", "Chat", "", None)];
        let mut notes = Notifications::default();
        let _ = notes.sync(
            &history,
            &theme,
            &Snapshot::default(),
            &now,
            |_| (),
        );
        let key = notes.group_key("Chat").unwrap();
        let (mut effects, mut panel) = (Vec::new(), Vec::new());
        notes.update(
            Message::Hover(key, true),
            &theme,
            &mut effects,
            &mut panel,
        );
        assert_eq!(notes.hovered, Some(key));
        notes.release();
        assert_eq!(notes.hovered, None);
    }

    #[test]
    fn a_row_keeps_its_slot_while_its_group_opens_and_closes() {
        let now = Instant::now();
        let hold = Duration::from_millis(170);
        let mut key = 10;
        let mut group = Group::new(1, "Chat");
        group.entries = vec![2, 3, 4];
        group.arrange(false, &mut key, now, hold);
        let [face] = group.rows[..] else {
            panic!("{:?}", group.rows);
        };
        assert_eq!(face.entry, Some(2));
        group.arrange(true, &mut key, now, hold);
        let open = group.rows.clone();
        assert_eq!(open.len(), 4);
        assert_eq!((open[0].slot, open[1]), (HEADER, face));
        assert!(group.leaving.is_empty(), "the face stays");

        group.arrange(false, &mut key, now, hold);
        assert_eq!(group.rows, [face]);
        let order: Vec<_> = group
            .leaving
            .merge(&group.rows, |line| &line.slot)
            .map(|(line, _)| *line)
            .collect();
        assert_eq!(order, open, "each one leaves from its place");
        group.arrange(true, &mut key, now, hold);
        assert_eq!(group.rows, open, "and comes back to it");
        assert!(group.leaving.is_empty());

        group.arrange(false, &mut key, now, hold);
        group.entries = vec![5, 2, 3, 4];
        group.arrange(false, &mut key, now, hold);
        assert_eq!(
            group.rows,
            [Line { slot: face.slot, entry: Some(5) }]
        );
    }

    #[test]
    fn removed_entries_stay_only_as_long_as_they_are_drawn() {
        let _motion = motion::isolate(motion::State::DEFAULT);
        let theme = Theme::default();
        let apps = Snapshot::default();
        let zoned: ZonedDateTime = "2026-11-13T09:41:00+07:00[Asia/Bangkok]"
            .parse()
            .unwrap();
        let history: Vec<_> = ["1-1", "2-2", "3-3"]
            .into_iter()
            .map(|uid| entry(uid, "Chat", "", None))
            .chain([entry("4-4", "Mail", "", None)])
            .collect();
        let start = Instant::now();
        let mut notes = Notifications::default();
        let sync = |notes: &mut Notifications, at: Instant, history: &[Arc<Entry>]| {
            clock::at(at, || {
                let _ = notes.sync(history, &theme, &apps, &zoned, |_| ());
            });
        };
        sync(&mut notes, start, &history);
        sync(
            &mut notes,
            start,
            &[Arc::clone(&history[0]), Arc::clone(&history[3])],
        );
        assert!(notes.gone.is_empty(), "the stack hid them");
        assert_eq!(notes.next_deadline(), None);
        sync(&mut notes, start, &history[..1]);
        assert_eq!(notes.gone.len(), 1);
        let later = start + Duration::from_millis(100);
        sync(&mut notes, later, &[]);
        assert_eq!(notes.gone.len(), 2);
        let due = notes.next_deadline().unwrap();
        assert!(notes.expire(due) && notes.gone.len() == 1);
        assert!(!notes.expire(due));
        assert!(notes.expire(due + Duration::from_millis(100)));
        assert!(notes.gone.is_empty() && notes.next_deadline().is_none());

        sync(&mut notes, start, &history);
        sync(&mut notes, start, &[]);
        assert!(notes.end_exits() && notes.gone.is_empty());
        assert!(!notes.end_exits());
    }
}
