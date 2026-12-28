//! The Hub connections column: network, Bluetooth, audio and battery device tabs.

use std::fmt;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::{Duration, Instant};

use deskshell_core::terminal::{self, Exit, Window};
use deskshell_media::DeviceKind;
use deskshell_media::audio::Command as AudioCommand;
use deskshell_net::view::{self as net_view, BtAction, Selection};
use deskshell_net::{
    Addresses, BtState, Command as NetCommand, ConnState, NetError, Network, Psk, WifiDevice,
};
use deskshell_system::{Peripheral, Ups};
use deskshell_ui::anim::clock;
use deskshell_ui::text::{Tone, mixed};
use deskshell_ui::theme::lift;
use deskshell_ui::{
    Leaving, Theme, card_tip, divider, icon, pill_button, presence_column, pressable, scroll,
    switch, text_input, uncover_y,
};
use iced::font::Weight;
use iced::widget::text::{LineHeight, Wrapping};
use iced::widget::tooltip::Position;
use iced::widget::{Column, Id, Row, Space, button, column, container, operation, row};
use iced::{Alignment, Background, Border, Color, Element, Length, Padding, Task};

use super::model::{self, UNSUPPORTED_TEXT, percent};
use super::segments::segments;
use super::widgets::{LINE, card, elided, label, module_radius, nested_radius, slot};
use super::{Derived, Effect, Inputs};
use crate::bar::hold;
use crate::panel::Effect as PanelEffect;
use crate::panel::clipboard::Request;

pub const WIDTH: f32 = 400.0;
const PASSWORD: Id = Id::new("hub-wifi-password");
const PASSWORD_HEIGHT: f32 = 36.0;
const NETWORK_HEIGHT: f32 = 46.0;
const BUTTON_HEIGHT: f32 = 30.0;
/// Fixed, so what stands beside the button keeps its place when the button goes.
const BUTTON_WIDTH: f32 = 88.0;
const DNS_SHOWN: usize = 3;
/// How long a row says that its address was copied.
const COPIED: Duration = Duration::from_millis(1500);
/// How long the rows ignore clicks after one of them changed. The second click of a double click
/// was meant for what stood there before.
const SETTLE: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Network,
    Bluetooth,
    Audio,
    /// Shown only while some device reports a battery.
    Devices,
}

impl Tab {
    const ALL: [(Self, &'static str, &'static str); 4] = [
        (Self::Network, "Network", "lan"),
        (Self::Bluetooth, "Bluetooth", "bluetooth"),
        (Self::Audio, "Audio", "speaker"),
        (Self::Devices, "Devices", "mouse"),
    ];

    /// The Devices tab falls back to Network once its last device is gone.
    fn shown(self, devices: bool) -> Self {
        if self == Self::Devices && !devices { Self::Network } else { self }
    }
}

/// The password field's text. Its `Debug` output hides it.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn clear(&mut self) {
        self.0.clear();
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(<hidden>)")
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    Tab(Tab),
    SetWifi(bool),
    SetBluetooth(bool),
    Network {
        interface: String,
        ssid: String,
    },
    Password(Secret),
    Submit,
    /// Copies the address of an interface.
    CopyIp(String),
    /// Disconnects an interface, or stops it from connecting.
    Disconnect(String),
    ForgetNetwork {
        interface: String,
        ssid: String,
    },
    /// A Bluetooth device, by object path.
    Device(String),
    /// A connected or connecting Bluetooth device to disconnect, by object path.
    DisconnectDevice(String),
    /// A paired Bluetooth device to forget, by object path.
    Forget(String),
    Default(DeviceKind, String),
    Nmtui,
    Blueman,
    Mixer,
}

#[derive(Debug, Default)]
pub struct Connections {
    tab: Tab,
    pending: Option<Pending>,
    error: Option<String>,
    seen: (u32, Option<NetError>),
    password: Secret,
    /// Counts the networks that got the password field.
    asked: u64,
    prompt: Option<Prompt>,
    leaving_prompts: Leaving<u64, Prompt>,
    leaving_error: Leaving<(), String>,
    /// The address that was just copied, and until when its row says so.
    copied: Option<(String, Instant)>,
    /// A hash of the rows that have a button or the X.
    rows: u64,
    settles: Option<Instant>,
}

/// The network the Hub joins.
#[derive(Debug, PartialEq, Eq)]
struct Pending {
    interface: String,
    ssid: String,
    step: Step,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// The row has the password field.
    Asks,
    /// Joins with the password from the field.
    Typed,
    /// Joins with the saved password, or without one.
    Saved,
}

/// The network whose row has the password field.
#[derive(Debug)]
struct Prompt {
    asked: u64,
    interface: String,
    ssid: String,
    /// As long as the text, for the field that leaves after the text is gone.
    dots: Secret,
}

/// A row of the network list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Line {
    Message,
    Wired(u64),
    Header,
    Network(u64),
}

/// The leaving password field. The numbers of the networks start at 1.
const LEFT: u64 = 0;

