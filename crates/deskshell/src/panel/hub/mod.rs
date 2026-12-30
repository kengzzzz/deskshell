//! The Hub popover: notifications, controls, connections and stats on one glass card.

mod connections;
mod controls;
pub mod gauge;
pub mod model;
mod notifications;
mod segments;
mod slider;
mod stats;
mod tile;
mod widgets;

use std::sync::LazyLock;
use std::time::Instant;

use deskshell_apps::Snapshot;
use deskshell_media::Audio;
use deskshell_net::State as NetState;
use deskshell_notify::State as NotifyState;
use deskshell_system::State as SystemState;
use deskshell_ui::{Theme, anim, panel_frame};
use iced::widget::{column, row};
use iced::{Element, Length, Size, Subscription, Task};
use jiff::ZonedDateTime;
use tracing::debug;

pub use connections::{Message as ConnectionsMessage, Secret, Tab};
pub use controls::{Message as ControlsMessage, Slider};
pub use notifications::{Loaded, Message as NotificationsMessage, Notifications};
pub use slider::Event as SliderEvent;
pub(super) use widgets::slot;

use super::{Effect as PanelEffect, Env};
use crate::aur::desk::Desk;
use crate::clock;

pub const CONTENT: Size = Size::new(1524.0, 608.0);

#[derive(Debug, Clone, Copy)]
pub struct Inputs<'a> {
    pub notify: &'a NotifyState,
    pub net: &'a NetState,
    pub audio: &'a Audio,
    pub system: &'a SystemState,
    pub aur: &'a Desk,
    pub hdr: bool,
    pub keep_awake: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Sources {
    pub notify: NotifyState,
    pub net: NetState,
    pub audio: Audio,
    pub system: SystemState,
    pub aur: Desk,
    pub hdr: bool,
    pub keep_awake: bool,
}

impl Sources {
    pub fn inputs(&self) -> Inputs<'_> {
        Inputs {
            notify: &self.notify,
            net: &self.net,
            audio: &self.audio,
            system: &self.system,
            aur: &self.aur,
            hdr: self.hdr,
            keep_awake: self.keep_awake,
        }
    }
}

static IDLE: LazyLock<Sources> = LazyLock::new(Sources::default);

impl Inputs<'static> {
    pub fn idle() -> Self {
        IDLE.inputs()
    }
}

impl<'a> Inputs<'a> {
    pub fn of(env: &Env<'a>) -> Self {
        match env.hub {
            Some(inputs) => inputs,
            None => Inputs::idle(),
        }
    }
}

#[derive(Debug)]
pub enum Effect {
    Net(deskshell_net::Command),
    Audio(deskshell_media::audio::Command),
    System(deskshell_system::Command),
    Notify(deskshell_notify::Command),
}

#[derive(Debug, Clone)]
pub enum Message {
    Notifications(notifications::Message),
    Controls(controls::Message),
    Connections(connections::Message),
    Loaded(Box<Loaded>),
    ExitDue(Instant),
    Minute,
    Redraw,
}

#[derive(Debug, Default)]
struct Derived {
    time: String,
    date: String,
    stats: model::StatTexts,
    gauges: gauge::Gauges,
    update_text: String,
    update_count: String,
    night_light: String,
    wired: Vec<String>,
    networks: Vec<(usize, usize)>,
    bluetooth: Vec<usize>,
    bluetooth_error: Option<String>,
    ups_detail: String,
    ups_charge: String,
    ups_low: bool,
}

#[derive(Debug, Default)]
pub struct Hub {
    open: bool,
    effects: Vec<Effect>,
    notifications: Notifications,
    connections: connections::Connections,
    derived: Derived,
    exit_timer: Option<Instant>,
}

