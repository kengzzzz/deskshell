//! The shell's side of the bars, the tab tooltip, the OSD popup, the tray menu and keep awake.

use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use deskshell_apps::Snapshot;
use deskshell_hypr::{Address, Notice};
use deskshell_media::sound::Sound;
use deskshell_media::{Audio, Frame, OsdEvent, Players};
use deskshell_notify::{Command as NotifyCommand, Extra, Post, State as NotifyState, Urgency};
use deskshell_system::Effect as SystemEffect;
use deskshell_tray::{ClickAction, State as TrayState};
use iced::futures::{Stream, StreamExt, stream};
use iced::widget::image::Handle;
use iced::{Element, Rectangle, Subscription, Task, event, window};
use iced_exwlshell::reexport::{
    Anchor, BlurOption, KeyboardInteractivity, Layer, LayerSize, Margin, NewLayerShellSettings,
    OutputOption,
};
use jiff::ZonedDateTime;
use rustix::process::Signal;
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tracing::{debug, info, warn};

use super::{Message, Shell};
use crate::bar::{self, Bars, Highlight, Request, Surface, anim, menu, osd, tabs};
use crate::feed::Feed;
use crate::panels::Op;
use crate::record_cmd::owner;
use crate::record_cmd::state::Running;
use crate::services::Links;

#[derive(Debug, Clone)]
pub enum Event {
    Hypr,
    Tray,
    Players,
    Audio,
    Osd(OsdEvent),
    Spectrum,
    Net,
    Notify,
    Urgent(u64),
    Apps,
    InUse,
    Recording,
    RecordingTick,
    SystemEffects(Vec<SystemEffect>),
    Art(u64, Option<Handle>),
    TrayIcons(u64, Vec<(String, Option<Handle>)>),
    AppIcon(u64, String, Option<Handle>),
    Avatar(Option<Handle>),
    OsdHide(u64),
    TipDue(u64),
    ExitDue(Instant),
    MenuIcons(Vec<(i32, Option<Handle>)>),
}

#[derive(Debug)]
struct TipSurface {
    id: window::Id,
    bar: window::Id,
    target: bar::Hover,
    output: u32,
    content: TipContent,
    width: f32,
    edge: i32,
    margin: Margin,
}

#[derive(Debug, PartialEq)]
enum TipContent {
    Tab { title: String, title_thai: bool, detail: String },
    InUse,
}

#[derive(Debug)]
struct OsdSurface {
    id: window::Id,
    output: Option<u32>,
    anim: anim::Popup,
}

#[derive(Debug)]
struct MenuSurface {
    id: window::Id,
    output: u32,
    view: menu::MenuView,
    size: (u32, u32),
    top: i32,
    left: i32,
}

#[derive(Debug, Clone)]
struct MenuAnchor {
    bar: window::Id,
    item: String,
    bounds: Rectangle,
}

#[derive(Default)]
struct Feeds {
    tray: Feed<watch::Receiver<TrayState>>,
    players: Feed<watch::Receiver<Players>>,
    audio: Feed<watch::Receiver<Audio>>,
    osd: Feed<mpsc::Receiver<OsdEvent>>,
    net: Feed<watch::Receiver<deskshell_net::State>>,
    notify: Feed<watch::Receiver<NotifyState>>,
    urgent: Feed<broadcast::Receiver<Notice>>,
    apps: Feed<watch::Receiver<Arc<Snapshot>>>,
    mic: Feed<watch::Receiver<deskshell_media::Mic>>,
    camera: Feed<watch::Receiver<deskshell_system::Camera>>,
    recording: Feed<watch::Receiver<Option<Running>>>,
    system_effects: Feed<mpsc::UnboundedReceiver<SystemEffect>>,
}

impl<T> Default for Feed<T> {
    fn default() -> Self {
        Self::new(None)
    }
}

pub struct BarState {
    pub bars: Bars,
    links: Links,
    feeds: Feeds,
    notify: Option<watch::Receiver<NotifyState>>,
    apps: Option<watch::Receiver<Arc<Snapshot>>>,
    spectrum_on: bool,
    tooltip: Option<TipSurface>,
    osd_popups: Vec<OsdSurface>,
    menu: Option<MenuSurface>,
    anchor: Option<MenuAnchor>,
    highlights: Vec<(window::Id, Highlight)>,
    inhibitor: Option<deskshell_wl::IdleInhibitor>,
    exit_timer: Option<Instant>,
}

impl BarState {
    pub fn new(
        mut links: Links,
        store: Option<&deskshell_hypr::Store>,
        notify: Option<&watch::Receiver<NotifyState>>,
        apps: Option<&deskshell_apps::Service>,
    ) -> Self {
        let feeds = Feeds {
            tray: Feed::new(
                links
                    .tray
                    .as_ref()
                    .map(|(_, state)| state.clone()),
            ),
            players: Feed::new(
                links
                    .mpris
                    .as_ref()
                    .map(|(_, state)| state.clone()),
            ),
            audio: Feed::new(
                links
                    .audio
                    .as_ref()
                    .map(|(_, state)| state.clone()),
            ),
            osd: Feed::new(links.osd.take()),
            net: Feed::new(links.net.clone()),
            notify: Feed::new(notify.cloned()),
            urgent: Feed::new(store.map(deskshell_hypr::Store::subscribe)),
            apps: Feed::new(apps.map(deskshell_apps::Service::subscribe)),
            mic: Feed::new(links.mic.clone()),
            camera: Feed::new(links.camera.clone()),
            recording: Feed::new(links.recording.clone()),
            system_effects: Feed::new(links.system_effects.take()),
        };
        Self {
            bars: Bars::default(),
            links,
            feeds,
            notify: notify.cloned(),
            apps: apps.map(deskshell_apps::Service::subscribe),
            spectrum_on: false,
            tooltip: None,
            osd_popups: Vec::new(),
            menu: None,
            anchor: None,
            highlights: Vec::new(),
            inhibitor: None,
            exit_timer: None,
        }
    }

    pub(super) fn mpris(
        &self,
    ) -> Option<&(
        mpsc::UnboundedSender<deskshell_media::mpris::Command>,
        watch::Receiver<Players>,
    )> {
        self.links.mpris.as_ref()
    }
}

impl BarState {
    pub(super) fn links(&self) -> &Links {
        &self.links
    }

    pub(super) fn dnd(&self) -> bool {
        self.notify
            .as_ref()
            .is_some_and(|state| state.borrow().dnd)
    }
}

pub fn units<T: Send + Sync + 'static>(
    feed: &Feed<watch::Receiver<T>>,
) -> impl Stream<Item = ()> + use<T> {
    stream::iter(feed.take()).flat_map(|receiver| {
        stream::unfold(receiver, |mut receiver| async move {
            receiver.changed().await.ok()?;
            receiver.mark_unchanged();
            Some(((), receiver))
        })
    })
}

/// Not a [`Feed`], because the spectrum ends under a fullscreen window and starts again after it.
struct Spectrum(watch::Receiver<Frame>);

impl Hash for Spectrum {
    fn hash<H: Hasher>(&self, _state: &mut H) {}
}

fn spectrum_frames(spectrum: &Spectrum) -> impl Stream<Item = ()> + use<> {
    stream::unfold(spectrum.0.clone(), |mut receiver| async move {
        receiver.changed().await.ok()?;
        receiver.mark_unchanged();
        Some(((), receiver))
    })
}

fn osd_events(feed: &Feed<mpsc::Receiver<OsdEvent>>) -> impl Stream<Item = OsdEvent> + use<> {
    stream::iter(feed.take()).flat_map(|receiver| {
        stream::unfold(receiver, |mut receiver| async move {
            let event = receiver.recv().await?;
            Some((event, receiver))
        })
    })
}

fn system_effects(
    feed: &Feed<mpsc::UnboundedReceiver<SystemEffect>>,
) -> impl Stream<Item = Vec<SystemEffect>> + use<> {
    stream::iter(feed.take()).flat_map(|receiver| {
        stream::unfold(receiver, |mut receiver| async move {
            let first = receiver.recv().await?;
            let mut batch = vec![first];
            while let Ok(next) = receiver.try_recv() {
                batch.push(next);
            }
            Some((batch, receiver))
        })
    })
}

pub fn sync_anims(
    surfaces: &mut [Surface],
    bars: &mut Bars,
    theme: &deskshell_ui::Theme,
    now: Instant,
) -> Vec<window::Id> {
    bars.measure(theme);
    let place = bars.osd_place();
    surfaces
        .iter_mut()
        .filter_map(|surface| {
            surface
                .sync_anim(bars, &place, now)
                .then_some(surface.id)
        })
        .collect()
}

fn framed<'a>(
    bars: &'a [Surface],
    popups: &'a [OsdSurface],
) -> impl Iterator<Item = window::Id> + 'a {
    bars.iter()
        .filter(|surface| surface.anim.moving())
        .map(|surface| surface.id)
        .chain(
            popups
                .iter()
                .filter(|popup| popup.anim.moving())
                .map(|popup| popup.id),
        )
}

/// `window::frames` does not say which surface drew.
fn frames(id: window::Id) -> Subscription<Message> {
    event::listen_raw(|event, _, drawn| match event {
        iced::Event::Window(window::Event::RedrawRequested(at)) => Some((drawn, at)),
        _ => None,
    })
    .with(id)
    .filter_map(|(id, (drawn, at))| {
        (drawn == id).then_some(Message::Bar(id, bar::Message::Frame(at)))
    })
}

fn after(delay: std::time::Duration, event: Event) -> Task<Message> {
    Task::future(async move {
        tokio::time::sleep(delay).await;
        Message::Bars(event)
    })
}

/// Waits on a thread of its own, because a lock can outlast the few blocking threads of the shell.
pub(super) fn at_unlock(
    wait: impl FnOnce() -> Result<(), String> + Send + 'static,
    effect: SystemEffect,
) -> Task<Message> {
    let (sender, unlocked) = oneshot::channel();
    let spawned = std::thread::Builder::new()
        .name(String::from("unlock-wait"))
        .spawn(move || {
            let _ = sender.send(wait());
        });
    if let Err(err) = spawned {
        warn!("cannot wait for the unlock: {err}");
    }
    Task::future(async move {
        if let Ok(Err(err)) = unlocked.await {
            warn!("cannot tell when the session unlocks: {err}");
        }
        Message::Bars(Event::SystemEffects(vec![effect]))
    })
}

impl Shell {
    pub(super) fn bar_boot(&mut self) -> Task<Message> {
        self.bar
            .bars
            .set_time(&ZonedDateTime::now());
        let paths = bar::avatar_paths();
        let avatar = Task::future(async move {
            let handle = tokio::task::spawn_blocking(move || bar::load_avatar(&paths))
                .await
                .ok()
                .flatten();
            Message::Bars(Event::Avatar(handle))
        });
        Task::batch([
            avatar,
            self.bar_event(Event::Apps),
            self.bar_event(Event::Tray),
            self.bar_event(Event::Players),
            self.bar_event(Event::Audio),
            self.bar_event(Event::Net),
            self.bar_event(Event::Notify),
            self.bar_event(Event::InUse),
            self.bar_event(Event::Recording),
        ])
    }

    pub(super) fn bar_subscriptions(&self) -> Vec<Subscription<Message>> {
        let feeds = &self.bar.feeds;
        let mut subscriptions = vec![
            Subscription::run_with(feeds.tray.clone(), units::<TrayState>)
                .map(|()| Message::Bars(Event::Tray)),
            Subscription::run_with(feeds.players.clone(), units::<Players>)
                .map(|()| Message::Bars(Event::Players)),
            Subscription::run_with(feeds.audio.clone(), units::<Audio>)
                .map(|()| Message::Bars(Event::Audio)),
            Subscription::run_with(feeds.osd.clone(), osd_events)
                .map(|event| Message::Bars(Event::Osd(event))),
            Subscription::run_with(feeds.net.clone(), units::<deskshell_net::State>)
                .map(|()| Message::Bars(Event::Net)),
            Subscription::run_with(feeds.notify.clone(), units::<NotifyState>)
                .map(|()| Message::Bars(Event::Notify)),
            Subscription::run_with(feeds.urgent.clone(), super::urgent_notices)
                .map(|address| Message::Bars(Event::Urgent(address))),
            Subscription::run_with(feeds.apps.clone(), units::<Arc<Snapshot>>)
                .map(|()| Message::Bars(Event::Apps)),
            Subscription::run_with(feeds.mic.clone(), units::<deskshell_media::Mic>)
                .map(|()| Message::Bars(Event::InUse)),
            Subscription::run_with(
                feeds.camera.clone(),
                units::<deskshell_system::Camera>,
            )
            .map(|()| Message::Bars(Event::InUse)),
            Subscription::run_with(feeds.recording.clone(), units::<Option<Running>>)
                .map(|()| Message::Bars(Event::Recording)),
            Subscription::run_with(feeds.system_effects.clone(), system_effects)
                .map(|effects| Message::Bars(Event::SystemEffects(effects))),
        ];
        subscriptions.extend(framed(&self.bars, &self.bar.osd_popups).map(frames));
        let shown = self.bars.iter().any(|surface| {
            surface
                .monitor
                .as_deref()
                .and_then(|monitor| self.bar.bars.hypr.monitor(monitor))
                .is_none_or(|monitor| !monitor.tabs.fullscreen_covered)
        });
        if shown && let Some(began) = self.bar.bars.recording.began() {
            subscriptions.push(
                Subscription::run_with(began, bar::recording::seconds)
                    .map(|()| Message::Bars(Event::RecordingTick)),
            );
        }
        if shown && let Some((_, frames)) = &self.bar.links.spectrum {
            subscriptions.push(
                Subscription::run_with(Spectrum(frames.clone()), spectrum_frames)
                    .map(|()| Message::Bars(Event::Spectrum)),
            );
        }
        subscriptions
    }