fn hashed(value: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

fn rows(net: &deskshell_net::State) -> u64 {
    let mut hasher = DefaultHasher::new();
    for device in &net.network.wifi {
        for network in &device.networks {
            let changing = network.state.changing();
            if network.connected || network.known || changing {
                (
                    &device.interface,
                    &network.ssid,
                    network.connected,
                    changing,
                )
                    .hash(&mut hasher);
            }
        }
    }
    for device in &net.bluetooth.devices {
        if device.connected || device.paired || device.state != BtState::Disconnected {
            (
                &device.path,
                device.connected,
                device.paired,
                device.state,
            )
                .hash(&mut hasher);
        }
    }
    hasher.finish()
}

impl Connections {
    pub fn tab(&self) -> Tab {
        self.tab
    }

    pub fn set_tab(&mut self, tab: Tab) {
        self.tab = tab;
    }

    /// Keeps the fallback, so a device that comes back does not switch the page by itself.
    pub fn keep_tab(&mut self, devices: bool) {
        self.tab = self.tab.shown(devices);
    }

    pub fn pending(&self) -> Option<(&str, &str)> {
        self.pending
            .as_ref()
            .map(|pending| (pending.interface.as_str(), pending.ssid.as_str()))
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    fn copied(&self, addresses: Option<&Addresses>) -> bool {
        self.copied
            .as_ref()
            .zip(addresses)
            .is_some_and(|((copied, _), addresses)| *copied == addresses.ip)
    }

    pub fn password_len(&self) -> usize {
        self.password.len()
    }

    /// A failure from before the Hub opened stays unseen.
    pub fn open(&mut self, net: &deskshell_net::State, effects: &mut Vec<Effect>) {
        self.set_pending(None);
        self.error = None;
        self.prompt = None;
        self.copied = None;
        self.end_exits();
        self.rows = rows(net);
        self.settles = None;
        self.seen = (net.network.errors, net.network.error.clone());
        effects.push(Effect::Net(NetCommand::Scan(true)));
        effects.push(Effect::Net(NetCommand::Discover(true)));
    }

    pub fn close(&mut self, effects: &mut Vec<Effect>) {
        effects.push(Effect::Net(NetCommand::Scan(false)));
        effects.push(Effect::Net(NetCommand::Discover(false)));
        self.set_pending(None);
        self.error = None;
        self.prompt = None;
        self.copied = None;
        self.end_exits();
    }

    pub fn next_deadline(&self) -> Option<Instant> {
        self.leaving_prompts
            .next_deadline()
            .into_iter()
            .chain(self.leaving_error.next_deadline())
            .chain(
                self.copied
                    .as_ref()
                    .map(|(_, until)| *until),
            )
            .min()
    }

    pub fn expire(&mut self, now: Instant) {
        self.leaving_prompts.expire(now);
        self.leaving_error.expire(now);
        self.copied
            .take_if(|(_, until)| *until <= now);
    }

    pub fn end_exits(&mut self) {
        self.leaving_prompts.clear();
        self.leaving_error.clear();
    }

    fn set_error(&mut self, error: Option<String>) {
        let shown = std::mem::replace(&mut self.error, error);
        if self.error.is_some() {
            self.leaving_error.take(&());
        } else if let Some(shown) = shown {
            self.leaving_error
                .push((), shown, None, clock::now(), hold());
        }
    }

    /// Lets the password field leave the row that no longer asks. True when a field came or went.
    fn sync_prompt(&mut self, network: &Network) -> bool {
        let asking = self.asking(network);
        if self
            .prompt
            .as_ref()
            .map(|prompt| prompt.asked)
            == asking.map(|_| self.asked)
        {
            return false;
        }
        let prompt = asking.map(|(interface, ssid)| Prompt {
            asked: self.asked,
            interface: interface.to_owned(),
            ssid: ssid.to_owned(),
            dots: Secret::default(),
        });
        if let Some(left) = std::mem::replace(&mut self.prompt, prompt) {
            self.leaving_prompts
                .push(left.asked, left, None, clock::now(), hold());
        }
        true
    }

    fn asking<'a>(&self, network: &'a Network) -> Option<(&'a str, &'a str)> {
        self.pending.as_ref()?;
        network.wifi.iter().find_map(|device| {
            let entry = device
                .networks
                .iter()
                .find(|entry| self.asks_password(&device.interface, entry))?;
            Some((device.interface.as_str(), entry.ssid.as_str()))
        })
    }

    fn set_pending(&mut self, pending: Option<Pending>) {
        if self.pending != pending {
            self.password.clear();
            self.asked += 1;
        }
        self.pending = pending;
    }

    pub fn sync(&mut self, net: &deskshell_net::State) -> Option<Task<super::Message>> {
        let rows = rows(net);
        let changed = std::mem::replace(&mut self.rows, rows) != rows;
        let network = &net.network;
        let focus = self.sync_error(network);
        if self.pending_connected(network) {
            self.set_pending(None);
        }
        if self.sync_prompt(network) || changed {
            self.settles = Some(clock::now() + SETTLE);
        }
        focus
    }

    fn pending_connected(&self, network: &Network) -> bool {
        self.pending()
            .is_some_and(|(interface, ssid)| {
                network
                    .wifi
                    .iter()
                    .filter(|device| device.interface == interface)
                    .flat_map(|device| &device.networks)
                    .any(|network| network.connected && network.ssid == ssid)
            })
    }

    fn sync_error(&mut self, network: &Network) -> Option<Task<super::Message>> {
        if self.seen.0 == network.errors && self.seen.1 == network.error {
            return None;
        }
        self.seen = (network.errors, network.error.clone());
        let error = network.error.as_ref()?;
        self.set_error(net_view::error_text(network));
        // Any failure can come from a wrong typed password.
        let typed = self
            .pending
            .as_ref()
            .is_some_and(|pending| {
                pending.step == Step::Typed
                    && pending.interface == error.interface
                    && pending.ssid == error.ssid
            });
        if !typed && net_view::password_retry(network).is_none() {
            return None;
        }
        self.set_pending(Some(Pending {
            interface: error.interface.clone(),
            ssid: error.ssid.clone(),
            step: Step::Asks,
        }));
        Some(operation::focus(PASSWORD))
    }

    pub fn update(
        &mut self,
        message: Message,
        inputs: Inputs<'_>,
        effects: &mut Vec<Effect>,
        panel: &mut Vec<PanelEffect>,
    ) -> Task<super::Message> {
        let network = &inputs.net.network;
        let mut focus = Task::none();
        let acts = matches!(
            message,
            Message::Network { .. }
                | Message::Disconnect(_)
                | Message::ForgetNetwork { .. }
                | Message::Device(_)
                | Message::DisconnectDevice(_)
                | Message::Forget(_)
        );
        if acts
            && self
                .settles
                .is_some_and(|until| clock::now() < until)
        {
            return focus;
        }
        match message {
            Message::Tab(tab) => self.tab = tab,
            Message::SetWifi(on) => {
                if model::wifi_switchable(network) {
                    effects.push(Effect::Net(NetCommand::SetWifiEnabled(on)));
                }
            }
            Message::SetBluetooth(on) => {
                if inputs.net.bluetooth.adapter.is_some() {
                    effects.push(Effect::Net(NetCommand::SetBluetoothPowered(on)));
                }
            }
            Message::Network { interface, ssid } => {
                focus = self.select(network, interface, ssid, effects);
            }
            Message::Password(text) => {
                if let Some(prompt) = &mut self.prompt {
                    prompt.dots = Secret("•".repeat(text.0.chars().count()));
                }
                self.password = text;
            }
            Message::Submit => self.submit(effects),
            Message::CopyIp(interface) => {
                if let Some(addresses) = model::addresses(network, &interface) {
                    panel.push(PanelEffect::Clipboard(Request::CopyText(
                        addresses.ip.clone(),
                    )));
                    self.copied = Some((addresses.ip.clone(), clock::now() + COPIED));
                }
            }
            Message::Disconnect(interface) => {
                self.set_error(None);
                effects.push(Effect::Net(NetCommand::Disconnect { interface }));
            }
            Message::ForgetNetwork { interface, ssid } => {
                if self.pending() == Some((interface.as_str(), ssid.as_str())) {
                    self.set_pending(None);
                }
                self.set_error(None);
                effects.push(Effect::Net(NetCommand::Forget {
                    interface,
                    ssid,
                }));
            }
            Message::Device(path) => {
                if let Some(device) = inputs
                    .net
                    .bluetooth
                    .devices
                    .iter()
                    .find(|device| device.path == path)
                {
                    match net_view::bluetooth_action(device) {
                        // Only the button disconnects, so a late second click does not.
                        BtAction::Disconnect => {}
                        BtAction::Connect => effects.push(Effect::Net(NetCommand::BtConnect(path))),
                        BtAction::Pair => effects.push(Effect::Net(NetCommand::BtPair(path))),
                    }
                }
            }
            Message::DisconnectDevice(path) => {
                effects.push(Effect::Net(NetCommand::BtDisconnect(path)));
            }
            Message::Forget(path) => effects.push(Effect::Net(NetCommand::BtForget(path))),
            Message::Default(kind, name) => {
                effects.push(Effect::Audio(AudioCommand::SetDefault(
                    kind, name,
                )));
            }
            Message::Nmtui => panel.push(launch(terminal::argv(
                Window::Floating,
                Exit::Close,
                [String::from("nmtui")],
            ))),
            Message::Blueman => panel.push(launch([String::from("blueman-manager")])),
            Message::Mixer => panel.push(launch([String::from("pavucontrol")])),
        }
        self.sync_prompt(network);
        focus
    }

    fn select(
        &mut self,
        network: &Network,
        interface: String,
        ssid: String,
        effects: &mut Vec<Effect>,
    ) -> Task<super::Message> {
        let Some(row) = network
            .wifi
            .iter()
            .filter(|device| device.interface == interface)
            .flat_map(|device| &device.networks)
            .find(|network| network.ssid == ssid)
        else {
            return Task::none();
        };
        if !model::network_clickable(row) {
            return Task::none();
        }
        self.set_error(None);
        match net_view::select_network(row) {
            // Only the button disconnects, so a late second click does not.
            Selection::Disconnect => {}
            Selection::Connect => {
                self.set_pending(Some(Pending {
                    interface: interface.clone(),
                    ssid: ssid.clone(),
                    step: Step::Saved,
                }));
                effects.push(Effect::Net(NetCommand::Connect {
                    interface,
                    ssid,
                }));
            }
            Selection::AskPassword => {
                self.set_pending(Some(Pending {
                    interface,
                    ssid,
                    step: Step::Asks,
                }));
                return operation::focus(PASSWORD);
            }
            Selection::Unsupported => {
                self.set_pending(None);
                self.set_error(Some(UNSUPPORTED_TEXT.to_owned()));
            }
        }
        Task::none()
    }

    fn submit(&mut self, effects: &mut Vec<Effect>) {
        if self.password.is_empty() {
            return;
        }
        let Some(pending) = self
            .pending
            .as_mut()
            .filter(|pending| pending.step == Step::Asks)
        else {
            return;
        };
        pending.step = Step::Typed;
        let psk = Psk::new(std::mem::take(&mut self.password.0));
        effects.push(Effect::Net(NetCommand::ConnectPsk {
            interface: pending.interface.clone(),
            ssid: pending.ssid.clone(),
            psk,
        }));
        self.set_error(None);
        // The rows below move up when the field goes.
        self.settles = Some(clock::now() + SETTLE);
    }

    fn asks_password(&self, interface: &str, network: &deskshell_net::WifiNetwork) -> bool {
        !network.connected
            && network.security.is_personal()
            && self
                .pending
                .as_ref()
                .is_some_and(|pending| {
                    pending.step == Step::Asks
                        && pending.interface == interface
                        && pending.ssid == network.ssid
                })
    }

    /// A number for the network whose password field is on screen.
    pub fn password_prompt(&self, inputs: Inputs<'_>) -> Option<u64> {
        let network = &inputs.net.network;
        let page = self
            .tab
            .shown(model::has_devices(inputs.system));
        let shown = page == Tab::Network && network.wifi_enabled && self.asking(network).is_some();
        shown.then_some(self.asked)
    }

    pub fn view<'a>(
        &'a self,
        theme: &'a Theme,
        inputs: Inputs<'a>,
        derived: &'a Derived,
    ) -> Element<'a, Message> {
        let colors = &theme.colors;
        let devices = model::has_devices(inputs.system);
        let current = self.tab.shown(devices);
        let mut tabs = segments(colors.accent, colors.container_high)
            .radius(18.0)
            .spacing(4.0);
        for &(tab, name, symbol) in &Tab::ALL {
            if tab == Tab::Devices && !devices {
                continue;
            }
            // Four equal tabs leave a bold "Bluetooth" no room, so they share by label length.
            let width = if devices {
                Length::FillPortion(u16::try_from(name.len()).map_or(1, |len| len + 4))
            } else {
                Length::Fill
            };
            let look = |lit: bool| {
                let (ink, weight) = if lit {
                    (colors.accent_text, Weight::Bold)
                } else {
                    (colors.text_secondary, Weight::Normal)
                };
                container(
                    row![
                        icon(symbol)
                            .size(18.0)
                            .fill(lit)
                            .color(ink),
                        label(theme, name, 13.0, weight, ink),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                )
                .center(Length::Fill)
                .width(width)
                .into()
            };
            tabs = tabs.push(
                current == tab,
                [look(false), look(true)],
                Message::Tab(tab),
            );
        }
        let tabs = card(tabs, colors.container_high, 22.0)
            .padding(4)
            .height(44);
        let page = match current {
            Tab::Network => self.network_page(theme, inputs, derived),
            Tab::Bluetooth => bluetooth_page(theme, inputs, derived),
            Tab::Audio => audio_page(theme, inputs),
            Tab::Devices => devices_page(theme, inputs, derived),
        };
        card(
            column![tabs, page].spacing(10),
            colors.container,
            module_radius(theme),
        )
        .padding(12)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

    fn network_page<'a>(
        &'a self,
        theme: &'a Theme,
        inputs: Inputs<'a>,
        derived: &'a Derived,
    ) -> Element<'a, Message> {
        let colors = &theme.colors;
        let network = &inputs.net.network;
        let message = model::network_message(network).map(|text| {
            (
                Line::Message,
                note(theme, text, colors.text_secondary),
            )
        });
        let wired = network
            .wired
            .iter()
            .zip(&derived.wired)
            .map(|(device, detail)| {
                (
                    Line::Wired(hashed(&device.interface)),
                    wired_row(
                        theme,
                        device,
                        detail,
                        self.copied(device.addresses.as_ref()),
                    ),
                )
            });
        let header =
            model::wifi_header(network).then(|| (Line::Header, wifi_header(theme, network)));
        let networks = derived
            .networks
            .iter()
            .filter(|_| network.wifi_enabled)
            .filter_map(|&(device, entry)| {
                let device = network.wifi.get(device)?;
                let entry = device.networks.get(entry)?;
                Some((
                    Line::Network(hashed((&device.interface, &entry.ssid))),
                    self.network_row(theme, device, entry),
                ))
            });
        // By key, so a row keeps its state and its field when the list changes around it.
        let list = presence_column()
            .cross(Length::Fill)
            .spacing(4)
            .still(true)
            .extend(
                message
                    .into_iter()
                    .chain(wired)
                    .chain(header)
                    .chain(networks)
                    .map(|(line, row)| (line, false, row)),
            );
        let mut errors = presence_column()
            .cross(Length::Fill)
            .padding(Padding { top: 4.0, ..Padding::ZERO });
        if let Some((error, leaving)) = self
            .leaving_error
            .merge(self.error.as_slice(), |_| &())
            .next()
        {
            errors = errors.push((), leaving, uncover_y(failure(theme, error)));
        }
        column![
            list_view(column![list, errors].width(Length::Fill)),
            pill_button(theme, "terminal", "nmtui")
                .height(36.0)
                .on_press(Message::Nmtui),
        ]
        .spacing(8)
        .height(Length::Fill)
        .into()
    }

    fn network_row<'a>(
        &'a self,
        theme: &'a Theme,
        device: &'a WifiDevice,
        network: &'a deskshell_net::WifiNetwork,
    ) -> Element<'a, Message> {
        let colors = &theme.colors;
        let interface = device.interface.as_str();
        let connected = network.connected;
        let addresses = device
            .addresses
            .as_ref()
            .filter(|_| connected);
        let asks = self.asks_password(interface, network);
        let left = self
            .leaving_prompts
            .merge(&[], |prompt| &prompt.asked)
            .map(|(prompt, _)| prompt)
            .find(|prompt| prompt.interface == interface && prompt.ssid == network.ssid);
        let text = if asks { Some(&self.password) } else { left.map(|prompt| &prompt.dots) };
        let field = text.is_some();
        let mut top = Row::with_capacity(5)
            .spacing(12)
            .height(NETWORK_HEIGHT)
            .align_y(Alignment::Center)
            .push(
                icon(net_view::signal_icon(network.strength))
                    .fill(true)
                    .color(if connected { colors.accent } else { colors.text_secondary }),
            )
            .push(elided(
                theme,
                &network.ssid,
                13.0,
                Weight::Semibold,
                colors.text_primary,
            ));
        let status = model::network_status(network);
        if !status.is_empty() {
            top = top.push(label(
                theme,
                status,
                12.0,
                Weight::Normal,
                colors.text_muted,
            ));
        }
        if self.copied(addresses) {
            top = top.push(copied_label(theme));
        }
        if connected {
            top = top.push(dot(colors.success));
        }
        if model::network_locked(network) {
            top = top.push(
                icon("lock")
                    .size(16.0)
                    .color(colors.text_muted),
            );
        }
        // The tooltip covers the name and not the button, which does something else.
        let top = match addresses {
            Some(addresses) => address_tip(theme, top, addresses),
            None => top.into(),
        };
        let forget = model::network_forgettable(network);
        let stop = stop_text(connected, network.state == ConnState::Connecting);
        let button = stop.map(|text| {
            let button = stop_button(theme, text, true, || {
                Message::Disconnect(interface.to_owned())
            });
            container(button).padding(Padding { left: 12.0, ..Padding::ZERO })
        });
        let cross = forget.then(|| {
            forget_button(theme, || Message::ForgetNetwork {
                interface: interface.to_owned(),
                ssid: network.ssid.clone(),
            })
        });
        let (_, right) = action_room(button.is_some(), forget);
        // Two slots, so a press on the button does not go to the X that replaces it.
        let row = row![top, slot(button), slot(cross)].align_y(Alignment::Center);
        let clickable = !connected && model::network_clickable(network);
        let hover = match (connected, field) {
            (true, _) => colors.container,
            (_, true) => Color::TRANSPARENT,
            _ => colors.container_high,
        };
        let mut head =
            pressable(container(row).padding(Padding { left: 12.0, right, ..Padding::ZERO }))
                .width(Length::Fill)
                .fill(Color::TRANSPARENT, hover)
                .radius(nested_radius(theme, 18.0));
        if addresses.is_some() {
            head = head.on_press_with(|| Message::CopyIp(interface.to_owned()));
        } else if clickable {
            head = head.on_press_with(|| Message::Network {
                interface: interface.to_owned(),
                ssid: network.ssid.clone(),
            });
        }
        let mut password = presence_column().cross(Length::Fill);
        if let Some(text) = text {
            // Another key drops the focus and the text with the state of the field that asked.
            let input = presence_column()
                .cross(Length::Fill)
                .still(true)
                .push(
                    if asks { self.asked } else { LEFT },
                    false,
                    password_row(theme, asks, text),
                );
            let input = container(input).padding(Padding {
                left: 12.0,
                right: 12.0,
                bottom: 8.0,
                top: 0.0,
            });
            password = password.push((), !asks, uncover_y(input));
        }
        let content = column![head, password];
        let background = if connected {
            colors.accent_container
        } else if field {
            colors.container_high
        } else {
            Color::TRANSPARENT
        };
        card(content, background, nested_radius(theme, 18.0))
            .width(Length::Fill)
            .into()
    }
}

