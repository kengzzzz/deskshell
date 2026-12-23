//! Notification toasts: the service's popups as cards at the top right of the focused output.

pub mod card;
mod column;
pub(crate) mod measure;
pub mod place;
mod view;
pub mod wiring;

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use deskshell_apps::{IconTheme, Index, Snapshot};
use deskshell_notify::{Command, Entry, Image, Urgency};
use deskshell_ui::anim::{Easing, motion, progress};
use deskshell_ui::image::{self as ui_image, Cache};
use deskshell_ui::{Leaving, Theme};
use iced::Task;
use iced::widget::image::Handle;
use tracing::debug;

use crate::notification::{self, Body, Outcome, pixels};
pub use card::Swipe;
use place::{Exit, Place};
pub use view::view;

pub const NAMESPACE: &str = "deskshell-toasts";
pub const WIDTH: f32 = 430.0;
pub const MARGIN_TOP: i32 = 60;
pub const MARGIN_RIGHT: i32 = 12;
pub const SPACING: f32 = 10.0;
pub const MAX_VISIBLE: usize = 3;
pub const TICK: Duration = Duration::from_millis(50);
pub const LIFETIME: Duration = Duration::from_secs(6);
pub const CRITICAL_LIFETIME: Duration = Duration::from_secs(10);
pub const ENTER: Duration = Duration::from_millis(240);
pub const SLIDE_BACK: Duration = Duration::from_millis(160);
/// How long an arrival waits for the surface to grow. Frames end the wait early.
pub const GROW_WAIT: Duration = Duration::from_millis(100);
pub const ENTER_SHIFT: f32 = 60.0;
pub const SWIPE_HIDE: f32 = 0.3;
pub const AVATAR_PX: u32 = 80;
pub const ICON_PX: u32 = 56;
pub const BADGE_PX: u32 = 26;
pub const PAD_LEFT: f32 = 14.0;
pub const PAD_RIGHT: f32 = 10.0;
pub const ICON_BOX: f32 = 40.0;
pub const ICON_GAP: f32 = 12.0;
pub const TEXT_WIDTH: f32 = WIDTH - PAD_LEFT - PAD_RIGHT - ICON_BOX - ICON_GAP - 8.0 - 28.0;
const IMAGE_BUDGET: usize = 8 << 20;

#[derive(Debug, Clone)]
pub enum Message {
    Tick(Instant),
    Frame(Instant),
    Hover(u64, bool),
    Swipe(u64, Swipe),
    Click(u64),
    More,
    Entry(u64, notification::Message),
    Loaded(Box<Loaded>),
    /// The height the column wants, with every card at rest.
    Height(f32),
    /// The surface has room for every card.
    Room,
    /// The deadline of a card that leaves.
    Due(Instant),
    Redraw,
}