    pub(super) fn redraw_bars(&mut self) -> Task<Message> {
        let timer = self.bar_exit_timer();
        Task::batch(
            self.bars
                .iter()
                .map(|surface| Self::redraw(surface.id))
                .chain([timer]),
        )
    }

    fn redraw(id: window::Id) -> Task<Message> {
        Task::done(Message::Bar(id, bar::Message::Redraw))
    }

    fn bar_sync_anims(&mut self) -> Task<Message> {
        let redraws = sync_anims(
            &mut self.bars,
            &mut self.bar.bars,
            &self.theme,
            Instant::now(),
        );
        let timer = self.bar_exit_timer();
        Task::batch(
            redraws
                .into_iter()
                .map(Self::redraw)
                .chain([timer]),
        )
    }

    // A covered bar gets no frames, and the last bar can go, so only this timer drops what
    // leaves.
    fn bar_exit_timer(&mut self) -> Task<Message> {
        let next = self
            .bars
            .iter()
            .filter_map(|surface| surface.anim.next_exit())
            .chain(self.bar.bars.next_exit())
            .min();
        let Some(next) = next else {
            return Task::none();
        };
        if self
            .bar
            .exit_timer
            .is_some_and(|timer| timer <= next)
        {
            return Task::none();
        }
        self.bar.exit_timer = Some(next);
        Task::perform(
            async move { tokio::time::sleep_until(next.into()).await },
            move |()| Message::Bars(Event::ExitDue(next)),
        )
    }

    fn bar_exit_due(&mut self, due: Instant) -> Task<Message> {
        if self.bar.exit_timer == Some(due) {
            self.bar.exit_timer = None;
        }
        let now = Instant::now().max(due);
        let mut dropped = self.bar.bars.expire(now);
        for surface in &mut self.bars {
            dropped |= surface.anim.expire(now);
        }
        if dropped {
            Task::batch([self.redraw_bars(), self.bar_sync_anims()])
        } else {
            self.bar_exit_timer()
        }
    }

    pub(super) fn bar_end_exits(&mut self) -> Task<Message> {
        let mut ended = self.bar.bars.end_exits();
        for surface in &mut self.bars {
            ended |= surface.anim.end_exits();
        }
        if ended { Task::batch([self.redraw_bars(), self.bar_sync_anims()]) } else { Task::none() }
    }

    fn bar_frame(&mut self, id: window::Id, at: Instant) -> Task<Message> {
        if let Some(surface) = self
            .bars
            .iter_mut()
            .find(|surface| surface.id == id)
        {
            surface.settle_anim(at);
            return Task::none();
        }
        let Some(index) = self
            .bar
            .osd_popups
            .iter()
            .position(|popup| popup.id == id)
        else {
            return Task::none();
        };
        let popup = &mut self.bar.osd_popups[index];
        popup.anim.settle(at);
        if popup.anim.gone() {
            debug!("the OSD popup faded out");
            self.bar.osd_popups.remove(index);
            return Task::done(Message::RemoveWindow(id));
        }
        Task::none()
    }

    fn bar_max_width(&mut self, id: window::Id, width: f32) -> Task<Message> {
        if self.bar.bars.widths.stale(&self.theme) {
            if let Some(surface) = self
                .bars
                .iter_mut()
                .find(|surface| surface.id == id)
            {
                surface.set_max_width(width);
            }
            return self.bar_sync_anims();
        }
        let place = self.bar.bars.osd_place();
        let Some(surface) = self
            .bars
            .iter_mut()
            .find(|surface| surface.id == id)
        else {
            return Task::none();
        };
        if surface.set_max_width(width) && surface.sync_anim(&self.bar.bars, &place, Instant::now())
        {
            Self::redraw(id)
        } else {
            Task::none()
        }
    }

    fn bar_pill_inset(&mut self, id: window::Id, pill: bar::Pill, edge: f32) -> Task<Message> {
        if let Some(surface) = self
            .bars
            .iter_mut()
            .find(|surface| surface.id == id)
        {
            surface.pill_insets.set(pill, edge);
        }
        let open = self
            .panels
            .current()
            .and_then(|open| super::panel_pill(open.panel));
        if open != Some(pill) {
            return Task::none();
        }
        self.sync_popover_margin()
    }

    pub(super) fn bar_margins_changed(&mut self, before: Margin) -> Task<Message> {
        let margin = bar_margin(&self.theme);
        if margin == before {
            return Task::none();
        }
        let mut tasks = Vec::with_capacity(self.bars.len());
        for surface in &self.bars {
            tasks.push(self.margins.margin(surface.id, margin));
        }
        Task::batch(tasks)
    }

    pub(super) fn bar_event(&mut self, event: Event) -> Task<Message> {
        match event {
            Event::Hypr => self.bar_hypr(),
            Event::Tray => self.bar_tray(),
            Event::Players => {
                let Some((_, receiver)) = &self.bar.links.mpris else {
                    return Task::none();
                };
                let (changed, load, wants, flash, appeared) = {
                    let players = receiver.borrow();
                    let media = &mut self.bar.bars.media;
                    let shown = media.active;
                    let (changed, load) = media.sync_players(&players, Instant::now());
                    let flash = media.sync_title(&players);
                    (
                        changed,
                        load,
                        bar::media::Media::wants_spectrum(&players),
                        flash,
                        !shown && media.active,
                    )
                };
                if wants != self.bar.spectrum_on
                    && let Some((spectrum, _)) = &self.bar.links.spectrum
                {
                    self.bar.spectrum_on = wants;
                    spectrum.set_enabled(wants);
                }
                let art = match load {
                    Some(load) => Task::future(async move {
                        let url = load.url;
                        let handle = tokio::task::spawn_blocking(move || {
                            bar::media::load_art(&url)
                                .map_err(|err| debug!(url, %err, "media art failed"))
                                .ok()
                        })
                        .await
                        .ok()
                        .flatten();
                        Message::Bars(Event::Art(load.generation, handle))
                    }),
                    None => Task::none(),
                };
                if flash {
                    let now = Instant::now();
                    for surface in &mut self.bars {
                        surface.anim.restart_flash(now);
                    }
                }
                let redraw = if changed || flash { self.redraw_bars() } else { Task::none() };
                let anims = if changed { self.bar_sync_anims() } else { Task::none() };
                let margin = if appeared { self.sync_popover_margin() } else { Task::none() };
                Task::batch([art, redraw, anims, margin])
            }
            Event::Audio => {
                let changed = match &self.bar.links.audio {
                    Some((_, receiver)) => self
                        .bar
                        .bars
                        .status
                        .sync_audio(&receiver.borrow()),
                    None => false,
                };
                if changed { self.redraw_bars() } else { Task::none() }
            }
            Event::Osd(event) => {
                let generation = self.bar.bars.osd.show(&event);
                let place = self.bar_osd_place();
                Task::batch([place, after(osd::HIDE_AFTER, Event::OsdHide(generation))])
            }
            Event::OsdHide(generation) => {
                if self.bar.bars.osd.hide(generation) {
                    self.bar_osd_place()
                } else {
                    Task::none()
                }
            }
            Event::Spectrum => {
                let hypr = &self.bar.bars.hypr;
                let scale = self
                    .bars
                    .iter()
                    .filter_map(|surface| {
                        hypr.monitor(surface.monitor.as_deref()?)?
                            .screen
                    })
                    .fold(1.0, |scale: f32, screen| {
                        scale.max(screen.scale as f32)
                    });
                let changed = match &self.bar.links.spectrum {
                    Some((_, frames)) => self
                        .bar
                        .bars
                        .media
                        .sync_spectrum(&frames.borrow(), scale),
                    None => false,
                };
                if changed { self.redraw_bars() } else { Task::none() }
            }
            Event::Net => {
                let changed = match &self.bar.links.net {
                    Some(receiver) => self
                        .bar
                        .bars
                        .status
                        .sync_net(&receiver.borrow()),
                    None => false,
                };
                if changed { self.redraw_bars() } else { Task::none() }
            }
            Event::Notify => {
                let changed = match &self.bar.notify {
                    Some(receiver) => {
                        let state = receiver.borrow();
                        self.bar
                            .bars
                            .status
                            .sync_notify(state.dnd, state.history.len())
                    }
                    None => false,
                };
                if changed { self.redraw_bars() } else { Task::none() }
            }
            Event::Urgent(address) => {
                let changed = match &self.hypr_state {
                    Some(receiver) => self
                        .bar
                        .bars
                        .hypr
                        .urgent(Address(address), &receiver.borrow()),
                    None => false,
                };
                if changed { self.redraw_bars() } else { Task::none() }
            }
            Event::Apps => self.bar_apps(),
            Event::InUse => self.bar_in_use(),
            Event::Recording => {
                let began = self
                    .bar
                    .links
                    .recording
                    .as_ref()
                    .and_then(|running| {
                        running
                            .borrow()
                            .map(|running| running.began)
                    });
                if self
                    .bar
                    .bars
                    .recording
                    .set(began, Instant::now())
                {
                    self.redraw_bars()
                } else {
                    Task::none()
                }
            }
            Event::RecordingTick => {
                if self
                    .bar
                    .bars
                    .recording
                    .tick(Instant::now())
                {
                    self.redraw_bars()
                } else {
                    Task::none()
                }
            }
            Event::SystemEffects(effects) => {
                let mut task = Task::none();
                for effect in effects {
                    match effect {
                        SystemEffect::RefreshMonitors => match &self.store {
                            Some(store) => store.refresh_monitors(),
                            None => debug!("no Hyprland, the monitors stay as they are"),
                        },
                        SystemEffect::Notify { summary, body, critical } => {
                            self.send_notify(NotifyCommand::Post(system_post(
                                summary, body, critical,
                            )));
                        }
                        SystemEffect::Alarm { summary, body, sound } => {
                            self.send_notify(NotifyCommand::PostWith(
                                system_post(summary, body, true),
                                Extra { through_dnd: true, ..Extra::default() },
                            ));
                            if sound {
                                task = Task::batch([task, self.play(Sound::Alert)]);
                            }
                        }
                        SystemEffect::AlarmAtUnlock { summary, body } => {
                            let alarm = SystemEffect::Alarm { summary, body, sound: false };
                            task = Task::batch([
                                task,
                                at_unlock(deskshell_wl::lock::wait_unlocked, alarm),
                            ]);
                        }
                        SystemEffect::Popup { icon, text } => {
                            if self.bar.bars.covered() {
                                let generation = self.bar.bars.osd.show_text(icon, text);
                                task = Task::batch([
                                    task,
                                    self.bar_osd_place(),
                                    after(osd::HIDE_AFTER, Event::OsdHide(generation)),
                                ]);
                            }
                        }
                    }
                }
                task
            }
            Event::Art(generation, handle) => {
                if self
                    .bar
                    .bars
                    .media
                    .art_loaded(generation, handle)
                {
                    self.redraw_bars()
                } else {
                    Task::none()
                }
            }
            Event::TrayIcons(generation, loaded) => {
                if self
                    .bar
                    .bars
                    .tray
                    .loaded(generation, loaded)
                {
                    self.redraw_bars()
                } else {
                    Task::none()
                }
            }
            Event::AppIcon(generation, name, handle) => {
                if self
                    .bar
                    .bars
                    .icons
                    .loaded(generation, name, handle)
                {
                    self.redraw_bars()
                } else {
                    Task::none()
                }
            }
            Event::Avatar(handle) => {
                if handle.is_none() {
                    debug!("no avatar, the launcher button shows a glyph");
                }
                self.bar.bars.avatar = handle;
                self.redraw_bars()
            }
            Event::TipDue(generation) => self.bar_tip_due(generation),
            Event::ExitDue(due) => self.bar_exit_due(due),
            Event::MenuIcons(loaded) => match &mut self.bar.menu {
                Some(surface) => {
                    if surface.view.icons_loaded(loaded) {
                        Self::redraw(surface.id)
                    } else {
                        Task::none()
                    }
                }
                None => Task::none(),
            },
        }
    }

    fn bar_hypr(&mut self) -> Task<Message> {
        let Some(receiver) = &self.hypr_state else {
            return Task::none();
        };
        let global = {
            let state = receiver.borrow();
            self.bar
                .bars
                .hypr
                .sync(&state, &self.apps.index)
        };
        let mut tasks = Vec::with_capacity(self.bars.len() + 2);
        for surface in &self.bars {
            let changed = surface
                .monitor
                .as_deref()
                .is_some_and(|monitor| {
                    self.bar
                        .bars
                        .hypr
                        .monitor_changed(monitor)
                });
            if global || changed {
                tasks.push(Self::redraw(surface.id));
            }
        }
        tasks.push(self.bar_app_icons());
        if self.bar.bars.osd.showing {
            tasks.push(self.bar_osd_place());
        }
        tasks.push(self.bar_forget_gone_hover());
        tasks.push(self.bar_sync_anims());
        Task::batch(tasks)
    }