fn password_row<'a>(theme: &'a Theme, asks: bool, text: &'a Secret) -> Element<'a, Message> {
    let colors = theme.colors;
    let vertical = (PASSWORD_HEIGHT - 13.0 * LINE) / 2.0;
    let mut input = text_input("Password", &text.0);
    if asks {
        input = input.id(PASSWORD);
    }
    let input = input
        .secure(true)
        .on_input(|text| Message::Password(Secret(text)))
        .on_submit(Message::Submit)
        .font(theme.font(Weight::Normal))
        .thai_font(theme.thai_font(Weight::Normal))
        .size(13)
        .line_height(LineHeight::Relative(LINE))
        .padding(Padding { top: vertical, right: 12.0, bottom: vertical, left: 12.0 })
        .placeholder_indent(6.0)
        .width(Length::Fill)
        .style(move |_, status| {
            let focused = matches!(status, text_input::Status::Focused { .. });
            text_input::Style {
                background: Background::Color(colors.container_high),
                border: Border {
                    radius: 11.0.into(),
                    width: 1.0,
                    color: if focused { colors.tint } else { Color::TRANSPARENT },
                },
                placeholder: colors.text_muted,
                value: colors.text_primary,
                selection: colors.accent,
                caret: colors.tint,
            }
        });
    let send =
        button(container(icon("arrow_forward").color(colors.accent_text)).center(PASSWORD_HEIGHT))
            .padding(0)
            .width(PASSWORD_HEIGHT)
            .height(PASSWORD_HEIGHT)
            .on_press(Message::Submit)
            .style(move |_, _| button::Style {
                background: Some(Background::Color(colors.accent)),
                border: Border { radius: 11.0.into(), ..Border::default() },
                ..button::Style::default()
            });
    row![
        container(input)
            .height(PASSWORD_HEIGHT)
            .center_y(PASSWORD_HEIGHT),
        send
    ]
    .spacing(6)
    .into()
}