impl Message {
    pub fn redraws(&self) -> bool {
        !matches!(
            self,
            Self::Tick(_) | Self::Hover(..) | Self::Height(_) | Self::Due(_)
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    Notify(Command),
    ShowHub,
    OpenLink(String),
}

#[derive(Debug, Clone)]
pub struct Loaded {
    pub kind: Kind,
    pub source: String,
    pub path: Option<Arc<Path>>,
    pub images: Vec<(u32, Result<ui_image::Image, ui_image::Error>)>,
    pub generation: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    AppIcon,
    Image,
}

impl Kind {
    fn sizes(self) -> &'static [u32] {
        match self {
            Self::AppIcon => &[ICON_PX, BADGE_PX],
            Self::Image => &[AVATAR_PX],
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
pub struct Toast {
    key: u64,
    entry: Arc<Entry>,
    body: Body,
    pixels: Option<Handle>,
    image: Option<String>,
    icon: String,
    label: String,
    measured: bool,
    truncated: bool,
    state: notification::State,
    elapsed: Duration,
    last_tick: Option<Instant>,
    hovered: bool,
    swipe: Option<f32>,
    shown_at: Instant,
    slide: Option<(f32, Instant)>,
    x: f32,
    alpha: f32,
    moving: bool,
    exit: Option<Exit>,
}

impl Toast {
    pub fn key(&self) -> u64 {
        self.key
    }

    pub fn entry(&self) -> &Entry {
        &self.entry
    }

    pub fn critical(&self) -> bool {
        self.entry.urgency == Urgency::Critical
    }

    pub fn lifetime(&self) -> Duration {
        if self.critical() { CRITICAL_LIFETIME } else { LIFETIME }
    }

    pub fn elapsed(&self) -> Duration {
        self.elapsed
    }

    pub fn running(&self) -> bool {
        self.last_tick.is_some()
    }

    pub fn x(&self) -> f32 {
        self.x
    }

    pub fn alpha(&self) -> f32 {
        self.alpha
    }

    pub fn leaving(&self) -> bool {
        self.exit.is_some()
    }

    pub fn place(&self) -> Place {
        self.exit
            .map_or(Place::Arrives(self.shown_at), Place::Leaves)
    }

    pub fn label(&self) -> &str {
        &self.label
    }

    pub fn truncated(&self) -> bool {
        self.truncated
    }

    fn default_action(&self) -> bool {
        self.entry
            .actions
            .iter()
            .any(|action| action.identifier == "default")
    }

    fn should_run(&self, expanded: bool) -> bool {
        !self.hovered && self.swipe.is_none() && !expanded && self.elapsed < self.lifetime()
    }

    fn enter(&self, now: Instant) -> f32 {
        let t = progress(now, self.shown_at, motion::length(ENTER));
        1.0 - Easing::OutCubic.apply(t)
    }

    fn settle_visuals(&mut self, now: Instant) {
        let enter = self.enter(now);
        let target = enter * ENTER_SHIFT;
        self.x = if let Some(travel) = self.swipe {
            travel.max(0.0)
        } else if let Some((from, start)) = self.slide {
            let t = progress(now, start, motion::length(SLIDE_BACK));
            if t >= 1.0 {
                self.slide = None;
                target
            } else {
                from + (target - from) * Easing::OutCubic.apply(t)
            }
        } else {
            target
        };
        self.alpha = (1.0 - enter) * (1.0 - (self.x / WIDTH).min(0.8));
        self.moving = enter > 0.0 || self.slide.is_some();
    }
}

#[derive(Debug)]
pub struct Toasts {
    toasts: Vec<Toast>,
    leaving: Leaving<u64, Toast>,
    /// Closed here, and still among the popups until the service has heard of it.
    dismissed: Vec<Arc<Entry>>,
    timer: Option<Instant>,
    hidden: usize,
    more: String,
    expanded: Option<u64>,
    next_key: u64,
    index: Arc<Index>,
    icon_theme: Option<Arc<IconTheme>>,
    generation: u64,
    icons: HashMap<String, Asset>,
    images: HashMap<String, Asset>,
    decoded: Cache,
}

impl Default for Toasts {
    fn default() -> Self {
        Self {
            toasts: Vec::new(),
            leaving: Leaving::new(),
            dismissed: Vec::new(),
            timer: None,
            hidden: 0,
            more: String::new(),
            expanded: None,
            next_key: 0,
            index: Arc::default(),
            icon_theme: None,
            generation: 0,
            icons: HashMap::new(),
            images: HashMap::new(),
            decoded: Cache::new(IMAGE_BUDGET),
        }
    }
}

impl Toasts {
    pub fn toasts(&self) -> &[Toast] {
        &self.toasts
    }

    /// Every card from the top, the leaving ones at their old places.
    pub fn column(&self) -> impl Iterator<Item = &Toast> {
        self.leaving
            .merge(&self.toasts, |toast| &toast.key)
            .map(|(toast, _)| toast)
    }

    pub fn is_empty(&self) -> bool {
        self.toasts.is_empty() && self.leaving.is_empty()
    }

    pub fn hidden(&self) -> usize {
        self.hidden
    }

    pub fn more_label(&self) -> &str {
        &self.more
    }

    pub fn expanded(&self, toast: &Toast) -> bool {
        self.expanded == Some(toast.key)
    }

    pub fn ticking(&self) -> bool {
        self.toasts.iter().any(Toast::running)
    }

    pub fn animating(&self) -> bool {
        self.toasts
            .iter()
            .any(|toast| toast.moving)
    }

    pub fn sync(
        &mut self,
        popups: &[Arc<Entry>],
        theme: &Theme,
        apps: &Snapshot,
        now: Instant,
    ) -> (bool, Task<Message>) {
        let mut changed = self.expire(now);
        changed |= self.sync_icon_theme(apps);
        self.dismissed.retain(|gone| {
            popups
                .iter()
                .any(|entry| Arc::ptr_eq(entry, gone))
        });
        let mut popups = popups.iter().filter(|entry| {
            !self
                .dismissed
                .iter()
                .any(|gone| Arc::ptr_eq(entry, gone))
        });
        let shown: Vec<&Arc<Entry>> = popups
            .by_ref()
            .take(MAX_VISIBLE)
            .collect();
        let hidden = popups.count();

        // A hidden toast that comes up takes the place of the pill, so either one closes up.
        let pill = hidden.max(self.hidden) > 0;
        for index in (0..self.toasts.len()).rev() {
            let uid = &self.toasts[index].entry.uid;
            if !shown
                .iter()
                .any(|entry| entry.uid == *uid)
            {
                self.leave(index, pill, now);
                changed = true;
            }
        }
        if hidden != self.hidden {
            self.hidden = hidden;
            self.more.clear();
            if hidden > 0 {
                use std::fmt::Write as _;
                let _ = write!(self.more, "{hidden} more");
            }
            changed = true;
        }

        let start = if self.is_empty() || motion::off() { now } else { now + GROW_WAIT };
        let mut on_top = 0;
        for (position, entry) in shown.into_iter().enumerate() {
            match self
                .toasts
                .iter()
                .position(|toast| toast.entry.uid == entry.uid)
            {
                Some(index) => {
                    if !Arc::ptr_eq(&self.toasts[index].entry, entry) {
                        self.replace(index, entry, now);
                        changed = true;
                    }
                    if index != position {
                        let toast = self.toasts.remove(index);
                        self.toasts.insert(position, toast);
                        changed = true;
                    }
                }
                None => {
                    let toast = self.create(entry, start);
                    self.toasts.insert(position, toast);
                    if position == on_top {
                        on_top += 1;
                    }
                    changed = true;
                }
            }
        }
        self.let_in(on_top, now);
        if changed {
            for index in 0..self.toasts.len() {
                self.relabel(index, theme);
            }
            self.settle(now);
        } else {
            self.refresh_running(now);
        }
        let height = if changed { column::measure() } else { Task::none() };
        let timer = self
            .set_timer()
            .unwrap_or_else(Task::none);
        (
            changed,
            Task::batch([self.load_missing(), height, timer]),
        )
    }

    /// From here on the toast is a picture on its way out. It keeps the place and the alpha it was
    /// last drawn with, because glass that fades loses its frost.
    fn leave(&mut self, index: usize, pill: bool, now: Instant) {
        let Toast { key, x, .. } = self.toasts[index];
        let mut exit = Exit::new(x, now);
        let below = pill
            || self
                .column()
                .skip_while(|toast| toast.key != key)
                .skip(1)
                .any(|toast| {
                    toast
                        .exit
                        .is_none_or(|other| other.outlasts(&exit))
                });
        let mut toast = self.toasts.remove(index);
        if motion::off() {
            return;
        }
        if below {
            exit.close_up();
        }
        toast.exit = Some(exit);
        let front = index
            .checked_sub(1)
            .map(|front| self.toasts[front].key);
        self.leaving
            .push(key, toast, front.as_ref(), now, exit.left(now));
    }

    /// Closes a toast from this side. The service hears of it once, and now.
    fn dismiss(&mut self, index: usize, now: Instant, requests: &mut Vec<Request>) {
        let entry = &self.toasts[index].entry;
        requests.push(Request::Notify(Command::HidePopup(
            entry.uid.clone(),
        )));
        self.dismissed.push(Arc::clone(entry));
        self.leave(index, self.hidden > 0, now);
    }

    /// Cards that leave from the top go below the `count` new ones, which then arrive in place.
    fn let_in(&mut self, count: usize, now: Instant) {
        let Some(last) = count.checked_sub(1) else {
            return;
        };
        let front = self.column().next().map(Toast::key);
        if let Some(key) = front
            && let Some(toast) = self.leaving.take(&key)
        {
            let left = toast
                .exit
                .map_or(Duration::ZERO, |exit| exit.left(now));
            let after = self.toasts[last].key;
            self.leaving
                .push(key, toast, Some(&after), now, left);
        }
    }

    fn expire(&mut self, now: Instant) -> bool {
        if motion::off() { self.end_exits() } else { self.leaving.expire(now) }
    }

    /// Drops every card that leaves and says whether there was one.
    pub fn end_exits(&mut self) -> bool {
        let any = !self.leaving.is_empty();
        self.leaving.clear();
        any
    }

    /// Wakes the owner when the next card is due, because a covered surface gets no frames.
    pub fn set_timer(&mut self) -> Option<Task<Message>> {
        let next = self.leaving.next_deadline()?;
        if self
            .timer
            .is_some_and(|timer| timer <= next)
        {
            return None;
        }
        self.timer = Some(next);
        Some(Task::perform(
            async move { tokio::time::sleep_until(next.into()).await },
            move |()| Message::Due(next),
        ))
    }

    fn create(&mut self, entry: &Arc<Entry>, start: Instant) -> Toast {
        self.next_key += 1;
        let mut toast = Toast {
            key: self.next_key,
            entry: Arc::clone(entry),
            body: Body::default(),
            pixels: None,
            image: None,
            icon: String::new(),
            label: String::new(),
            measured: false,
            truncated: false,
            state: notification::State::default(),
            elapsed: Duration::ZERO,
            last_tick: None,
            hovered: false,
            swipe: None,
            shown_at: start,
            slide: None,
            x: ENTER_SHIFT,
            alpha: 0.0,
            moving: true,
            exit: None,
        };
        prepare(&self.index, &mut toast);
        toast
    }

    fn replace(&mut self, index: usize, entry: &Arc<Entry>, now: Instant) {
        let toast = &mut self.toasts[index];
        toast.entry = Arc::clone(entry);
        toast.elapsed = Duration::ZERO;
        if toast.last_tick.is_some() {
            toast.last_tick = Some(now);
        }
        toast.state.entry_changed();
        prepare(&self.index, toast);
    }

    fn avatar<'a>(&'a self, toast: &'a Toast) -> Option<&'a Handle> {
        toast.pixels.as_ref().or_else(|| {
            toast
                .image
                .as_deref()
                .and_then(|source| handle(&self.images, &self.decoded, source, AVATAR_PX))
        })
    }

    fn app_icon<'a>(&'a self, toast: &'a Toast, size: u32) -> Option<&'a Handle> {
        if toast.icon.is_empty() {
            return None;
        }
        handle(&self.icons, &self.decoded, &toast.icon, size)
    }

    fn relabel(&mut self, index: usize, theme: &Theme) {
        let toast = &self.toasts[index];
        let critical = toast.critical();
        let image_shows =
            self.avatar(toast).is_some() || (!critical && self.app_icon(toast, ICON_PX).is_some());
        let app_name = if image_shows { "" } else { toast.entry.app_name.as_str() };
        let label = notification::time_label(
            app_name,
            if critical { "critical" } else { "now" },
        );
        if label == toast.label && toast.measured {
            return;
        }
        let reserve = match notification::label_width(theme, &label) {
            0.0 => 0.0,
            width => width + 8.0,
        };
        let truncated = notification::truncated(
            theme,
            &toast.entry,
            &toast.body,
            TEXT_WIDTH - reserve,
            TEXT_WIDTH,
            Self::COLLAPSED_LINES,
        );
        let toast = &mut self.toasts[index];
        toast.label = label;
        toast.measured = true;
        toast.truncated = truncated;
    }

    const COLLAPSED_LINES: u16 = 3;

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
        if index_changed {
            for toast in &mut self.toasts {
                prepare(&self.index, toast);
            }
        }
        index_changed || !same_theme
    }

    fn load_missing(&mut self) -> Task<Message> {
        let mut loads = Vec::new();
        for toast in &self.toasts {
            if !toast.icon.is_empty() && !self.icons.contains_key(&toast.icon) {
                loads.push((Kind::AppIcon, toast.icon.clone()));
            }
            if let Some(source) = &toast.image
                && !self.images.contains_key(source)
            {
                loads.push((Kind::Image, source.clone()));
            }
        }
        if loads.is_empty() {
            return Task::none();
        }
        let mut tasks = Vec::with_capacity(loads.len());
        for (kind, source) in loads {
            let assets = match kind {
                Kind::AppIcon => &mut self.icons,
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
                    let fallback = (kind, source.clone(), generation);
                    tokio::task::spawn_blocking(move || {
                        load(theme.as_deref(), kind, source, generation)
                    })
                    .await
                    .unwrap_or_else(|_| Loaded {
                        kind: fallback.0,
                        source: fallback.1,
                        path: None,
                        images: Vec::new(),
                        generation: fallback.2,
                    })
                },
                |loaded| Message::Loaded(Box::new(loaded)),
            ));
        }
        Task::batch(tasks)
    }

    pub fn load_now(&mut self, theme: &Theme) {
        let mut sources = Vec::new();
        for toast in &self.toasts {
            if !toast.icon.is_empty() {
                sources.push((Kind::AppIcon, toast.icon.clone()));
            }
            if let Some(image) = &toast.image {
                sources.push((Kind::Image, image.clone()));
            }
        }
        for (kind, source) in sources {
            let loaded = load(
                self.icon_theme.as_deref(),
                kind,
                source,
                self.generation,
            );
            self.loaded(loaded, theme);
        }
    }

    fn loaded(&mut self, loaded: Loaded, theme: &Theme) {
        if loaded.generation != self.generation {
            return;
        }
        let asset = match &loaded.path {
            Some(path) => Asset::Found(Arc::clone(path)),
            None => Asset::Missing,
        };
        if let Some(path) = &loaded.path {
            for (size, image) in loaded.images {
                if let Err(err) = &image {
                    debug!(source = loaded.source, %err, "notification image failed");
                }
                self.decoded.finish(path, size, image);
            }
        }
        let assets = match loaded.kind {
            Kind::AppIcon => &mut self.icons,
            Kind::Image => &mut self.images,
        };
        assets.insert(loaded.source, asset);
        for index in 0..self.toasts.len() {
            self.relabel(index, theme);
        }
    }

    pub fn update(
        &mut self,
        message: Message,
        theme: &Theme,
        now: Instant,
        requests: &mut Vec<Request>,
    ) -> bool {
        let dropped = self.expire(now);
        self.apply(message, theme, now, requests) || dropped
    }

    fn apply(
        &mut self,
        message: Message,
        theme: &Theme,
        now: Instant,
        requests: &mut Vec<Request>,
    ) -> bool {
        match message {
            Message::Tick(_) => self.tick(now, requests),
            Message::Frame(_) => {
                self.settle(now);
                true
            }
            Message::Hover(key, hovered) => {
                if let Some(toast) = self.find_mut(key) {
                    toast.hovered = hovered;
                }
                self.refresh_running(now);
                false
            }
            Message::Swipe(key, swipe) => {
                let Some(index) = self.position(key) else {
                    return false;
                };
                let toast = &mut self.toasts[index];
                match swipe {
                    Swipe::Start => {
                        toast.swipe = Some(0.0);
                        toast.slide = None;
                    }
                    Swipe::Move(travel) => toast.swipe = Some(travel),
                    Swipe::End(travel) => {
                        toast.swipe = None;
                        if travel > WIDTH * SWIPE_HIDE {
                            toast.x = travel;
                            self.dismiss(index, now, requests);
                        } else {
                            toast.slide = Some((travel.max(0.0), now));
                        }
                    }
                }
                self.settle(now);
                true
            }
            Message::Click(key) => {
                let Some(index) = self.position(key) else {
                    return false;
                };
                let toast = &self.toasts[index];
                if toast.default_action() && toast.entry.live {
                    requests.push(Request::Notify(Command::Invoke(
                        toast.entry.uid.clone(),
                        String::from("default"),
                    )));
                } else {
                    requests.push(Request::ShowHub);
                }
                self.dismiss(index, now, requests);
                true
            }
            Message::More => {
                requests.push(Request::ShowHub);
                false
            }
            Message::Entry(key, message) => self.entry_message(key, message, now, requests),
            Message::Loaded(loaded) => {
                self.loaded(*loaded, theme);
                true
            }
            Message::Room => {
                for toast in &mut self.toasts {
                    toast.shown_at = toast.shown_at.min(now);
                }
                self.settle(now);
                true
            }
            Message::Due(at) => {
                self.timer = self.timer.filter(|timer| *timer != at);
                false
            }
            Message::Height(_) | Message::Redraw => false,
        }
    }

    fn entry_message(
        &mut self,
        key: u64,
        message: notification::Message,
        now: Instant,
        requests: &mut Vec<Request>,
    ) -> bool {
        let Some(index) = self.position(key) else {
            return false;
        };
        let toast = &mut self.toasts[index];
        let Some(outcome) = toast
            .state
            .update(message, &toast.entry, &toast.body)
        else {
            return true;
        };
        let uid = &toast.entry.uid;
        match outcome {
            Outcome::Close => {
                self.dismiss(index, now, requests);
                return true;
            }
            Outcome::ToggleExpand => {
                self.expanded = if self.expanded == Some(key) { None } else { Some(key) };
                self.refresh_running(now);
                return true;
            }
            Outcome::ToggleGroup => {}
            Outcome::Invoke(identifier) => {
                requests.push(Request::Notify(Command::Invoke(
                    uid.clone(),
                    identifier,
                )));
                self.dismiss(index, now, requests);
                return true;
            }
            Outcome::Reply(text) => {
                requests.push(Request::Notify(Command::Reply(uid.clone(), text)))
            }
            Outcome::OpenLink(url) => requests.push(Request::OpenLink(url)),
        }
        false
    }

    /// A card whose pointer stayed behind on a lost surface would never report leaving, so the
    /// toasts forget hover and swipe, and their countdowns go on. What was leaving is gone.
    pub fn surface_lost(&mut self, now: Instant) {
        self.leaving.clear();
        for toast in &mut self.toasts {
            toast.hovered = false;
            toast.swipe = None;
        }
        self.settle(now);
    }

    fn tick(&mut self, now: Instant, requests: &mut Vec<Request>) -> bool {
        let mut ended = false;
        for index in (0..self.toasts.len()).rev() {
            let toast = &mut self.toasts[index];
            // Without frames the arrival still runs out, so it does not play when they come back.
            // It goes on asking for one, which draws its end.
            if toast.moving {
                toast.settle_visuals(now);
                toast.moving = true;
            }
            let Some(last) = toast.last_tick else {
                continue;
            };
            toast.elapsed += now.saturating_duration_since(last);
            toast.last_tick = Some(now);
            if toast.elapsed >= toast.lifetime() {
                self.dismiss(index, now, requests);
                ended = true;
            }
        }
        self.refresh_running(now);
        ended
    }

    fn refresh_running(&mut self, now: Instant) {
        for toast in &mut self.toasts {
            let run = toast.should_run(self.expanded == Some(toast.key));
            match (run, toast.last_tick) {
                (true, None) => toast.last_tick = Some(now),
                (false, Some(_)) => toast.last_tick = None,
                _ => {}
            }
        }
    }

    fn settle(&mut self, now: Instant) {
        self.refresh_running(now);
        for toast in &mut self.toasts {
            toast.settle_visuals(now);
        }
    }

    // A leaving toast is not found, so nothing that reaches it does anything.
    fn position(&self, key: u64) -> Option<usize> {
        self.toasts
            .iter()
            .position(|toast| toast.key == key)
    }

    fn find_mut(&mut self, key: u64) -> Option<&mut Toast> {
        self.toasts
            .iter_mut()
            .find(|toast| toast.key == key)
    }
}

fn prepare(index: &Index, toast: &mut Toast) {
    let entry = &toast.entry;
    toast.body = Body::parse(&entry.body);
    toast.pixels = None;
    toast.image = None;
    toast.measured = false;
    match &entry.image {
        Some(Image::Pixels(raw)) => match pixels::handle(raw, AVATAR_PX) {
            Ok(handle) => toast.pixels = Some(handle),
            Err(err) => debug!(%err, uid = entry.uid, "notification image rejected"),
        },
        Some(Image::Path(text)) => toast.image = Some(text.clone()),
        None => {}
    }
    toast.icon.clear();
    if !entry.app_icon.is_empty() {
        toast.icon.push_str(&entry.app_icon);
    } else if let Some(desktop) = index.by_id(&entry.desktop_entry) {
        toast.icon.push_str(&desktop.icon);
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

pub fn load(theme: Option<&IconTheme>, kind: Kind, source: String, generation: u64) -> Loaded {
    let sizes = kind.sizes();
    let path = match pixels::source(&source) {
        Some(pixels::Source::File(path)) => Some(Arc::from(path.as_path())),
        Some(pixels::Source::Icon(name)) => theme.and_then(|theme| theme.lookup(name, sizes[0], 1)),
        None => None,
    };
    let images = path
        .as_deref()
        .map(|path| {
            sizes
                .iter()
                .map(|&size| (size, ui_image::load(path, size)))
                .collect()
        })
        .unwrap_or_default();
    Loaded { kind, source, path, images, generation }
}