    // A chip whose window closed under the pointer gets no leave event, so its hover and tooltip
    // go here.
    fn bar_forget_gone_hover(&mut self) -> Task<Message> {
        let hypr = &self.bar.bars.hypr;
        let in_use_empty = self.bar.bars.in_use.is_empty();
        let gone = |monitor: Option<&str>, target: bar::Hover| match target {
            bar::Hover::Chip(address) => monitor
                .and_then(|monitor| hypr.monitor(monitor))
                .is_none_or(|tabs| tabs.chip(address).is_none()),
            bar::Hover::Stack => monitor
                .and_then(|monitor| hypr.monitor(monitor))
                .is_none_or(|tabs| !tabs.tabs.show_stack()),
            bar::Hover::InUse => in_use_empty,
        };
        let mut tasks = Vec::new();
        for surface in &mut self.bars {
            if let Some(target) = surface.hovered
                && gone(surface.monitor.as_deref(), target)
            {
                surface.hovered = None;
                tasks.push(Self::redraw(surface.id));
            }
        }
        let tip_gone = self
            .bar
            .bars
            .tip
            .as_ref()
            .is_some_and(|tip| {
                let monitor = self
                    .bars
                    .iter()
                    .find(|surface| surface.id == tip.bar)
                    .and_then(|surface| surface.monitor.as_deref());
                gone(monitor, tip.target)
            });
        if tip_gone {
            self.bar.bars.tip = None;
            self.bar.bars.hide_tip();
            tasks.push(self.bar_close_tooltip());
        }
        Task::batch(tasks)
    }

    fn bar_app_icons(&mut self) -> Task<Message> {
        let names = self.bar.bars.icon_loads();
        let Some(theme) = self.bar.bars.icons.theme().cloned() else {
            return Task::none();
        };
        if names.is_empty() {
            return Task::none();
        }
        let generation = self.bar.bars.icons.generation();
        Task::batch(names.into_iter().map(|name| {
            let theme = Arc::clone(&theme);
            Task::future(async move {
                let lookup = name.clone();
                let handle =
                    tokio::task::spawn_blocking(move || bar::resolve_app_icon(&theme, &lookup))
                        .await
                        .ok()
                        .flatten();
                Message::Bars(Event::AppIcon(generation, name, handle))
            })
        }))
    }

    // The tooltip closes when the names change, since its width was measured for the old ones.
    fn bar_in_use(&mut self) -> Task<Message> {
        use crate::in_use::{Namer, PIPEWIRE, UNKNOWN, push_unique};
        use deskshell_system::CameraUser;

        let hypr = self
            .hypr_state
            .as_ref()
            .map(watch::Receiver::borrow);
        let windows = hypr
            .as_ref()
            .map_or(&[][..], |state| state.windows.as_slice());
        let mut namer = Namer::new(Path::new("/proc"), windows, &self.apps.index);
        let mut mic = Vec::new();
        if let Some(receiver) = &self.bar.links.mic {
            for user in &receiver.borrow().users {
                let name = match (user.pid, &user.label) {
                    (Some(pid), _) => namer.name(pid),
                    (None, Some(label)) => label.clone(),
                    (None, None) => UNKNOWN.to_owned(),
                };
                push_unique(&mut mic, name);
            }
        }
        let mut camera = Vec::new();
        if let Some(receiver) = &self.bar.links.camera {
            for user in &receiver.borrow().users {
                let name = match user {
                    CameraUser::Process(pid) => namer.name(*pid),
                    CameraUser::PipeWire => PIPEWIRE.to_owned(),
                    CameraUser::Unknown => UNKNOWN.to_owned(),
                };
                push_unique(&mut camera, name);
            }
        }
        drop(namer);
        drop(hypr);
        if !self
            .bar
            .bars
            .in_use
            .set(mic, camera, Instant::now())
        {
            return Task::none();
        }
        debug!(
            mic = self.bar.bars.in_use.mic_text(),
            camera = self.bar.bars.in_use.camera_text(),
            "mic and camera users"
        );
        let close = if self
            .bar
            .tooltip
            .as_ref()
            .is_some_and(|tip| matches!(tip.content, TipContent::InUse))
        {
            self.bar.bars.hide_tip();
            self.bar_close_tooltip()
        } else {
            Task::none()
        };
        Task::batch([close, self.bar_forget_gone_hover(), self.redraw_bars()])
    }

    fn bar_apps(&mut self) -> Task<Message> {
        let Some(receiver) = &self.bar.apps else {
            return Task::none();
        };
        let snapshot = Arc::clone(&receiver.borrow());
        // The shell's own apps subscription may deliver this snapshot later, and the tabs
        // resolve icon names through `self.apps`, so take it now.
        self.apps = Arc::clone(&snapshot);
        if !self
            .bar
            .bars
            .icons
            .set_theme(snapshot.icons.as_ref())
        {
            return self.bar_hypr();
        }
        let loads = self.bar.bars.tray.theme_changed();
        Task::batch([self.bar_tray_icons(loads), self.bar_hypr()])
    }

    fn bar_tray_icons(&self, loads: Vec<bar::tray::IconLoad>) -> Task<Message> {
        if loads.is_empty() {
            return Task::none();
        }
        let theme = self.bar.bars.icons.theme().cloned();
        let generation = self.bar.bars.tray.generation();
        Task::future(async move {
            let loaded = tokio::task::spawn_blocking(move || {
                loads
                    .into_iter()
                    .map(|load| {
                        let handle = bar::tray::resolve(&load, theme.as_deref());
                        (load.key, handle)
                    })
                    .collect()
            })
            .await
            .unwrap_or_default();
            Message::Bars(Event::TrayIcons(generation, loaded))
        })
    }

    fn bar_tray(&mut self) -> Task<Message> {
        let Some((_, receiver)) = &self.bar.links.tray else {
            return Task::none();
        };
        let (changed, loads, menu) = {
            let state = receiver.borrow();
            let (changed, loads) = self
                .bar
                .bars
                .tray
                .sync(&state.items, Instant::now());
            (changed, loads, state.menu.clone())
        };
        let icons = self.bar_tray_icons(loads);
        let redraw = if changed { self.redraw_bars() } else { Task::none() };
        let menu = self.bar_menu_state(menu);
        Task::batch([icons, redraw, menu])
    }

    fn bar_menu_state(&mut self, menu: Option<Arc<deskshell_tray::Menu>>) -> Task<Message> {
        match (menu, &mut self.bar.menu) {
            (Some(menu), Some(surface)) if menu.item == surface.view.menu.item => {
                if Arc::ptr_eq(&menu, &surface.view.menu) {
                    return Task::none();
                }
                surface.view.replace(menu);
                self.bar_menu_changed()
            }
            (Some(menu), _) => {
                let anchor = self
                    .bar
                    .anchor
                    .take()
                    .filter(|anchor| anchor.item == menu.item);
                match anchor {
                    Some(anchor) => {
                        let close = self.bar_close_menu_surface();
                        Task::batch([close, self.bar_open_menu(menu, &anchor)])
                    }
                    None => Task::none(),
                }
            }
            (None, Some(_)) => self.bar_close_menu_surface(),
            (None, None) => Task::none(),
        }
    }

    fn menu_size(&self, view: &menu::MenuView) -> (u32, u32) {
        let theme = &self.theme;
        let (width, height) = view.size(|label| {
            bar::text_width(
                theme,
                label,
                menu::LABEL_SIZE,
                iced::font::Weight::Normal,
            )
        });
        (width as u32, height as u32)
    }

    fn bar_top(&self) -> i32 {
        self.theme.sizes.bar_margin_top.round() as i32
    }

    // A theme reload does not resize live bars, so this counts the height each was made with.
    pub(super) fn bar_bottom(&self, output: Option<u32>) -> i32 {
        let height = self
            .bars
            .iter()
            .filter(|surface| output.is_none_or(|output| surface.output == output))
            .map(|surface| surface.height)
            .max()
            .unwrap_or_else(|| super::px(self.theme.sizes.bar_height));
        self.bar_top() + height as i32
    }

    fn output_width(&self, output: u32) -> Option<i32> {
        self.outputs
            .iter()
            .find(|known| known.id == output)
            .and_then(|known| known.logical)
            .map(|(width, _)| width)
    }

    fn bar_open_menu(
        &mut self,
        menu: Arc<deskshell_tray::Menu>,
        anchor: &MenuAnchor,
    ) -> Task<Message> {
        if self.auth_refuses_menu() {
            return Task::none();
        }
        let x = anchor.bounds.x;
        let Some(bar) = self
            .bars
            .iter_mut()
            .find(|surface| surface.id == anchor.bar)
        else {
            return Task::none();
        };
        let output = bar.output;
        bar.menu = Some(bar::OpenMenu { item: anchor.item.clone(), x });
        let mut view = menu::MenuView::new(menu);
        let size = self.menu_size(&view);
        let left = self.menu_left(output, x, size.0);
        let top = self.bar_bottom(Some(output));
        let loads = view.icon_loads();
        let id = window::Id::unique();
        info!(item = view.menu.item, "tray menu opens");
        let close_panel = match self
            .panels
            .current()
            .map(|open| open.id)
        {
            Some(open) => match self.panels.dismiss(open) {
                Some(open) => self.close_panel(open),
                None => Task::none(),
            },
            None => Task::none(),
        };
        self.bar.menu = Some(MenuSurface { id, output, view, size, top, left });
        let settings = NewLayerShellSettings {
            size: LayerSize::px(size.0, size.1),
            layer: Layer::Top,
            anchor: Anchor::Top | Anchor::Left,
            exclusive_zone: Some(-1),
            margin: Some(Margin { top, right: 0, bottom: 0, left }),
            keyboard_interactivity: KeyboardInteractivity::OnDemand,
            output_option: OutputOption::GlobalName(output),
            namespace: Some(String::from(menu::NAMESPACE)),
            blur_option: BlurOption::FullRegion,
            ..NewLayerShellSettings::default()
        };
        Task::batch([
            close_panel,
            self.margins.hold(
                id,
                Task::done(Message::NewLayerShell { settings, id }),
            ),
            self.bar_menu_icons(loads),
            // The icon can have moved since the click. Then the next frame reports it.
            Self::redraw(anchor.bar),
        ])
    }

    fn menu_left(&self, output: u32, x: f32, width: u32) -> i32 {
        let left = bar_side(&self.theme) + x.round() as i32;
        match self.output_width(output) {
            Some(output) => left.min(output - width as i32).max(0),
            None => left,
        }
    }

    fn bar_menu_place(&mut self, id: window::Id, x: f32) -> Task<Message> {
        let Some(open) = self
            .bars
            .iter_mut()
            .find(|surface| surface.id == id)
            .and_then(|surface| surface.menu.as_mut())
        else {
            return Task::none();
        };
        open.x = x;
        let Some((output, width)) = self
            .bar
            .menu
            .as_ref()
            .map(|menu| (menu.output, menu.size.0))
        else {
            return Task::none();
        };
        let left = self.menu_left(output, x, width);
        let Some(menu) = self
            .bar
            .menu
            .as_mut()
            .filter(|menu| menu.left != left)
        else {
            return Task::none();
        };
        menu.left = left;
        let margin = Margin { top: menu.top, right: 0, bottom: 0, left };
        self.margins.margin(menu.id, margin)
    }

    pub(super) fn bar_sync_menu_margin(&mut self) -> Task<Message> {
        let Some(output) = self
            .bar
            .menu
            .as_ref()
            .map(|surface| surface.output)
        else {
            return Task::none();
        };
        let top = self.bar_bottom(Some(output));
        let Some(surface) = self
            .bar
            .menu
            .as_mut()
            .filter(|surface| surface.top != top)
        else {
            return Task::none();
        };
        surface.top = top;
        let margin = Margin { top, right: 0, bottom: 0, left: surface.left };
        self.margins.margin(surface.id, margin)
    }

    fn bar_menu_icons(&self, loads: Vec<menu::IconLoad>) -> Task<Message> {
        if loads.is_empty() {
            return Task::none();
        }
        let theme = self.bar.bars.icons.theme().cloned();
        Task::future(async move {
            let loaded = tokio::task::spawn_blocking(move || {
                loads
                    .iter()
                    .map(|load| (load.id, menu::resolve(load, theme.as_deref())))
                    .collect()
            })
            .await
            .unwrap_or_default();
            Message::Bars(Event::MenuIcons(loaded))
        })
    }

    fn bar_menu_changed(&mut self) -> Task<Message> {
        let Some(surface) = &self.bar.menu else {
            return Task::none();
        };
        let size = self.menu_size(&surface.view);
        let output_width = self.output_width(surface.output);
        let Some(surface) = &mut self.bar.menu else {
            return Task::none();
        };
        let loads = surface.view.icon_loads();
        let id = surface.id;
        let mut tasks = Vec::with_capacity(4);
        if size != surface.size {
            surface.size = size;
            let mut margin = None;
            if let Some(width) = output_width {
                let left = surface
                    .left
                    .min(width - size.0 as i32)
                    .max(0);
                if left != surface.left {
                    surface.left = left;
                    margin = Some(Margin { top: surface.top, right: 0, bottom: 0, left });
                }
            }
            tasks.push(self.margins.place(
                id,
                Anchor::Top | Anchor::Left,
                LayerSize::px(size.0, size.1),
                margin,
            ));
        }
        tasks.push(Self::redraw(id));
        tasks.push(self.bar_menu_icons(loads));
        Task::batch(tasks)
    }