fn launch(argv: impl IntoIterator<Item = String>) -> PanelEffect {
    PanelEffect::Spawn { argv: crate::panel::app_argv(argv), cwd: None }
}

fn list_view<'a>(list: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    scroll(list)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

fn note<'a>(theme: &Theme, text: &'a str, color: Color) -> Element<'a, Message> {
    container(label(theme, text, 12.0, Weight::Normal, color))
        .padding(4)
        .width(Length::Fill)
        .into()
}

fn failure<'a>(theme: &Theme, text: &'a str) -> Element<'a, Message> {
    container(
        mixed(theme, text, Tone::Primary, Weight::Normal)
            .size(12)
            .line_height(LineHeight::Relative(LINE))
            .color(theme.colors.danger)
            .wrapping(Wrapping::WordOrGlyph),
    )
    .padding(4)
    .width(Length::Fill)
    .into()
}

fn dot<'a>(color: Color) -> Element<'a, Message> {
    card(Space::new(), color, 4.0)
        .width(8)
        .height(8)
        .into()
}

fn copied_label<'a>(theme: &Theme) -> Element<'a, Message> {
    label(
        theme,
        "IP copied",
        12.0,
        Weight::Normal,
        theme.colors.success,
    )
    .into()
}

fn address_tip<'a>(
    theme: &'a Theme,
    content: impl Into<Element<'a, Message>>,
    addresses: &'a Addresses,
) -> Element<'a, Message> {
    let colors = &theme.colors;
    let text = |text: &'a str, color: Color| label(theme, text, 12.0, Weight::Normal, color);
    let line = |name: &'a str, value: Element<'a, Message>| {
        row![container(text(name, colors.text_secondary)).width(64), value]
    };
    let mut lines = column![line(
        "IP",
        text(&addresses.ip, colors.text_primary).into()
    )]
    .spacing(4);
    if !addresses.gateway.is_empty() {
        lines = lines.push(line(
            "Gateway",
            text(&addresses.gateway, colors.text_primary).into(),
        ));
    }
    for (index, server) in addresses
        .dns
        .iter()
        .take(DNS_SHOWN)
        .enumerate()
    {
        lines = lines.push(line(
            if index == 0 { "DNS" } else { "" },
            text(server, colors.text_primary).into(),
        ));
    }
    let hidden = addresses
        .dns
        .len()
        .saturating_sub(DNS_SHOWN);
    if hidden > 0 {
        let count = model::number(u8::try_from(hidden).unwrap_or(u8::MAX));
        let more = row![
            text("+", colors.text_secondary),
            text(count, colors.text_secondary),
            text(" more", colors.text_secondary),
        ];
        lines = lines.push(line("", more.into()));
    }
    let body = lines
        .push(container(divider::horizontal(theme)).padding([2, 0]))
        .push(text("Click to copy IP", colors.text_secondary))
        // The divider made it fill the window.
        .width(Length::Shrink);
    card_tip(theme, content, body, Position::Bottom)
}