impl Hub {
    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn drain_effects(&mut self) -> std::vec::Drain<'_, Effect> {
        self.effects.drain(..)
    }

    pub fn tab(&self) -> Tab {
        self.connections.tab()
    }

    pub fn pending_network(&self) -> Option<(&str, &str)> {
        self.connections.pending()
    }

    pub fn wifi_error(&self) -> Option<&str> {
        self.connections.error()
    }

    pub fn password_prompt(&self, inputs: Inputs<'_>) -> Option<u64> {
        self.connections.password_prompt(inputs)
    }

    /// For tests. The password itself never leaves the Hub except in the command that joins.
    pub fn password_len(&self) -> usize {
        self.connections.password_len()
    }

    pub fn notifications(&self) -> &Notifications {
        &self.notifications
    }

    pub fn open(
        &mut self,
        env: &Env<'_>,
        inputs: Inputs<'_>,
        now: &ZonedDateTime,
    ) -> Task<Message> {
        if !self.effects.is_empty() {
            debug!(
                count = self.effects.len(),
                "dropped Hub effects nobody took"
            );
            self.effects.clear();
        }
        self.open = true;
        self.connections
            .open(inputs.net, &mut self.effects);
        self.effects.push(Effect::System(
            deskshell_system::Command::RefreshDisplay,
        ));
        self.effects
            .push(Effect::System(deskshell_system::Command::Poll(
                true,
            )));
        let sync = self.sync(env, inputs, now);
        // What went while the Hub was closed is not on screen to leave.
        self.end_exits();
        self.exit_timer = None;
        sync
    }

    pub fn close(&mut self) {
        if !self.open {
            return;
        }
        self.open = false;
        self.notifications.release();
        self.connections
            .close(&mut self.effects);
        self.effects
            .push(Effect::System(deskshell_system::Command::Poll(
                false,
            )));
    }

    pub fn sync(
        &mut self,
        env: &Env<'_>,
        inputs: Inputs<'_>,
        now: &ZonedDateTime,
    ) -> Task<Message> {
        self.refresh(env.theme, env.apps, inputs, now)
    }

    pub fn refresh(
        &mut self,
        theme: &Theme,
        apps: &Snapshot,
        inputs: Inputs<'_>,
        now: &ZonedDateTime,
    ) -> Task<Message> {
        let loads = self.notifications.sync(
            &inputs.notify.history,
            theme,
            apps,
            now,
            Message::Loaded,
        );
        let derived = &mut self.derived;
        model::write_clock(now, &mut derived.time, &mut derived.date);
        let system = inputs.system;
        derived.stats.write(&system.stats);
        derived
            .gauges
            .update(theme, model::gauge_values(&system.stats));
        model::update_text(
            &system.updates,
            inputs.aur,
            &mut derived.update_text,
        );
        model::update_count(&system.updates, &mut derived.update_count);
        model::night_light_badge(
            &system.display.night_light,
            &mut derived.night_light,
        );
        let network = &inputs.net.network;
        derived
            .wired
            .resize_with(network.wired.len(), String::new);
        for (device, out) in network
            .wired
            .iter()
            .zip(&mut derived.wired)
        {
            model::wired_detail(device, out);
        }
        model::network_order(network, &mut derived.networks);
        model::bluetooth_order(&inputs.net.bluetooth, &mut derived.bluetooth);
        derived.bluetooth_error = deskshell_net::view::bluetooth_error_text(&inputs.net.bluetooth);
        if let Some(ups) = system.ups {
            model::ups_detail(ups, &mut derived.ups_detail);
            derived.ups_low = model::ups_charge(ups, &mut derived.ups_charge);
        }
        self.connections
            .keep_tab(model::has_devices(system));
        let focus = self.connections.sync(inputs.net);
        Task::batch([loads, focus.unwrap_or_else(Task::none), self.time_exits()])
    }

    /// Ends what leaves, for a change of the motion settings.
    pub fn end_exits(&mut self) {
        self.notifications.end_exits();
        self.connections.end_exits();
    }

    pub fn next_exit(&self) -> Option<Instant> {
        self.notifications
            .next_deadline()
            .into_iter()
            .chain(self.connections.next_deadline())
            .min()
    }

    // A covered surface gets no frames, so only this timer drops what leaves.
    fn time_exits(&mut self) -> Task<Message> {
        let Some(next) = self.next_exit() else {
            return Task::none();
        };
        if self
            .exit_timer
            .is_some_and(|timer| timer <= next)
        {
            return Task::none();
        }
        self.exit_timer = Some(next);
        Task::perform(
            async move { tokio::time::sleep_until(next.into()).await },
            move |()| Message::ExitDue(next),
        )
    }

    fn exit_due(&mut self, due: Instant) {
        if self.exit_timer == Some(due) {
            self.exit_timer = None;
        }
        let now = anim::clock::now().max(due);
        self.notifications.expire(now);
        self.connections.expire(now);
    }

    pub fn tick(&mut self, theme: &Theme, now: &ZonedDateTime) {
        model::write_clock(
            now,
            &mut self.derived.time,
            &mut self.derived.date,
        );
        self.notifications.tick(theme, now);
    }

    pub fn load_now(&mut self, theme: &Theme) {
        self.notifications.load_now(theme);
    }

    pub fn update(
        &mut self,
        message: Message,
        env: &Env<'_>,
        inputs: Inputs<'_>,
        effects: &mut Vec<PanelEffect>,
    ) -> Task<Message> {
        let task = match message {
            Message::Notifications(message) => {
                self.notifications
                    .update(message, env.theme, &mut self.effects, effects);
                Task::none()
            }
            Message::Controls(message) => {
                controls::update(
                    message,
                    inputs,
                    &mut self.connections,
                    &mut self.effects,
                    effects,
                );
                Task::none()
            }
            Message::Connections(message) => {
                self.connections
                    .update(message, inputs, &mut self.effects, effects)
            }
            Message::Loaded(loaded) => {
                self.notifications
                    .loaded(*loaded, env.theme);
                Task::none()
            }
            Message::ExitDue(due) => {
                self.exit_due(due);
                Task::none()
            }
            Message::Redraw => Task::none(),
            Message::Minute => {
                self.tick(env.theme, &ZonedDateTime::now());
                Task::none()
            }
        };
        Task::batch([task, self.time_exits()])
    }

    pub fn view<'a>(&'a self, env: &Env<'a>, inputs: Inputs<'a>) -> Element<'a, Message> {
        let theme = env.theme;
        let notifications = self
            .notifications
            .view(theme, inputs.notify.dnd)
            .map(Message::Notifications);
        let controls = controls::view(
            theme,
            inputs,
            &self.derived,
            super::updates::view_of(env),
        )
        .map(Message::Controls);
        let right = column![
            self.connections
                .view(theme, inputs, &self.derived)
                .map(Message::Connections),
            stats::view(theme, &self.derived),
        ]
        .spacing(10)
        .width(connections::WIDTH)
        .height(Length::Fill);
        panel_frame(
            theme,
            row![notifications, controls, right]
                .spacing(10)
                .height(Length::Fill),
        )
        .into()
    }

    pub fn subscription(&self) -> Subscription<Message> {
        Subscription::run(clock::minutes).map(|()| Message::Minute)
    }
}