    fn take_menu(&mut self) -> Option<MenuSurface> {
        for surface in &mut self.bars {
            surface.menu = None;
        }
        self.bar.menu.take()
    }

    fn bar_close_menu_surface(&mut self) -> Task<Message> {
        let Some(surface) = self.take_menu() else {
            return Task::none();
        };
        info!("tray menu closes");
        // The menu and a popover never show together, so a grab held now is the menu's.
        self.release_grab();
        self.margins.close(surface.id)
    }

    pub(super) fn bar_dismiss_menu(&mut self) -> Task<Message> {
        if self.bar.menu.is_none() {
            return Task::none();
        }
        self.send_tray(deskshell_tray::Command::CloseMenu);
        self.bar_close_menu_surface()
    }

    pub(super) fn bar_is_menu(&self, id: window::Id) -> bool {
        self.bar
            .menu
            .as_ref()
            .is_some_and(|surface| surface.id == id)
    }

    pub(super) fn bar_wants_grab(&self, id: window::Id) -> bool {
        self.bar_is_menu(id)
    }

    pub(super) fn bar_grab_cleared(&mut self) -> Task<Message> {
        if self.bar.menu.is_some() {
            info!("outside click, closing the tray menu");
        }
        self.bar_dismiss_menu()
    }

    pub(super) fn bar_menu_message(
        &mut self,
        id: window::Id,
        message: menu::Message,
    ) -> Task<Message> {
        let Some(surface) = self
            .bar
            .menu
            .as_mut()
            .filter(|surface| surface.id == id)
        else {
            return Task::none();
        };
        match surface.view.update(message) {
            menu::Outcome::None => Task::none(),
            menu::Outcome::Command(command) => {
                self.send_tray(command);
                self.bar_menu_changed()
            }
            menu::Outcome::Close(command) => {
                self.send_tray(command);
                self.bar_close_menu_surface()
            }
        }
    }

    fn send_tray(&self, command: deskshell_tray::Command) {
        match &self.bar.links.tray {
            Some((commands, _)) => {
                let _ = commands.send(command);
            }
            None => debug!(?command, "no tray, dropped"),
        }
    }

    pub(super) fn bar_message(&mut self, id: window::Id, message: bar::Message) -> Task<Message> {
        match message {
            bar::Message::Redraw => return Task::none(),
            bar::Message::Frame(at) => return self.bar_frame(id, at),
            bar::Message::MaxWidth(width) => return self.bar_max_width(id, width),
            bar::Message::PillInset(pill, edge) => return self.bar_pill_inset(id, pill, edge),
            bar::Message::MenuPlace(x) => return self.bar_menu_place(id, x),
            bar::Message::TipPlace(target, x) => {
                return if self.bar.bars.move_tip(id, target, x) {
                    self.bar_place_tooltip(id, target, x)
                } else {
                    Task::none()
                };
            }
            _ => {}
        }
        let Some(surface) = self
            .bars
            .iter_mut()
            .find(|surface| surface.id == id)
        else {
            return Task::none();
        };
        let output = surface.output;
        let monitor = surface.monitor.as_deref();
        match &message {
            bar::Message::Hover(target, entered, bounds) => {
                let hovered = Some(*target);
                if *entered {
                    surface.hovered = hovered;
                } else if surface.hovered == hovered {
                    surface.hovered = None;
                }
                let place = self.bar.bars.osd_place();
                surface.sync_anim(&self.bar.bars, &place, Instant::now());
                let due = self
                    .bar
                    .bars
                    .hover(id, *target, *entered, *bounds);
                let ours = self
                    .bar
                    .tooltip
                    .as_ref()
                    .is_some_and(|tip| tip.bar == id && tip.target == *target);
                let close = if ours && !*entered { self.bar_close_tooltip() } else { Task::none() };
                let start = due.map_or_else(Task::none, |generation| {
                    after(bar::TIP_DELAY, Event::TipDue(generation))
                });
                return Task::batch([close, start]);
            }
            bar::Message::Tab(_) | bar::Message::Stack => {
                self.bar.bars.hide_tip();
            }
            _ => {}
        }
        let closes_tip = matches!(
            message,
            bar::Message::Tab(_) | bar::Message::Stack
        );
        let request = self.bar.bars.update(monitor, message);
        let close_tip = if closes_tip { self.bar_close_tooltip() } else { Task::none() };
        let run = match request {
            Some(request) => self.bar_request(id, output, request),
            None => Task::none(),
        };
        Task::batch([close_tip, run])
    }

    fn bar_request(&mut self, id: window::Id, output: u32, request: Request) -> Task<Message> {
        debug!(?request, "bar request");
        match request {
            Request::Panel(panel) => self.panel_command_on(panel, Op::Toggle, Some(output)),
            Request::Dispatch(lua) => self.dispatches(lua, false),
            Request::StopRecording => {
                let running = self
                    .bar
                    .links
                    .recording
                    .as_ref()
                    .and_then(|running| *running.borrow());
                if let Some(running) = running
                    && let Err(err) = owner::send(running.recorder, Signal::INT, Path::new("/proc"))
                {
                    warn!(%err, "cannot stop the recorder");
                }
                Task::none()
            }
            Request::TrayClick { item, button, bounds } => {
                let opens_menu = self
                    .bar
                    .bars
                    .tray
                    .item(&item)
                    .is_some_and(|tray| {
                        deskshell_tray::click_action(&tray.item, button) == ClickAction::Menu
                            && tray.item.menu.is_some()
                    });
                let close = self.bar_dismiss_menu();
                if opens_menu {
                    self.bar.anchor = Some(MenuAnchor { bar: id, item: item.clone(), bounds });
                }
                let side = self.theme.sizes.bar_margin_side;
                self.send_tray(deskshell_tray::Command::Click {
                    item,
                    button,
                    x: (side + bounds.x).round() as i32,
                    y: self.theme.sizes.bar_height.round() as i32,
                });
                close
            }
            Request::Tray(command) => {
                self.send_tray(command);
                Task::none()
            }
            Request::Media(command) => {
                match &self.bar.links.mpris {
                    Some((commands, _)) => {
                        let _ = commands.send(command);
                    }
                    None => debug!(?command, "no MPRIS, dropped"),
                }
                Task::none()
            }
            Request::Audio(command) => {
                match &self.bar.links.audio {
                    Some((commands, _)) => {
                        let _ = commands.send(command);
                    }
                    None => debug!(?command, "no audio, dropped"),
                }
                Task::none()
            }
            Request::Notify(command) => {
                self.send_notify(command);
                Task::none()
            }
        }
    }

    pub(super) fn bar_highlights(&mut self) -> Task<Message> {
        let open = self
            .panels
            .current()
            .map(|open| (open.panel, open.output));
        let mut tasks = Vec::new();
        for surface in &self.bars {
            let highlight = Highlight::of(
                open.filter(|(_, output)| *output == Some(surface.output))
                    .map(|(panel, _)| panel),
            );
            match self
                .bar
                .highlights
                .iter_mut()
                .find(|(id, _)| *id == surface.id)
            {
                Some((_, known)) if *known == highlight => {}
                Some((_, known)) => {
                    *known = highlight;
                    tasks.push(Self::redraw(surface.id));
                }
                None => {
                    self.bar
                        .highlights
                        .push((surface.id, highlight));
                    tasks.push(Self::redraw(surface.id));
                }
            }
        }
        Task::batch(tasks)
    }

    fn highlight(&self, surface: &Surface) -> Highlight {
        Highlight::of(
            self.panels
                .current()
                .filter(|open| open.output == Some(surface.output))
                .map(|open| open.panel),
        )
    }