fn stop_text(connected: bool, connecting: bool) -> Option<&'static str> {
    if connected { Some("Disconnect") } else { connecting.then_some("Cancel") }
}

fn stop_button<'a>(
    theme: &'a Theme,
    text: &'a str,
    enabled: bool,
    message: impl Fn() -> Message,
) -> Element<'a, Message> {
    pill_button(theme, "", text)
        .base(theme.colors.container_highest)
        .ink(theme.colors.text_primary)
        .height(BUTTON_HEIGHT)
        .width(BUTTON_WIDTH)
        .on_press_maybe(enabled.then(message))
        .into()
}

/// The width of the button or the X of a row, and the padding after it.
fn action_room(button: bool, forget: bool) -> (f32, f32) {
    match (button, forget) {
        (true, _) => (BUTTON_WIDTH, 10.0),
        (_, true) => (18.0 + 2.0 * 8.0, 4.0),
        _ => (0.0, 12.0),
    }
}

/// The click area reaches 8 px past the icon, so the row pads that much less around it.
fn forget_button<'a>(theme: &Theme, message: impl Fn() -> Message + 'a) -> Element<'a, Message> {
    pressable(icon("close").size(18.0))
        .padding(8)
        .ink(theme.colors.text_muted, theme.colors.danger)
        .on_press_with(message)
        .into()
}

fn wired_row<'a>(
    theme: &'a Theme,
    device: &'a deskshell_net::WiredDevice,
    detail: &'a str,
    copied: bool,
) -> Element<'a, Message> {
    let colors = &theme.colors;
    let connected = device.connected();
    let addresses = device
        .addresses
        .as_ref()
        .filter(|_| connected);
    let (box_color, ink) = if connected {
        (colors.success_container, colors.success)
    } else {
        (colors.container_high, colors.text_secondary)
    };
    let mut content = Row::with_capacity(4)
        .spacing(12)
        .align_y(Alignment::Center)
        .push(
            card(
                icon("lan")
                    .size(22.0)
                    .fill(true)
                    .color(ink),
                box_color,
                14.0,
            )
            .center(40),
        )
        .push(elided(
            theme,
            &device.interface,
            14.0,
            Weight::Semibold,
            colors.text_primary,
        ));
    if copied && connected {
        content = content.push(copied_label(theme));
    } else if !detail.is_empty() {
        content = content.push(label(
            theme,
            detail,
            13.0,
            Weight::Normal,
            colors.text_secondary,
        ));
    }
    if connected {
        content = content.push(dot(colors.success));
    }
    let base = colors.container_high;
    let row = pressable(
        container(content)
            .padding(Padding { left: 12.0, right: 16.0, ..Padding::ZERO })
            .center_y(64),
    )
    .width(Length::Fill)
    .height(64)
    .fill(base, lift(base))
    .radius(nested_radius(theme, 18.0));
    match addresses {
        Some(addresses) => address_tip(
            theme,
            row.on_press_with(|| Message::CopyIp(device.interface.clone())),
            addresses,
        ),
        None => row.into(),
    }
}

fn wifi_header<'a>(theme: &'a Theme, network: &'a Network) -> Element<'a, Message> {
    let colors = &theme.colors;
    let on = network.wifi_enabled;
    let status = model::wifi_status(network).map(|(status, warning)| {
        label(
            theme,
            status,
            12.0,
            Weight::Normal,
            if warning { colors.danger } else { colors.text_muted },
        )
    });
    let content = Row::with_capacity(4)
        .spacing(12)
        .align_y(Alignment::Center)
        .push(
            container(
                icon(if on { "wifi" } else { "wifi_off" })
                    .size(22.0)
                    .color(if on { colors.text_primary } else { colors.text_muted }),
            )
            .center(40),
        )
        .push(
            container(label(
                theme,
                "Wi-Fi",
                14.0,
                Weight::Medium,
                if on { colors.text_primary } else { colors.text_secondary },
            ))
            .width(Length::Fill),
        )
        .push(slot(status))
        .push(switch(
            theme,
            on,
            model::wifi_switchable(network).then_some(Message::SetWifi),
        ));
    card(
        content,
        colors.container,
        nested_radius(theme, 18.0),
    )
    .padding([0, 12])
    .width(Length::Fill)
    .height(52)
    .center_y(52)
    .into()
}