    pub(super) fn bar_view(&self, id: window::Id) -> Option<Element<'_, Message>> {
        if let Some(surface) = self
            .bars
            .iter()
            .find(|surface| surface.id == id)
        {
            return Some(
                bar::view(
                    &self.bar.bars,
                    surface,
                    &self.theme,
                    self.highlight(surface),
                )
                .map(move |message| Message::Bar(id, message)),
            );
        }
        if let Some(tip) = self
            .bar
            .tooltip
            .as_ref()
            .filter(|tip| tip.id == id)
        {
            return Some(match &tip.content {
                TipContent::Tab { title, title_thai, detail } => {
                    tabs::tooltip(title, *title_thai, detail, &self.theme)
                }
                TipContent::InUse => bar::in_use::tooltip(&self.bar.bars.in_use, &self.theme),
            });
        }
        if let Some(popup) = self
            .bar
            .osd_popups
            .iter()
            .find(|popup| popup.id == id)
        {
            return Some(tabs::popup(
                &self.bar.bars.osd,
                &self.theme,
                popup.anim.opacity(),
                popup.anim.level(),
            ));
        }
        if let Some(surface) = self
            .bar
            .menu
            .as_ref()
            .filter(|surface| surface.id == id)
        {
            return Some(
                menu::view(&surface.view, &self.theme)
                    .map(move |message| Message::TrayMenu(id, message)),
            );
        }
        None
    }

    fn bar_tip_due(&mut self, generation: u64) -> Task<Message> {
        let Some(tip) = self.bar.bars.tip.clone() else {
            return Task::none();
        };
        let Some(surface) = self
            .bars
            .iter()
            .find(|surface| surface.id == tip.bar)
        else {
            return Task::none();
        };
        let output = surface.output;
        let monitor = surface.monitor.as_deref();
        let osd_here = monitor.is_some_and(|monitor| self.bar.bars.osd_in_pill(monitor));
        if self
            .bar
            .bars
            .tip_due(generation, osd_here)
            .is_none()
        {
            return Task::none();
        }
        let (width, edge, content) = if tip.target == bar::Hover::InUse {
            if self.bar.bars.in_use.is_empty() {
                return Task::none();
            }
            let width = bar::in_use::tip_width(&self.theme, &self.bar.bars.in_use);
            (width, bar::in_use::EDGE as i32, TipContent::InUse)
        } else {
            let Some((title, detail)) = monitor.and_then(|monitor| {
                self.bar
                    .bars
                    .tip_texts(monitor, tip.target)
            }) else {
                return Task::none();
            };
            let width = bar::tip_width(&self.theme, title, detail);
            let title_thai = deskshell_ui::text::has_thai(title);
            let content =
                TipContent::Tab { title: title.to_owned(), title_thai, detail: detail.to_owned() };
            (width, 0, content)
        };
        let bar::Tip { bar, target, x } = tip;
        if self
            .bar
            .tooltip
            .as_ref()
            .is_some_and(|open| {
                (open.bar, open.target, open.width) == (bar, target, width)
                    && open.content == content
            })
        {
            return self.bar_place_tooltip(bar, target, x);
        }
        let margin = self.tip_margin(output, x, width, edge);
        let close = self.bar_close_tooltip();
        let id = window::Id::unique();
        debug!(?target, "tooltip opens");
        self.bar.tooltip =
            Some(TipSurface { id, bar, target, output, content, width, edge, margin });
        let settings = NewLayerShellSettings {
            size: LayerSize::px(width as u32, tabs::TIP_HEIGHT),
            layer: Layer::Top,
            anchor: Anchor::Top | Anchor::Left,
            exclusive_zone: Some(-1),
            margin: Some(margin),
            keyboard_interactivity: KeyboardInteractivity::None,
            output_option: OutputOption::GlobalName(output),
            events_transparent: true,
            namespace: Some(String::from(TOOLTIP_NAMESPACE)),
            blur_option: BlurOption::FullRegion,
        };
        Task::batch([
            close,
            self.margins.hold(
                id,
                Task::done(Message::NewLayerShell { settings, id }),
            ),
        ])
    }

    fn tip_margin(&self, output: u32, x: f32, width: f32, edge: i32) -> Margin {
        let side = self.theme.sizes.bar_margin_side;
        let mut left = (side + x - width / 2.0).round() as i32;
        if let Some(output_width) = self.output_width(output) {
            left = left
                .min(output_width - width as i32 - edge)
                .max(edge);
        }
        // The tabs pill sits in the vertical middle of the bar.
        let pill_bottom = self.bar_top() as f32
            + (self.theme.sizes.bar_height + self.theme.sizes.bar_pill_height) / 2.0;
        let top = (pill_bottom + tabs::TIP_GAP).round() as i32;
        Margin { top, right: 0, bottom: 0, left }
    }

    fn bar_place_tooltip(&mut self, bar: window::Id, target: bar::Hover, x: f32) -> Task<Message> {
        let Some(margin) = self
            .bar
            .tooltip
            .as_ref()
            .filter(|tip| tip.bar == bar && tip.target == target)
            .map(|tip| self.tip_margin(tip.output, x, tip.width, tip.edge))
        else {
            return Task::none();
        };
        match &mut self.bar.tooltip {
            Some(tip) if tip.margin != margin => {
                tip.margin = margin;
                self.margins.margin(tip.id, margin)
            }
            _ => Task::none(),
        }
    }

    pub(super) fn bar_cancel_tooltip(&mut self) -> Task<Message> {
        self.bar.bars.hide_tip();
        self.bar_close_tooltip()
    }

    fn bar_close_tooltip(&mut self) -> Task<Message> {
        match self.bar.tooltip.take() {
            Some(tip) => self.margins.close(tip.id),
            None => Task::none(),
        }
    }

    fn bar_osd_place(&mut self) -> Task<Message> {
        let place = self.bar.bars.osd_place();
        let mut tasks = Vec::with_capacity(4);
        if let Some(focused) = self.bar.bars.hypr.focused() {
            for surface in &self.bars {
                if surface.monitor.as_deref() == Some(focused.name.as_str()) {
                    tasks.push(Self::redraw(surface.id));
                }
            }
        }
        if matches!(place, osd::Place::Pill(_)) {
            tasks.push(self.bar_close_tooltip());
        }
        let shown = match &place {
            osd::Place::Popup(monitor) => Some(crate::panels::choose_output(
                Some(monitor),
                self.outputs
                    .iter()
                    .map(|output| (output.id, output.name.as_deref())),
            )),
            osd::Place::Pill(_) | osd::Place::Hidden => None,
        };
        let now = Instant::now();
        let level = self.bar.bars.osd.level;
        for popup in &mut self.bar.osd_popups {
            if shown == Some(popup.output) {
                popup.anim.show(level, now);
                tasks.push(Self::redraw(popup.id));
            } else if popup.anim.shown() {
                popup.anim.hide(now);
                tasks.push(Self::redraw(popup.id));
            }
        }
        tasks.extend(
            self.bar
                .osd_popups
                .extract_if(.., |popup| popup.anim.gone())
                .map(|popup| Task::done(Message::RemoveWindow(popup.id))),
        );
        if let Some(output) = shown
            && !self
                .bar
                .osd_popups
                .iter()
                .any(|popup| popup.output == output)
        {
            let id = window::Id::unique();
            self.bar
                .osd_popups
                .push(OsdSurface { id, output, anim: anim::Popup::new(level, now) });
            tasks.push(Task::done(Message::NewLayerShell {
                settings: osd_settings(output, self.bar_top() - 6 + osd::POPUP_TOP),
                id,
            }));
        }
        tasks.push(self.bar_sync_anims());
        Task::batch(tasks)
    }

    pub(super) fn toggle_keep_awake(&mut self) -> Task<Message> {
        let on = !self.bar.bars.keep_awake;
        self.bar.bars.keep_awake = on;
        info!(on, "keep awake");
        let inhibitor = self
            .bar
            .inhibitor
            .get_or_insert_with(deskshell_wl::IdleInhibitor::new);
        inhibitor.set(on);
        Task::batch([self.redraw_bars(), self.hub_redraw()])
    }

    pub(super) fn bar_media_call(&self, call: deskshell_ipc::Media) {
        use deskshell_media::mpris::Command as MprisCommand;
        let command = match call {
            deskshell_ipc::Media::PlayPause => MprisCommand::PlayPause,
            deskshell_ipc::Media::Pause => MprisCommand::Pause,
            deskshell_ipc::Media::Next => MprisCommand::Next,
            deskshell_ipc::Media::Previous => MprisCommand::Previous,
            deskshell_ipc::Media::Toggle
            | deskshell_ipc::Media::Show
            | deskshell_ipc::Media::Hide => return,
        };
        match &self.bar.links.mpris {
            Some((commands, _)) => {
                let _ = commands.send(command);
            }
            None => debug!(?command, "no MPRIS, dropped"),
        }
    }

    pub(super) fn bar_refresh_updates(&self) {
        match &self.bar.links.system {
            Some((commands, _)) => {
                let _ = commands.send(deskshell_system::Command::RefreshUpdates);
            }
            None => debug!("no system service, the update check is dropped"),
        }
    }

    pub(super) fn bar_display_call(&self, call: deskshell_ipc::Display) {
        let command = match call {
            deskshell_ipc::Display::ToggleHdr => deskshell_system::Command::ToggleHdr,
            deskshell_ipc::Display::ToggleVrr => deskshell_system::Command::ToggleVrr,
            deskshell_ipc::Display::ToggleNightLight => deskshell_system::Command::ToggleNightLight,
        };
        match &self.bar.links.system {
            Some((commands, _)) => {
                let _ = commands.send(command);
            }
            None => debug!(
                ?call,
                "no system service, the display call is dropped"
            ),
        }
    }

    pub(super) fn bar_cpu_power_call(&self, call: deskshell_ipc::CpuPower) {
        use deskshell_ipc::{CpuPower, CpuPowerMode};
        use deskshell_system::{Command, PowerMode};
        let command = match call {
            CpuPower::Cycle => Command::CycleCpuMode,
            CpuPower::Details => Command::ShowCpuDetails,
            CpuPower::Set(mode) => Command::SetCpuMode(match mode {
                CpuPowerMode::Eco => PowerMode::Eco,
                CpuPowerMode::Balanced => PowerMode::Balanced,
                CpuPowerMode::Performance => PowerMode::Performance,
            }),
        };
        match &self.bar.links.system {
            Some((commands, _)) => {
                let _ = commands.send(command);
            }
            None => debug!(
                ?call,
                "no system service, the cpupower call is dropped"
            ),
        }
    }

    pub(super) fn bar_isolation_call(&self, call: deskshell_ipc::Isolation) {
        use deskshell_ipc::Isolation;
        use deskshell_system::Command;
        let command = match call {
            Isolation::Toggle => Command::ToggleIsolation,
            Isolation::On => Command::SetIsolation(true),
            Isolation::Off => Command::SetIsolation(false),
        };
        match &self.bar.links.system {
            Some((commands, _)) => {
                let _ = commands.send(command);
            }
            None => debug!(
                ?call,
                "no system service, the isolation call is dropped"
            ),
        }
    }

    pub(super) fn bar_output_removed(&mut self, output: u32) -> Task<Message> {
        let tooltip = if self
            .bar
            .tooltip
            .as_ref()
            .is_some_and(|tip| tip.output == output)
        {
            self.bar_close_tooltip()
        } else {
            Task::none()
        };
        self.bar
            .osd_popups
            .retain(|popup| popup.output != Some(output));
        let mut close = Task::none();
        if let Some(menu) = self
            .bar
            .menu
            .take_if(|surface| surface.output == output)
        {
            close = self.margins.close(menu.id);
            self.send_tray(deskshell_tray::Command::CloseMenu);
        }
        self.bar.highlights.retain(|(id, _)| {
            self.bars
                .iter()
                .any(|surface| surface.id == *id)
        });
        Task::batch([tooltip, close])
    }

    pub(super) fn bar_closed(&mut self, id: window::Id) {
        if self
            .bar
            .tooltip
            .as_ref()
            .is_some_and(|tip| tip.id == id)
        {
            self.bar.tooltip = None;
        }
        self.bar
            .osd_popups
            .retain(|popup| popup.id != id);
        if self.bar_is_menu(id) {
            self.take_menu();
            self.send_tray(deskshell_tray::Command::CloseMenu);
        }
    }

    pub(super) fn bar_minute(&mut self) -> Task<Message> {
        if self
            .bar
            .bars
            .set_time(&ZonedDateTime::now())
        {
            self.redraw_bars()
        } else {
            Task::none()
        }
    }

    pub(super) fn open_bar(&mut self, output: u32) -> Task<Message> {
        let id = window::Id::unique();
        let monitor = self
            .outputs
            .iter()
            .find(|known| known.id == output)
            .and_then(|known| known.name.clone());
        info!(monitor, "bar opens");
        let mut surface = Surface::new(
            id,
            output,
            monitor,
            super::px(self.theme.sizes.bar_height),
        );
        self.bar.bars.measure(&self.theme);
        let place = self.bar.bars.osd_place();
        surface.sync_anim(&self.bar.bars, &place, Instant::now());
        self.bars.push(surface);
        self.margins.hold(
            id,
            Task::done(Message::NewLayerShell { settings: bar_settings(&self.theme, output), id }),
        )
    }

    pub(super) fn bar_outputs_changed(&mut self) -> Task<Message> {
        let mut tasks = Vec::new();
        for surface in &mut self.bars {
            let name = self
                .outputs
                .iter()
                .find(|known| known.id == surface.output)
                .and_then(|known| known.name.as_deref());
            if surface.monitor.as_deref() != name {
                surface.monitor = name.map(str::to_owned);
                tasks.push(Self::redraw(surface.id));
            }
        }
        tasks.push(self.bar_sync_anims());
        Task::batch(tasks)
    }
}

pub const TOOLTIP_NAMESPACE: &str = "deskshell-bar-tooltip";

pub fn bar_side(theme: &deskshell_ui::Theme) -> i32 {
    super::px(theme.sizes.bar_margin_side) as i32
}

pub fn bar_margin(theme: &deskshell_ui::Theme) -> Margin {
    let side = bar_side(theme);
    Margin { top: theme.sizes.bar_margin_top.round() as i32, right: side, bottom: 0, left: side }
}

pub fn bar_settings(theme: &deskshell_ui::Theme, output: u32) -> NewLayerShellSettings {
    let sizes = &theme.sizes;
    NewLayerShellSettings {
        size: LayerSize::fill_width(super::px(sizes.bar_height)),
        layer: Layer::Top,
        anchor: Anchor::Top | Anchor::Left | Anchor::Right,
        exclusive_zone: Some(sizes.bar_exclusive_zone.round() as i32),
        margin: Some(bar_margin(theme)),
        keyboard_interactivity: KeyboardInteractivity::None,
        output_option: OutputOption::GlobalName(output),
        namespace: Some(String::from(bar::NAMESPACE)),
        blur_option: BlurOption::FullRegion,
        ..NewLayerShellSettings::default()
    }
}

/// Overlay, not Top: stock Hyprland 0.57.2 draws only the fullscreen window while one covers the
/// output, unless an Overlay layer shows. A fullscreen window also hides the Top layers before it.
pub fn osd_settings(output: Option<u32>, top: i32) -> NewLayerShellSettings {
    NewLayerShellSettings {
        size: LayerSize::px(osd::POPUP_WIDTH as u32, osd::POPUP_HEIGHT),
        layer: Layer::Overlay,
        anchor: Anchor::Top,
        exclusive_zone: Some(-1),
        margin: Some(Margin { top, right: 0, bottom: 0, left: 0 }),
        keyboard_interactivity: KeyboardInteractivity::None,
        output_option: output.map_or(OutputOption::Active, OutputOption::GlobalName),
        events_transparent: true,
        namespace: Some(String::from(osd::NAMESPACE)),
        blur_option: BlurOption::FullRegion,
    }
}