fn bluetooth_page<'a>(
    theme: &'a Theme,
    inputs: Inputs<'a>,
    derived: &'a Derived,
) -> Element<'a, Message> {
    let colors = &theme.colors;
    let bluetooth = &inputs.net.bluetooth;
    let adapter = bluetooth.adapter.as_ref();
    let powered = adapter.is_some_and(|adapter| adapter.powered);
    let status = adapter
        .is_some_and(|adapter| adapter.discovering)
        .then(|| {
            label(
                theme,
                "Scanning…",
                12.0,
                Weight::Normal,
                colors.text_muted,
            )
        });
    let header = row![
        container(label(
            theme,
            "Bluetooth",
            14.0,
            Weight::Bold,
            colors.text_primary,
        ))
        .width(Length::Fill),
        slot(status),
        switch(
            theme,
            powered,
            adapter
                .is_some()
                .then_some(Message::SetBluetooth),
        ),
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    // By key, so a press stays with its device when another one comes.
    let mut list = presence_column()
        .cross(Length::Fill)
        .spacing(4)
        .still(true);
    if adapter.is_none() {
        let text = "No Bluetooth adapter available";
        list = list.push(
            None,
            false,
            note(theme, text, colors.text_secondary),
        );
    }
    if powered {
        for &index in &derived.bluetooth {
            if let Some(device) = bluetooth.devices.get(index) {
                list = list.push(
                    Some(hashed(&device.path)),
                    false,
                    bluetooth_row(theme, device),
                );
            }
        }
    }
    let mut errors = presence_column()
        .cross(Length::Fill)
        .padding(Padding { top: 4.0, ..Padding::ZERO });
    if let Some(error) = &derived.bluetooth_error {
        errors = errors.push((), false, uncover_y(failure(theme, error)));
    }
    column![
        container(header).padding(Padding { left: 4.0, ..Padding::ZERO }),
        list_view(column![list, errors].width(Length::Fill)),
        pill_button(theme, "open_in_new", "Blueman").on_press(Message::Blueman),
    ]
    .spacing(8)
    .height(Length::Fill)
    .into()
}

fn bluetooth_row<'a>(
    theme: &'a Theme,
    device: &'a deskshell_net::BtDevice,
) -> Element<'a, Message> {
    let colors = &theme.colors;
    let connected = device.connected;
    let names = column![
        elided(
            theme,
            model::bluetooth_name(device),
            13.0,
            Weight::Semibold,
            colors.text_primary
        ),
        label(
            theme,
            model::bluetooth_status(device),
            12.0,
            Weight::Normal,
            colors.text_secondary,
        ),
    ]
    .width(Length::Fill);
    let mut content = Row::with_capacity(4)
        .spacing(12)
        .align_y(Alignment::Center)
        .push(
            icon(net_view::device_icon(&device.icon))
                .fill(connected)
                .color(if connected { colors.accent } else { colors.text_secondary }),
        )
        .push(names);
    let forget = model::bluetooth_forgettable(device);
    let stop = stop_text(connected, device.state == BtState::Connecting);
    let (action, right) = action_room(stop.is_some(), forget);
    let battery = device.battery.map(|battery| {
        let color = if battery < model::BATTERY_LOW { colors.danger } else { colors.success };
        container(label(
            theme,
            percent(battery),
            12.0,
            Weight::Semibold,
            color,
        ))
        .padding(Padding { right: BUTTON_WIDTH + 22.0 - action - right, ..Padding::ZERO })
    });
    let button = stop.map(|text| {
        let settled = device.state != BtState::Disconnecting;
        stop_button(theme, text, settled, || {
            Message::DisconnectDevice(device.path.clone())
        })
    });
    let cross = forget.then(|| forget_button(theme, || Message::Forget(device.path.clone())));
    let tail = row![slot(battery), slot(button), slot(cross)].align_y(Alignment::Center);
    if device.battery.is_some() || stop.is_some() || forget {
        content = content.push(tail);
    }
    let background = if connected { colors.accent_container } else { Color::TRANSPARENT };
    let hover = if connected { background } else { colors.container_high };
    let row = pressable(
        container(content)
            .padding(Padding { left: 12.0, right, ..Padding::ZERO })
            .center_y(50),
    )
    .width(Length::Fill)
    .height(50)
    .fill(background, hover)
    .radius(nested_radius(theme, 14.0));
    if connected {
        return row.into();
    }
    row.on_press_with(|| Message::Device(device.path.clone()))
        .into()
}

fn devices_page<'a>(
    theme: &'a Theme,
    inputs: Inputs<'a>,
    derived: &'a Derived,
) -> Element<'a, Message> {
    let colors = &theme.colors;
    let header = container(label(
        theme,
        "Devices",
        14.0,
        Weight::Bold,
        colors.text_primary,
    ))
    .width(Length::Fill);
    let list = Column::with_children(
        inputs
            .system
            .ups
            .map(|ups| ups_row(theme, ups, derived))
            .into_iter()
            .chain(
                inputs
                    .system
                    .peripherals
                    .iter()
                    .map(|peripheral| peripheral_row(theme, peripheral)),
            ),
    )
    .spacing(4)
    .width(Length::Fill);
    column![container(header).padding(Padding { left: 4.0, ..Padding::ZERO }), list_view(list),]
        .spacing(8)
        .height(Length::Fill)
        .into()
}

fn peripheral_row<'a>(theme: &'a Theme, peripheral: &'a Peripheral) -> Element<'a, Message> {
    let colors = &theme.colors;
    let connected = peripheral.connected;
    let names = column![
        elided(
            theme,
            &peripheral.name,
            13.0,
            Weight::Semibold,
            colors.text_primary
        ),
        label(
            theme,
            model::peripheral_status(peripheral),
            12.0,
            Weight::Normal,
            colors.text_secondary,
        ),
    ]
    .width(Length::Fill);
    let mut content = Row::with_capacity(3)
        .spacing(12)
        .align_y(Alignment::Center)
        .push(
            icon(model::peripheral_icon(peripheral.kind))
                .fill(connected)
                .color(if connected { colors.accent } else { colors.text_secondary }),
        )
        .push(names);
    if let Some(charge) = peripheral.charge {
        let color = if charge.is_low() { colors.danger } else { colors.success };
        content = content.push(label(
            theme,
            model::charge_text(charge),
            12.0,
            Weight::Semibold,
            color,
        ));
    }
    let background = if connected { colors.accent_container } else { Color::TRANSPARENT };
    card(content, background, nested_radius(theme, 14.0))
        .padding(Padding { left: 12.0, right: 12.0, ..Padding::ZERO })
        .width(Length::Fill)
        .height(50)
        .center_y(50)
        .into()
}

fn ups_row<'a>(theme: &'a Theme, ups: Ups, derived: &'a Derived) -> Element<'a, Message> {
    let colors = &theme.colors;
    let ready = matches!(ups, Ups::Ready(_));
    let on_battery = matches!(ups, Ups::Ready(status) if status.on_battery);
    let failed = matches!(ups, Ups::Ready(status) if status.failed);
    let glyph = if on_battery || failed {
        colors.danger
    } else if ready {
        colors.accent
    } else {
        colors.text_secondary
    };
    let names = column![
        label(
            theme,
            "UPS",
            13.0,
            Weight::Semibold,
            colors.text_primary
        ),
        elided(
            theme,
            &derived.ups_detail,
            12.0,
            Weight::Normal,
            colors.text_secondary,
        ),
    ]
    .width(Length::Fill);
    let mut content = Row::with_capacity(3)
        .spacing(12)
        .align_y(Alignment::Center)
        .push(
            icon(model::ups_icon(ups))
                .fill(ready)
                .color(glyph),
        )
        .push(names);
    if !derived.ups_charge.is_empty() {
        let color = if derived.ups_low { colors.danger } else { colors.success };
        content = content.push(label(
            theme,
            &derived.ups_charge,
            12.0,
            Weight::Semibold,
            color,
        ));
    }
    let background = if failed {
        colors.danger_container
    } else if ready {
        colors.accent_container
    } else {
        Color::TRANSPARENT
    };
    card(content, background, nested_radius(theme, 14.0))
        .padding(Padding { left: 12.0, right: 12.0, ..Padding::ZERO })
        .width(Length::Fill)
        .height(50)
        .center_y(50)
        .into()
}

fn audio_page<'a>(theme: &'a Theme, inputs: Inputs<'a>) -> Element<'a, Message> {
    let sections = column![
        audio_section(
            theme,
            inputs,
            DeviceKind::Sink,
            "Output",
            "speaker"
        ),
        audio_section(
            theme,
            inputs,
            DeviceKind::Source,
            "Input",
            "mic_external_on"
        ),
    ]
    .spacing(4)
    .width(Length::Fill);
    column![list_view(sections), pill_button(theme, "tune", "Mixer").on_press(Message::Mixer),]
        .spacing(8)
        .height(Length::Fill)
        .into()
}

fn audio_section<'a>(
    theme: &'a Theme,
    inputs: Inputs<'a>,
    kind: DeviceKind,
    name: &'a str,
    symbol: &'a str,
) -> Element<'a, Message> {
    let colors = &theme.colors;
    let current = inputs
        .audio
        .device(kind)
        .map(|device| device.name.as_str());
    let header = row![
        icon(symbol).color(colors.text_secondary),
        label(
            theme,
            name,
            14.0,
            Weight::Bold,
            colors.text_primary
        ),
    ]
    .spacing(10)
    .height(30)
    .align_y(Alignment::Center);
    let mut section = presence_column()
        .cross(Length::Fill)
        .spacing(4)
        .still(true)
        .push(
            None,
            false,
            container(header).padding(Padding { left: 4.0, ..Padding::ZERO }),
        );
    for device in inputs.audio.devices(kind) {
        let selected = current == Some(device.name.as_str());
        let mut content = Row::with_capacity(2)
            .spacing(10)
            .align_y(Alignment::Center)
            .push(elided(
                theme,
                device.label(),
                13.0,
                if selected { Weight::Semibold } else { Weight::Normal },
                if selected { colors.text_primary } else { colors.text_secondary },
            ));
        if selected {
            content = content.push(
                icon("check")
                    .size(18.0)
                    .color(colors.accent),
            );
        }
        let background = if selected { colors.accent_container } else { Color::TRANSPARENT };
        let hover = if selected { background } else { colors.container_high };
        section = section.push(
            Some(hashed(&device.name)),
            false,
            pressable(container(content).center_y(40))
                .padding([0, 12])
                .width(Length::Fill)
                .height(40)
                .fill(background, hover)
                .radius(12.0)
                .on_press_with(move || Message::Default(kind, device.name.clone())),
        );
    }
    container(section)
        .padding(Padding { bottom: 8.0, ..Padding::ZERO })
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asks(ssid: &str) -> Option<Pending> {
        Some(Pending { interface: "wlan0".into(), ssid: ssid.into(), step: Step::Asks })
    }

    #[test]
    fn the_password_stays_out_of_debug_output() {
        let message = Message::Password(Secret::new("hunter2-secret"));
        let text = format!("{message:?}");
        assert!(!text.contains("hunter2"), "{text}");
        let connections =
            Connections { password: Secret::new("hunter2-secret"), ..Connections::default() };
        let text = format!("{connections:?}");
        assert!(!text.contains("hunter2"), "{text}");
    }

    #[test]
    fn a_new_pending_network_empties_the_field() {
        let mut connections = Connections {
            password: Secret::new("abc"),
            pending: asks("Home"),
            ..Connections::default()
        };
        connections.set_pending(asks("Home"));
        assert_eq!(connections.password_len(), 3);
        connections.set_pending(asks("Cafe"));
        assert_eq!(connections.password_len(), 0);
    }

    #[test]
    fn a_new_address_is_not_the_copied_one() {
        let start = Instant::now();
        let addresses =
            |ip: &str| Addresses { ip: ip.to_owned(), gateway: String::new(), dns: Vec::new() };
        let mut connections = Connections {
            copied: Some(("192.0.2.20".into(), start + COPIED)),
            ..Connections::default()
        };
        assert!(connections.copied(Some(&addresses("192.0.2.20"))));
        assert!(!connections.copied(Some(&addresses("192.0.2.21"))));
        assert!(!connections.copied(None));
        assert_eq!(connections.next_deadline(), Some(start + COPIED));
        connections.expire(start + COPIED);
        assert!(!connections.copied(Some(&addresses("192.0.2.20"))));
    }
}