fn system_post(summary: String, body: String, critical: bool) -> Post {
    Post {
        owner: String::from("system"),
        app_name: String::from("deskshell"),
        app_icon: String::new(),
        summary,
        body,
        actions: Vec::new(),
        urgency: if critical { Urgency::Critical } else { Urgency::Normal },
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use deskshell_tray::{Menu, MenuEntry};
    use deskshell_ui::anim::clock;
    use deskshell_ui::anim::motion::{self, SHORT};
    use deskshell_ui::theme;
    use iced::advanced::renderer::Headless as _;
    use iced::advanced::subscription;
    use iced::futures::executor::block_on;
    use iced_test::runtime::user_interface::{self, UserInterface};
    use iced_test::runtime::{Action, task::into_stream};

    use super::*;
    use crate::bar::Hover;
    use crate::panels::Panel;
    use crate::shell::Boot;
    use crate::shell::tests::{Change, deliver, holds, one_output};

    fn tray_menu() -> menu::MenuView {
        menu::MenuView::new(Arc::new(Menu {
            item: String::from(":1.5/StatusNotifierItem"),
            icon_theme_path: Vec::new(),
            root: MenuEntry::default(),
        }))
    }

    fn tray_item(key: &str) -> Arc<deskshell_tray::Item> {
        Arc::new(deskshell_tray::Item {
            key: key.to_owned(),
            id: key.to_owned(),
            title: String::new(),
            status: deskshell_tray::Status::Active,
            category: deskshell_tray::Category::ApplicationStatus,
            icon: deskshell_tray::Icon::None,
            attention: deskshell_tray::Icon::None,
            overlay: deskshell_tray::Icon::None,
            tooltip: deskshell_tray::Tooltip::default(),
            item_is_menu: false,
            menu: Some(String::from("/Menu")),
        })
    }

    fn press(button: iced::mouse::Button) -> iced::Event {
        iced::Event::Mouse(iced::mouse::Event::ButtonPressed(button))
    }

    #[test]
    fn a_theme_reload_moves_the_open_tray_menu() {
        let mut shell = Shell::new(Boot::inert());
        let bar = window::Id::unique();
        shell
            .bars
            .push(Surface::new(bar, 1, None, 48));
        let id = window::Id::unique();
        shell.bar.menu = Some(MenuSurface {
            id,
            output: 1,
            view: tray_menu(),
            size: (240, 120),
            top: 54,
            left: 300,
        });
        let mut reload = |change: fn(&mut deskshell_ui::Theme)| {
            let mut theme = shell.theme.clone();
            change(&mut theme);
            let task = shell.update(Message::Theme(theme::Update::Changed(Box::new(
                theme,
            ))));
            deliver(&mut shell, task)
        };
        assert_eq!(
            reload(|theme| theme.sizes.bar_height = 32.0),
            [],
            "the live bar keeps its height"
        );
        let changes = reload(|theme| theme.sizes.bar_margin_top = 24.0);
        assert_eq!(changes.len(), 2, "{changes:?}");
        assert!(changes.contains(&Change::Margin(
            bar,
            Margin { top: 24, right: 10, bottom: 0, left: 10 }
        )));
        assert!(
            changes.contains(&Change::Margin(
                id,
                Margin { top: 24 + 48, right: 0, bottom: 0, left: 300 }
            )),
            "the menu stays flush under the moved bar: {changes:?}"
        );
    }

    #[test]
    fn a_wider_tray_menu_moves_left_with_its_resize() {
        let mut shell = Shell::new(Boot::inert());
        shell
            .outputs
            .push(crate::shell::Output { id: 1, name: None, logical: Some((1920, 1080)) });
        let id = window::Id::unique();
        let view = tray_menu();
        let size = shell.menu_size(&view);
        assert!(size.0 > 1, "{size:?}");
        shell.bar.menu =
            Some(MenuSurface { id, output: 1, view, size: (1, 1), top: 54, left: 1919 });
        let task = shell.bar_menu_changed();
        assert_eq!(
            deliver(&mut shell, task),
            [
                Change::Margin(
                    id,
                    Margin { top: 54, right: 0, bottom: 0, left: 1920 - size.0 as i32 }
                ),
                Change::Size(id, LayerSize::px(size.0, size.1)),
            ],
            "the left correction goes out with the resize, not after it"
        );
    }

    #[test]
    fn an_activated_tray_menu_presents_nothing_new() {
        let mut shell = Shell::new(Boot::inert());
        let id = window::Id::unique();
        let root = MenuEntry {
            children: vec![MenuEntry { id: 7, ..MenuEntry::default() }],
            ..MenuEntry::default()
        };
        let view = menu::MenuView::new(Arc::new(Menu {
            item: String::from(":1.5/StatusNotifierItem"),
            icon_theme_path: Vec::new(),
            root,
        }));
        shell.bar.menu =
            Some(MenuSurface { id, output: 1, view, size: (240, 120), top: 54, left: 300 });
        assert!(!holds(&shell, id));
        let closed = shell.update(Message::TrayMenu(id, menu::Message::Entry(7)));
        assert!(holds(&shell, id));
        assert_eq!(deliver(&mut shell, closed), [Change::Remove(id)]);
    }

    #[test]
    fn a_tray_menu_closed_before_it_exists_still_goes_away() {
        let mut shell = Shell::new(Boot::inert());
        let bar = window::Id::unique();
        shell
            .bars
            .push(Surface::new(bar, 1, None, 48));
        let anchor = MenuAnchor {
            bar,
            item: String::from(":1.5/StatusNotifierItem"),
            bounds: Rectangle::new(
                iced::Point::new(300.0, 0.0),
                iced::Size::new(32.0, 32.0),
            ),
        };
        let created = shell.bar_open_menu(tray_menu().menu, &anchor);
        let id = shell
            .bar
            .menu
            .as_ref()
            .expect("the menu opens")
            .id;
        let closed = shell.bar_dismiss_menu();
        assert_eq!(
            deliver(&mut shell, closed),
            [],
            "no removal before the menu exists"
        );
        assert_eq!(
            deliver(&mut shell, created),
            [Change::Remove(id)],
            "the removal follows the creation"
        );
    }

    #[test]
    fn a_tooltip_closed_before_it_exists_still_goes_away() {
        let closes: [fn(&mut Shell) -> Task<Message>; 2] = [
            |shell| shell.panel_command_on(Panel::Calendar, Op::Show, Some(1)),
            |shell| shell.bar_output_removed(1),
        ];
        for close in closes {
            let (mut shell, bar) = one_output();
            shell.bar.bars.in_use.set(
                vec![String::from("Recorder")],
                Vec::new(),
                Instant::now(),
            );
            let due = shell
                .bar
                .bars
                .hover(bar, Hover::InUse, true, Rectangle::default())
                .expect("a tooltip waits");
            let created = shell.bar_event(Event::TipDue(due));
            let id = shell
                .bar
                .tooltip
                .as_ref()
                .expect("the tooltip opens")
                .id;
            let closed = close(&mut shell);
            assert!(shell.bar.tooltip.is_none());
            assert_eq!(
                deliver(&mut shell, closed),
                [],
                "no removal before the tooltip exists"
            );
            assert_eq!(
                deliver(&mut shell, created),
                [Change::Remove(id)],
                "the removal follows the creation"
            );
        }
    }

    #[test]
    fn bar_surfaces() {
        let theme = deskshell_ui::Theme::default();
        let full = bar_settings(&theme, 3);
        assert_eq!(full.namespace.as_deref(), Some("deskshell-bar"));
        assert_eq!(full.exclusive_zone, Some(54));
        assert_eq!(full.layer, Layer::Top);
        assert_eq!(
            full.keyboard_interactivity,
            KeyboardInteractivity::None
        );
        let margin = full.margin.unwrap();
        assert_eq!(
            (margin.top, margin.left, margin.right),
            (6, 10, 10)
        );
    }

    #[test]
    fn the_osd_surface() {
        let settings = osd_settings(Some(4), 10);
        assert_eq!(
            settings.layer,
            Layer::Overlay,
            "a Top layer stays hidden under a fullscreen window"
        );
        assert_eq!(
            settings.namespace.as_deref(),
            Some("deskshell-osd")
        );
        assert!(
            settings.events_transparent,
            "an empty input region"
        );
        assert_eq!(settings.size, LayerSize::px(332, 40));
        assert_eq!(settings.anchor, Anchor::Top);
        assert_eq!(
            settings.keyboard_interactivity,
            KeyboardInteractivity::None
        );
        assert_eq!(settings.margin.unwrap().top, 10);
    }

    #[test]
    fn bar_messages_redraw_only_their_surface() {
        let id = window::Id::unique();
        let scope = |message: bar::Message| super::super::redraw_scope(&Message::Bar(id, message));
        use iced_exwlshell::redraw::Scope;
        assert_eq!(scope(bar::Message::Redraw), Scope::Window(id));
        assert_eq!(
            scope(bar::Message::Hover(
                Hover::Stack,
                true,
                Rectangle::default()
            )),
            Scope::Window(id)
        );
        assert_eq!(
            scope(bar::Message::Clock),
            Scope::None,
            "a click redraws when its effect arrives"
        );
        assert_eq!(scope(bar::Message::Volume(120.0)), Scope::None);
        for event in [
            Event::Hypr,
            Event::Tray,
            Event::Spectrum,
            Event::Audio,
            Event::Notify,
            Event::OsdHide(1),
        ] {
            assert_eq!(
                super::super::redraw_scope(&Message::Bars(event)),
                Scope::None
            );
        }
        assert_eq!(
            super::super::redraw_scope(&Message::Minute),
            Scope::None
        );
        assert_eq!(
            super::super::redraw_scope(&Message::TrayMenu(id, menu::Message::Back)),
            Scope::Window(id)
        );
        assert_eq!(
            scope(bar::Message::Frame(Instant::now())),
            Scope::Window(id),
            "a frame draws its own surface"
        );
        assert_eq!(
            scope(bar::Message::MaxWidth(600.0)),
            Scope::None,
            "a new maxWidth draws only when it starts something"
        );
    }

    fn workspace_ref(id: i64) -> deskshell_hypr::WorkspaceRef {
        deskshell_hypr::WorkspaceRef {
            id: Some(id),
            name: id.to_string(),
            ..deskshell_hypr::WorkspaceRef::default()
        }
    }

    fn hypr(workspace: i64, active: u64) -> deskshell_hypr::State {
        let monitor = |name: &str, x: i32, workspace: i64, focused: bool| deskshell_hypr::Monitor {
            name: name.to_owned(),
            x,
            width: 1920,
            height: 1080,
            scale: 1.0,
            focused,
            active_workspace: Some(workspace_ref(workspace)),
            ..deskshell_hypr::Monitor::default()
        };
        let window = |address: u64, workspace: i64, x: i32| deskshell_hypr::Window {
            address: Address(address),
            at: [x, 40],
            size: [600, 600],
            workspace: workspace_ref(workspace),
            class: String::from("foot"),
            title: format!("window {address:x}"),
            ..deskshell_hypr::Window::default()
        };
        deskshell_hypr::State {
            connected: true,
            monitors: vec![
                monitor("DP-1", 0, workspace, true),
                monitor("HDMI-A-1", 1920, 5, false),
            ],
            workspaces: [1, 2, 5]
                .into_iter()
                .map(|id| deskshell_hypr::Workspace {
                    id: Some(id),
                    name: id.to_string(),
                    ..deskshell_hypr::Workspace::default()
                })
                .collect(),
            windows: vec![window(0xa1, 2, 0), window(0xa2, 2, 700), window(0xb1, 5, 2000)],
            active_workspace: Some(workspace),
            focused_monitor: Some(String::from("DP-1")),
            active_window: Some(Address(active)),
            keyboard_layout: String::from("English (US)"),
        }
    }

    fn run_out(surface: &mut Surface, from: Instant) {
        let mut now = from;
        while surface.settle_anim(now) {
            now += Duration::from_millis(16);
        }
    }

    #[test]
    fn starts_draw_their_bars_and_frames_end_with_them() {
        let theme = deskshell_ui::Theme::default();
        let index = deskshell_apps::Index::default();
        let mut bars = Bars::default();
        bars.hypr.sync(&hypr(2, 0xa1), &index);
        let (dp, hdmi) = (window::Id::unique(), window::Id::unique());
        let mut surfaces = vec![
            Surface::new(dp, 1, Some(String::from("DP-1")), 48),
            Surface::new(hdmi, 2, Some(String::from("HDMI-A-1")), 48),
        ];
        for surface in &mut surfaces {
            surface.max_width = Some(1200.0);
        }
        let now = Instant::now();
        assert_eq!(
            sync_anims(&mut surfaces, &mut bars, &theme, now),
            [dp, hdmi],
            "the first sync draws each bar once"
        );
        assert_eq!(
            framed(&surfaces, &[]).count(),
            0,
            "a starting bar takes its targets at once"
        );
        assert!(sync_anims(&mut surfaces, &mut bars, &theme, now).is_empty());

        bars.hypr.sync(&hypr(2, 0xa2), &index);
        assert_eq!(
            sync_anims(&mut surfaces, &mut bars, &theme, now),
            [dp],
            "a focus change on DP-1 starts its chips only"
        );
        assert_eq!(framed(&surfaces, &[]).collect::<Vec<_>>(), [dp]);
        run_out(&mut surfaces[0], now);
        assert_eq!(
            framed(&surfaces, &[]).count(),
            0,
            "the frame that reaches the end ends the frames"
        );

        bars.hypr.sync(&hypr(1, 0xa2), &index);
        assert_eq!(
            sync_anims(&mut surfaces, &mut bars, &theme, now),
            [dp, hdmi],
            "a workspace change moves the dots on every bar"
        );
        assert_eq!(
            framed(&surfaces, &[]).collect::<Vec<_>>(),
            [dp, hdmi]
        );
        for surface in &mut surfaces {
            run_out(surface, now);
        }
        assert_eq!(framed(&surfaces, &[]).count(), 0);

        bars.osd.show(&OsdEvent {
            kind: deskshell_media::DeviceKind::Sink,
            volume: 0.5,
            muted: false,
        });
        assert_eq!(
            sync_anims(&mut surfaces, &mut bars, &theme, now),
            [dp],
            "the OSD crossfades in the focused bar only"
        );
    }

    #[test]
    fn a_surface_takes_only_its_own_frames() {
        let ids = [(); 3].map(|()| window::Id::unique());
        let at = Instant::now();
        let drawn = ids.map(|window| subscription::Event::Interaction {
            window,
            event: iced::Event::Window(window::Event::RedrawRequested(at)),
            status: event::Status::Ignored,
        });
        let moving = Subscription::batch([frames(ids[0]), frames(ids[1])]);
        let taken: Vec<_> = subscription::into_recipes(moving)
            .into_iter()
            .flat_map(|recipe| {
                let events = stream::iter(drawn.clone()).boxed();
                block_on(
                    recipe
                        .stream(events)
                        .collect::<Vec<_>>(),
                )
            })
            .map(|message| match message {
                Message::Bar(id, bar::Message::Frame(when)) => (id, when),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(taken, [(ids[0], at), (ids[1], at)]);
    }

    #[tokio::test(start_paused = true)]
    async fn the_spectrum_rests_while_every_bar_is_covered() {
        let (service, _) = deskshell_media::SpectrumService::start(
            deskshell_media::SpectrumConfig::new(Path::new("/nonexistent")),
        );
        let (frames, receiver) = watch::channel([0.0; 16]);
        let mut shell = Shell::new(Boot::inert());
        shell.bar.links.spectrum = Some((service, receiver));
        for (output, monitor) in [(1, "DP-1"), (2, "HDMI-A-1")] {
            shell.bars.push(Surface::new(
                window::Id::unique(),
                output,
                Some(monitor.to_owned()),
                48,
            ));
        }
        let index = deskshell_apps::Index::default();
        let cover = |shell: &mut Shell, workspaces: &[i64]| {
            let mut state = hypr(2, 0xa1);
            let covered = |id: Option<i64>| id.is_some_and(|id| workspaces.contains(&id));
            for workspace in &mut state.workspaces {
                workspace.has_fullscreen = covered(workspace.id);
            }
            for window in &mut state.windows {
                window.fullscreen = if covered(window.workspace.id) { 2 } else { 0 };
            }
            shell.bar.bars.hypr.sync(&state, &index);
        };
        let mut level = 0.0;
        let mut heard = async |shell: &Shell| {
            level += 0.1;
            frames.send_replace([level; 16]);
            let streams =
                subscription::into_recipes(Subscription::batch(shell.bar_subscriptions()))
                    .into_iter()
                    .map(|recipe| recipe.stream(stream::pending().boxed()));
            stream::select_all(streams)
                .filter(|message| {
                    std::future::ready(matches!(message, Message::Bars(Event::Spectrum)))
                })
                .take_until(tokio::time::sleep(Duration::from_secs(1)))
                .count()
                .await
        };
        cover(&mut shell, &[]);
        assert_eq!(heard(&shell).await, 1);
        cover(&mut shell, &[2]);
        assert_eq!(heard(&shell).await, 1, "one bar still shows");
        cover(&mut shell, &[2, 5]);
        assert_eq!(heard(&shell).await, 0, "no bar shows");
        cover(&mut shell, &[2]);
        assert_eq!(heard(&shell).await, 1, "it starts again");
    }

    #[test]
    fn popups_take_frames_while_they_fade() {
        let now = Instant::now();
        let id = window::Id::unique();
        let mut popups = vec![OsdSurface { id, output: Some(1), anim: anim::Popup::new(0.5, now) }];
        assert_eq!(framed(&[], &popups).collect::<Vec<_>>(), [id]);
        assert!(!popups[0].anim.settle(now + SHORT));
        assert_eq!(framed(&[], &popups).count(), 0);
        assert!(popups[0].anim.hide(now + SHORT));
        assert_eq!(framed(&[], &popups).collect::<Vec<_>>(), [id]);
        assert!(!popups[0].anim.settle(now + 2 * SHORT));
        assert!(popups[0].anim.gone());
    }

    /// The bar of a shell, drawn frame by frame at made-up instants.
    struct BarRig {
        shell: Shell,
        bar: window::Id,
        renderer: iced::Renderer,
        cache: user_interface::Cache,
        now: Instant,
        cursor: iced::mouse::Cursor,
    }

    impl BarRig {
        fn new(boot: Boot) -> Self {
            let mut shell = Shell::new(boot);
            shell
                .outputs
                .push(crate::shell::Output {
                    id: 1,
                    name: Some(String::from("TEST-1")),
                    logical: Some((3440, 1440)),
                });
            let bar = window::Id::unique();
            shell.bars.push(Surface::new(
                bar,
                1,
                Some(String::from("TEST-1")),
                48,
            ));
            shell
                .bar
                .bars
                .hypr
                .sync(&one_monitor(), &deskshell_apps::Index::default());
            let renderer = block_on(iced::Renderer::new(
                deskshell_ui::fonts::PLEX,
                iced::Pixels(16.0),
                Some("tiny-skia"),
            ))
            .expect("a tiny-skia renderer");
            Self {
                shell,
                bar,
                renderer,
                cache: user_interface::Cache::new(),
                now: Instant::now(),
                cursor: iced::mouse::Cursor::Unavailable,
            }
        }

        /// Draws one frame and handles its messages. Returns what they changed on screen, how
        /// many places the bar reported, and whether it wants another frame.
        fn frame(&mut self, now: Instant) -> (Vec<Change>, usize, bool) {
            self.now = now;
            let id = self.bar;
            if self.shell.bars[0].anim.moving() {
                let _ = self
                    .shell
                    .bar_message(id, bar::Message::Frame(now));
            }
            self.event(
                &iced::Event::Window(window::Event::RedrawRequested(now)),
                self.cursor,
            )
        }

        fn point(&mut self, x: f32) {
            let position = iced::Point::new(x, 24.0);
            self.cursor = iced::mouse::Cursor::Available(position);
            self.event(
                &iced::Event::Mouse(iced::mouse::Event::CursorMoved { position }),
                self.cursor,
            );
        }

        /// Opens the tooltip of `target` with the pointer at one of its ends, so that it stays
        /// on a target that goes the other way.
        fn open_tip(&mut self, target: Hover, right: bool) -> window::Id {
            let under: Vec<_> = (60..3400)
                .map(|x| x as f32 + 0.5)
                .filter(|&x| {
                    self.point(x);
                    self.shell.bars[0].hovered == Some(target)
                })
                .collect();
            self.point(if right { under[under.len() - 1] } else { under[0] });
            let tip = self
                .shell
                .bar
                .bars
                .tip
                .clone()
                .expect("a spot is under the pointer");
            assert_eq!(tip.target, target);
            let bounds = Rectangle::new(iced::Point::new(tip.x, 24.0), iced::Size::ZERO);
            let due = self
                .shell
                .bar
                .bars
                .hover(tip.bar, target, true, bounds)
                .unwrap();
            let _ = self.shell.bar_event(Event::TipDue(due));
            let id = self
                .shell
                .bar
                .tooltip
                .as_ref()
                .expect("the tooltip opens")
                .id;
            let landed = self
                .shell
                .update(Message::MarginSent(id));
            assert_eq!(deliver(&mut self.shell, landed), []);
            id
        }

        fn event(
            &mut self,
            event: &iced::Event,
            cursor: iced::mouse::Cursor,
        ) -> (Vec<Change>, usize, bool) {
            let cache = std::mem::replace(&mut self.cache, user_interface::Cache::new());
            let mut ui = clock::at(self.now, || {
                UserInterface::build(
                    self.shell.view(self.bar),
                    iced::Size::new(3420.0, 48.0),
                    cache,
                    &mut self.renderer,
                )
            });
            let mut messages = Vec::new();
            let (state, _) = ui.update(
                std::slice::from_ref(event),
                cursor,
                &mut self.renderer,
                &mut iced::advanced::clipboard::Null,
                &mut messages,
            );
            let user_interface::State::Updated { redraw_request, .. } = state else {
                panic!("outdated");
            };
            ui.draw(
                &mut self.renderer,
                &iced::Theme::Dark,
                &iced::advanced::renderer::Style { text_color: iced::Color::WHITE },
                cursor,
            );
            self.cache = ui.into_cache();
            let mut changes = Vec::new();
            let mut reports = 0;
            for message in messages {
                reports += usize::from(matches!(
                    message,
                    Message::Bar(
                        _,
                        bar::Message::PillInset(..) | bar::Message::MaxWidth(_)
                    )
                ));
                let waits = matches!(message, Message::Bar(_, bar::Message::Hover(..)));
                let task = self.shell.update(message);
                if !waits {
                    changes.extend(deliver(&mut self.shell, task));
                }
            }
            let more =
                redraw_request != window::RedrawRequest::Wait || self.shell.bars[0].anim.moving();
            (changes, reports, more)
        }

        fn play(&mut self, start: Instant) -> (Vec<(Duration, Change)>, usize, usize) {
            let (mut changes, mut reports, mut frames) = (Vec::new(), 0, 0);
            let mut now = start;
            loop {
                let (changed, reported, more) = self.frame(now);
                changes.extend(
                    changed
                        .into_iter()
                        .map(|change| (now - start, change)),
                );
                reports += reported;
                frames += 1;
                if !more {
                    return (changes, reports, frames);
                }
                assert!(frames < 400, "never rests");
                now += Duration::from_micros(4_167);
            }
        }

        /// Handles a task and the messages it leads to, but draws nothing.
        async fn run(&mut self, task: Task<Message>) {
            let mut tasks = vec![task];
            while let Some(task) = tasks.pop() {
                let Some(mut stream) = into_stream(task) else {
                    continue;
                };
                while let Some(action) = stream.next().await {
                    if let Action::Output(message @ (Message::Bar(..) | Message::Bars(_))) = action
                    {
                        tasks.push(self.shell.update(message));
                    }
                }
            }
        }
    }

    fn one_monitor() -> deskshell_hypr::State {
        deskshell_hypr::State {
            connected: true,
            monitors: vec![deskshell_hypr::Monitor {
                name: String::from("TEST-1"),
                focused: true,
                active_workspace: Some(workspace_ref(1)),
                ..deskshell_hypr::Monitor::default()
            }],
            ..deskshell_hypr::State::default()
        }
    }

    fn scaled(shell: &Shell, scale: f32) -> theme::Update {
        let mut theme = shell.theme.clone();
        theme.motion.scale = scale;
        theme::Update::Changed(Box::new(theme))
    }

    fn redraws(task: Task<Message>) -> usize {
        let Some(stream) = into_stream(task) else {
            return 0;
        };
        block_on(stream.collect::<Vec<_>>())
            .iter()
            .filter(|action| {
                matches!(
                    action,
                    Action::Output(Message::Bar(_, bar::Message::Redraw))
                )
            })
            .count()
    }

    fn playing() -> Players {
        let player = deskshell_media::Player {
            bus_name: String::from("org.mpris.MediaPlayer2.test"),
            identity: String::from("Test"),
            desktop_entry: String::new(),
            status: deskshell_media::PlaybackStatus::Playing,
            track: deskshell_media::mpris::Track::default(),
            can: deskshell_media::mpris::Caps::default(),
            position: deskshell_media::mpris::Position::default(),
        };
        Players { list: vec![player], active: Some(0), playing_count: 1 }
    }

    #[test]
    fn an_open_popover_moves_once_when_its_pill_rests() {
        let _motion = motion::isolate(motion::State::DEFAULT);
        let mut rig = BarRig::new(Boot::inert());
        let start = Instant::now();
        rig.shell
            .bar
            .bars
            .media
            .sync_players(&playing(), start);
        let task = rig.shell.bar_sync_anims();
        let _ = deliver(&mut rig.shell, task);
        rig.play(start);
        let popover = window::Id::unique();
        let open = rig
            .shell
            .panels
            .command(Panel::Media, Op::Show, Some(1), || popover)
            .open
            .expect("the panel opens");
        let _ = rig.shell.open_panel(open, false);
        let landed = rig
            .shell
            .update(Message::MarginSent(popover));
        assert_eq!(deliver(&mut rig.shell, landed), []);
        let right = |shell: &Shell| shell.sent_margin.unwrap().1.right;
        let rest = right(&rig.shell);

        let start = start + Duration::from_secs(1);
        let recorder = vec![String::from("Recorder")];
        rig.shell
            .bar
            .bars
            .in_use
            .set(recorder, Vec::new(), start);
        let (changes, reports, frames) = rig.play(start);
        assert!(frames > 40, "{frames} frames at 240 Hz");
        assert_eq!((changes.len(), reports), (1, 2), "{changes:?}");
        let (at, _) = changes[0];
        assert!(
            at >= motion::ENTER,
            "{at:?}: only a pill at rest moves it"
        );
        let moved = right(&rig.shell);
        assert!(
            moved > rest + 10,
            "{rest} to {moved}: it follows the pill to the left"
        );

        let start = start + Duration::from_secs(1);
        rig.shell
            .bar
            .bars
            .in_use
            .set(Vec::new(), Vec::new(), start);
        let (changes, reports, frames) = rig.play(start);
        assert!(frames > 25, "{frames} frames at 240 Hz");
        assert_eq!((changes.len(), reports), (1, 2), "{changes:?}");
        assert_eq!(right(&rig.shell), rest);
    }

    #[test]
    fn a_popover_opens_under_a_pill_that_still_grows() {
        let _motion = motion::isolate(motion::State::DEFAULT);
        let inset = |rig: &BarRig| {
            rig.shell.bars[0]
                .pill_insets
                .get(bar::Pill::Media)
        };
        let start = Instant::now();
        let mut rest = BarRig::new(Boot::inert());
        rest.shell
            .bar
            .bars
            .media
            .sync_players(&playing(), start);
        rest.play(start);
        let rest = inset(&rest).expect("a pill at rest");

        let mut boot = Boot::inert();
        let (_players, receiver) = watch::channel(playing());
        boot.bar.mpris = Some((mpsc::unbounded_channel().0, receiver));
        let mut rig = BarRig::new(boot);
        rig.play(start);
        rig.shell
            .bar
            .bars
            .media
            .sync_players(&playing(), start);
        for at in 0..20 {
            rig.frame(start + at * Duration::from_micros(4_167));
        }
        assert_eq!(inset(&rig), None, "the pill still grows");
        rig.event(
            &press(iced::mouse::Button::Left),
            iced::mouse::Cursor::Available(iced::Point::new(3420.0 - rest - 4.0, 24.0)),
        );
        let open = rig
            .shell
            .panels
            .current()
            .expect("the click opens a panel");
        assert_eq!(open.panel, Panel::Media);
        let popover = open.id;
        let right = |rig: &BarRig| rig.shell.sent_margin.unwrap().1.right;
        let place = bar_side(&rig.shell.theme) + rest.round() as i32;
        let opened = right(&rig);
        assert!(
            (place - 8..=place).contains(&opened),
            "{opened} of {place}: only the rule beside the pill has yet to open"
        );
        let landed = rig
            .shell
            .update(Message::MarginSent(popover));
        assert_eq!(deliver(&mut rig.shell, landed), []);
        let (changes, ..) = rig.play(start + Duration::from_millis(80));
        assert!(changes.len() <= 1, "{changes:?}");
        assert_eq!(right(&rig), place);
    }

    #[tokio::test]
    async fn an_exit_ends_by_its_timer_without_a_frame() {
        let _motion = motion::isolate(motion::State::DEFAULT);
        let mut boot = Boot::inert();
        let (players, receiver) = watch::channel(playing());
        boot.bar.mpris = Some((mpsc::unbounded_channel().0, receiver));
        let mut rig = BarRig::new(boot);
        let task = rig.shell.bar_event(Event::Players);
        rig.run(task).await;
        let held = |shell: &Shell| shell.bar.bars.next_exit().is_some();
        assert!(!held(&rig.shell));

        players.send_replace(Players::default());
        let start = Instant::now();
        let task = rig.shell.bar_event(Event::Players);
        assert!(held(&rig.shell), "the pill leaves");
        rig.run(task).await;
        assert!(!held(&rig.shell), "its timer drops it");
        assert!(start.elapsed() >= deskshell_ui::presence::HOLD - Duration::from_millis(1));
        assert_eq!(rig.shell.bar.exit_timer, None);
    }

    #[test]
    fn an_open_tooltip_follows_its_chip() {
        let mut shell = Shell::new(Boot::inert());
        let bar = window::Id::unique();
        shell.bars.push(Surface::new(
            bar,
            1,
            Some(String::from("DP-1")),
            48,
        ));
        shell
            .bar
            .bars
            .hypr
            .sync(&hypr(2, 0xa1), &deskshell_apps::Index::default());
        let at = |x| {
            Rectangle::new(
                iced::Point::new(x, 8.0),
                iced::Size::new(30.0, 32.0),
            )
        };
        let (chip, other) = (Hover::Chip(0xa2), Hover::Chip(0xa1));
        let hover = |shell: &mut Shell, x| {
            let due = shell
                .bar
                .bars
                .hover(bar, chip, true, at(x))
                .unwrap();
            let task = shell.bar_event(Event::TipDue(due));
            deliver(shell, task)
        };
        assert_eq!(hover(&mut shell, 900.0), []);
        let tip = shell
            .bar
            .tooltip
            .as_ref()
            .expect("the tooltip opens")
            .id;
        let landed = shell.update(Message::MarginSent(tip));
        assert_eq!(deliver(&mut shell, landed), []);

        let left = |changes: &[Change]| match changes {
            [Change::Margin(id, margin)] if *id == tip => margin.left,
            other => panic!("{other:?}"),
        };
        let task = shell.bar_message(bar, bar::Message::TipPlace(chip, 931.0));
        let first = left(&deliver(&mut shell, task));
        assert_eq!(
            hover(&mut shell, 920.0),
            [],
            "a chip that says again that it is under the pointer keeps its tooltip"
        );
        let task = shell.bar_message(bar, bar::Message::TipPlace(chip, 935.0));
        assert_eq!(left(&deliver(&mut shell, task)), first + 4);
        for message in [
            bar::Message::TipPlace(chip, 935.0),
            bar::Message::TipPlace(other, 115.0),
            bar::Message::Hover(other, false, at(100.0)),
        ] {
            let task = shell.bar_message(bar, message);
            assert_eq!(deliver(&mut shell, task), []);
        }
        let task = shell.bar_message(bar, bar::Message::Hover(chip, false, at(920.0)));
        assert_eq!(deliver(&mut shell, task), [Change::Remove(tip)]);
    }

    /// Two windows on screen, and one more beside it. With that one the two are in a bracket.
    fn windows(rig: &mut BarRig, more: bool) {
        let mut state = hypr(2, 0xa1);
        state.monitors[0].name = String::from("TEST-1");
        let first = state.windows[0].clone();
        if more {
            state
                .windows
                .push(deskshell_hypr::Window { address: Address(0xa9), at: [3000, 40], ..first });
        }
        let bars = &mut rig.shell.bar.bars;
        bars.hypr
            .sync(&state, &deskshell_apps::Index::default());
        bars.measure(&rig.shell.theme);
        let _ = rig.shell.bar_sync_anims();
    }

    #[test]
    fn an_open_tooltip_moves_once_when_what_it_hangs_from_rests() {
        let _motion = motion::isolate(motion::State::DEFAULT);
        let awake: fn(&mut BarRig, bool) = |rig, on| rig.shell.bar.bars.keep_awake = on;
        for (target, change, opens) in [
            (Hover::InUse, awake, false),
            (Hover::InUse, awake, true),
            (Hover::Chip(0xa2), windows, false),
            (Hover::Chip(0xa2), windows, true),
        ] {
            let length = if opens { motion::ENTER } else { motion::EXIT };
            let mut rig = BarRig::new(Boot::inert());
            let start = Instant::now();
            let users = vec![String::from("Recorder")];
            rig.shell
                .bar
                .bars
                .in_use
                .set(users.clone(), users, start);
            change(&mut rig, !opens);
            rig.play(start);
            let id = rig.open_tip(target, !opens);
            let opened = rig
                .shell
                .bar
                .tooltip
                .as_ref()
                .unwrap()
                .margin
                .left;
            rig.play(Instant::now());
            let start = Instant::now();
            change(&mut rig, opens);
            let (changes, ..) = rig.play(start);
            let [(at, Change::Margin(moved, margin))] = &changes[..] else {
                panic!("{target:?} {opens}: {changes:?}");
            };
            assert_eq!(*moved, id);
            assert!(*at >= length, "{target:?}: {at:?}");
            assert!((margin.left - opened).abs() > 3, "{target:?}");
            assert_eq!(rig.shell.bars[0].hovered, Some(target));
        }
    }

    #[test]
    fn an_open_tooltip_follows_a_chip_that_says_its_hover_again() {
        let _motion = motion::isolate(motion::State { on: false, ..motion::State::DEFAULT });
        let mut rig = BarRig::new(Boot::inert());
        windows(&mut rig, true);
        rig.play(Instant::now());
        let id = rig.open_tip(Hover::Chip(0xa2), true);
        rig.play(Instant::now());
        windows(&mut rig, false);
        let (changes, ..) = rig.play(Instant::now());
        assert!(
            matches!(changes[..], [(_, Change::Margin(moved, _))] if moved == id),
            "{changes:?}"
        );
    }

    #[test]
    fn an_open_tray_menu_follows_its_icon_past_one_that_leaves() {
        let _motion = motion::isolate(motion::State::DEFAULT);
        let mut rig = BarRig::new(Boot::inert());
        let items = ["a", "b", "c"].map(tray_item);
        let start = Instant::now();
        let sync = |rig: &mut BarRig, items: &[Arc<deskshell_tray::Item>], now| {
            let _ = rig.shell.bar.bars.tray.sync(items, now);
        };
        sync(&mut rig, &items, start);
        rig.play(start);
        let place = |rig: &mut BarRig, key: &str| {
            let mut found = None;
            for x in 60..600 {
                let cursor = iced::mouse::Cursor::Available(iced::Point::new(x as f32, 24.0));
                let _ = rig.shell.bar.anchor.take();
                rig.event(&press(iced::mouse::Button::Right), cursor);
                if let Some(anchor) = &rig.shell.bar.anchor
                    && anchor.item == key
                {
                    found = Some(anchor.clone());
                    break;
                }
            }
            found.expect("the icon is on the bar")
        };

        let start = start + Duration::from_secs(1);
        sync(&mut rig, &items[1..], start);
        rig.frame(start);
        rig.frame(start + Duration::from_millis(30));
        let anchor = place(&mut rig, "c");
        let menu = Arc::new(Menu { item: String::from("c"), ..(*tray_menu().menu).clone() });
        let _ = rig.shell.bar_menu_state(Some(menu));
        let (id, left) = {
            let menu = rig.shell.bar.menu.as_ref().unwrap();
            (menu.id, menu.left)
        };
        let side = bar_side(&rig.shell.theme);
        assert_eq!(left, side + anchor.bounds.x.round() as i32);
        let landed = rig
            .shell
            .update(Message::MarginSent(id));
        assert_eq!(deliver(&mut rig.shell, landed), []);
        let (changes, ..) = rig.play(start + Duration::from_millis(40));
        let rest = place(&mut rig, "c");
        assert!(rest.bounds.x < anchor.bounds.x - 10.0, "{rest:?}");
        let top = rig.shell.bar_bottom(Some(1));
        let left = side + rest.bounds.x.round() as i32;
        let changes: Vec<_> = changes
            .into_iter()
            .map(|(_, change)| change)
            .collect();
        assert_eq!(
            changes,
            [Change::Margin(id, Margin { top, right: 0, bottom: 0, left })],
            "once, when the icon rests"
        );
    }

    #[tokio::test]
    async fn every_exit_ends_by_a_timer_when_no_bar_is_left() {
        let _motion = motion::isolate(motion::State::DEFAULT);
        let mut boot = Boot::inert();
        let (players, receiver) = watch::channel(playing());
        boot.bar.mpris = Some((mpsc::unbounded_channel().0, receiver));
        let mut rig = BarRig::new(boot);
        let task = rig.shell.bar_event(Event::Players);
        rig.run(task).await;
        rig.shell.updates.view.active = true;
        let _ = rig.shell.updates_changed();

        players.send_replace(Players::default());
        let media = rig.shell.bar_event(Event::Players);
        rig.shell.bars.clear();
        tokio::time::sleep(Duration::from_millis(20)).await;
        rig.shell.updates.view.active = false;
        let update = rig.shell.updates_changed();
        let leaves = |shell: &Shell| {
            let bars = &shell.bar.bars;
            [&bars.media.leaving.next_deadline(), &bars.update.leaving.next_deadline()]
                .map(Option::is_some)
        };
        assert_eq!(leaves(&rig.shell), [true, true]);
        rig.run(Task::batch([media, update]))
            .await;
        assert_eq!(leaves(&rig.shell), [false, false]);
        assert_eq!(rig.shell.bar.exit_timer, None);
    }

    #[test]
    fn a_change_of_motion_ends_the_exit_of_an_icon_that_stays_in_its_row() {
        let _motion = motion::isolate(motion::State::DEFAULT);
        let mut rig = BarRig::new(Boot::inert());
        let start = Instant::now();
        rig.shell.bar.bars.keep_awake = true;
        rig.play(start);
        let _ = rig
            .shell
            .update(Message::Theme(scaled(&rig.shell, 100.0)));
        rig.shell.bar.bars.keep_awake = false;
        let start = start + Duration::from_secs(1);
        assert!(rig.frame(start).2);
        assert!(
            rig.frame(start + 2 * motion::EXIT).2,
            "it leaves slowly"
        );
        let _ = rig
            .shell
            .update(Message::Theme(scaled(&rig.shell, 1.0)));
        let (_, _, frames) = rig.play(start + 2 * motion::EXIT + Duration::from_millis(4));
        assert!(frames <= 3, "{frames} frames");
    }

    #[test]
    fn a_change_of_motion_ends_every_exit() {
        let _motion = motion::isolate(motion::State::DEFAULT);
        let mut boot = Boot::inert();
        let (players, receiver) = watch::channel(Players::default());
        boot.bar.mpris = Some((mpsc::unbounded_channel().0, receiver));
        let mut rig = BarRig::new(boot);
        let desk = |workspaces: &[i64]| deskshell_hypr::State {
            workspaces: workspaces
                .iter()
                .map(|&id| deskshell_hypr::Workspace {
                    id: Some(id),
                    name: id.to_string(),
                    ..deskshell_hypr::Workspace::default()
                })
                .collect(),
            ..one_monitor()
        };
        let index = deskshell_apps::Index::default();
        rig.play(Instant::now());
        for scale in [0.0, 1.0] {
            let _ = rig
                .shell
                .update(Message::Theme(scaled(&rig.shell, 100.0)));
            players.send_replace(playing());
            let _ = rig.shell.bar_event(Event::Players);
            rig.shell
                .bar
                .bars
                .hypr
                .sync(&desk(&[1, 2]), &index);
            let _ = rig.shell.bar_sync_anims();
            players.send_replace(Players::default());
            let _ = rig.shell.bar_event(Event::Players);
            rig.shell
                .bar
                .bars
                .hypr
                .sync(&desk(&[1]), &index);
            let _ = rig.shell.bar_sync_anims();
            let exits = |shell: &Shell| {
                [shell.bar.bars.next_exit(), shell.bars[0].anim.next_exit()]
                    .map(|exit| exit.is_some())
            };
            assert_eq!(exits(&rig.shell), [true, true]);
            let same = rig
                .shell
                .update(Message::Theme(scaled(&rig.shell, 100.0)));
            assert_eq!(redraws(same), 0);
            assert_eq!(exits(&rig.shell), [true, true]);

            let changed = rig
                .shell
                .update(Message::Theme(scaled(&rig.shell, scale)));
            assert_eq!(exits(&rig.shell), [false, false]);
            assert!(redraws(changed) > 0, "the bar draws without them");
        }
    }
}
