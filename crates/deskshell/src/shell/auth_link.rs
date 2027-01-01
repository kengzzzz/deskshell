//! The shell's side of the auth surfaces: their layer surfaces, service feeds and requests.

use std::sync::Arc;
use std::time::Instant;

use deskshell_auth::touch::TouchState;
use deskshell_hypr::Notice;
use deskshell_ipc::{self as ipc, Request as IpcRequest};
use deskshell_notify::Command as NotifyCommand;
use deskshell_ui::anim::clock;
use iced::futures::{Stream, StreamExt, stream};
use iced::keyboard::{self, key};
use iced::widget::{Id, container, operation};
use iced::{Element, Event as IcedEvent, Subscription, Task, event, mouse, padding, touch, window};
use iced_exwlshell::reexport::{
    Anchor, BlurOption, KeyboardInteractivity, Layer, LayerSize, Margin, NewLayerShellSettings,
    OutputOption,
};
use tokio::sync::broadcast::{self, error::RecvError};
use tokio::sync::{mpsc, watch};
use tracing::{debug, info, warn};

use claim::Claim;

use super::popover::{Hang, Room};
use super::{LOCK_UNIT, Message, Shell, changes, session_locked};
use crate::auth::keyring::service::{self as keyring, Command as KeyringCommand};
use crate::auth::keyring::view::{CONFIRM_ID, PASSWORD_ID};
use crate::auth::{self, Auth, Event, Request, Surface, faillock};
use crate::feed::Feed;
use crate::panel;
use crate::panels::{self, Op, Panel};
use crate::{pickers, screenshot};
use deskshell_polkit::{Command as PolkitCommand, Event as PolkitEvent, Flow};

mod claim;

const UPDATES: Surface = Surface::Sheet(auth::SheetKind::Updates);

#[derive(Debug, Clone, Copy)]
struct Open {
    id: window::Id,
    output: Option<u32>,
    height: u32,
    top: i32,
    room: Room,
    /// `id` is the review panel, which draws this prompt in its own card.
    hosted: bool,
}

pub struct AuthLink {
    pub(super) state: Auth,
    surfaces: [Option<Open>; 4],
    touch: Feed<watch::Receiver<TouchState>>,
    flow: Feed<watch::Receiver<Option<Flow>>>,
    polkit_events: Feed<mpsc::UnboundedReceiver<PolkitEvent>>,
    polkit: Option<mpsc::UnboundedSender<PolkitCommand>>,
    keyring_state: Feed<watch::Receiver<keyring::State>>,
    keyring: Option<mpsc::UnboundedSender<KeyringCommand>>,
    faillock: Option<Arc<faillock::Source>>,
    requests: Vec<Request>,
    focus: Option<&'static str>,
    claim: Claim,
    /// The panel whose PIN step got an `Esc` that is still down.
    spent_escape: Option<window::Id>,
    /// The panel went away during this PIN step, so the sheet has it.
    panel_lost: bool,
}

impl AuthLink {
    pub fn new(boot: auth::Boot) -> Self {
        let (flow, polkit_events, polkit) = match boot.polkit {
            Some(link) => (
                Some(link.flow),
                Some(link.events),
                Some(link.commands),
            ),
            None => (None, None, None),
        };
        let (keyring_state, keyring) = match boot.keyring {
            Some(service) => (Some(service.state), Some(service.commands)),
            None => (None, None),
        };
        Self {
            state: Auth::default(),
            surfaces: [None; 4],
            touch: Feed::new(boot.touch),
            flow: Feed::new(flow),
            polkit_events: Feed::new(polkit_events),
            polkit,
            keyring_state: Feed::new(keyring_state),
            keyring,
            faillock: boot.faillock.map(Arc::new),
            requests: Vec::with_capacity(4),
            focus: None,
            claim: Claim::new(),
            spent_escape: None,
            panel_lost: false,
        }
    }

    fn keyboard_surface(&self) -> Option<window::Id> {
        Surface::ALL
            .into_iter()
            .filter(|surface| surface.keyboard())
            .find_map(|surface| self.surfaces[surface.index()])
            .map(|open| open.id)
    }

    pub(super) fn session_locked(&self) -> bool {
        self.claim.is_locked()
    }

    pub(super) fn surface_of(&self, id: window::Id) -> Option<Surface> {
        Surface::ALL
            .into_iter()
            .find(|surface| self.surfaces[surface.index()].is_some_and(|open| open.id == id))
    }

    /// The panel that shows the PIN step of the updates itself.
    pub(super) fn host(&self) -> Option<window::Id> {
        self.surfaces[UPDATES.index()]
            .filter(|open| open.hosted)
            .map(|open| open.id)
    }
}

impl Shell {
    pub(super) fn auth_message(&mut self, id: window::Id, message: auth::Message) -> Task<Message> {
        match message {
            auth::Message::Escape if self.auth.host() == Some(id) => {
                self.auth.spent_escape = Some(id);
            }
            auth::Message::Released(auth::Key::Escape) | auth::Message::KeyboardLeft => {
                self.auth.spent_escape = None;
            }
            _ => {}
        }
        let Some(surface) = self.auth.surface_of(id) else {
            return Task::none();
        };
        match message {
            auth::Message::Redraw => return Task::none(),
            auth::Message::Away => return self.auth_tell_away(),
            auth::Message::Clicked => return self.auth_clicked(id),
            auth::Message::Shown(_) if surface.keyboard() => self.auth.claim.prompt_drawn(),
            _ => {}
        }
        let mut requests = std::mem::take(&mut self.auth.requests);
        self.auth
            .state
            .message(surface, message, &mut requests);
        self.auth.requests = requests;
        self.auth_apply()
    }

    pub(super) fn auth_event(&mut self, event: Event) -> Task<Message> {
        if let Event::SessionLocked { locked: true, .. } = event {
            self.pick_lock_seen("the touch prompt's lock read saw the session locked");
        }
        let mut requests = std::mem::take(&mut self.auth.requests);
        let changed = self
            .auth
            .state
            .event(event, &mut requests);
        self.auth.requests = requests;
        let apply = self.auth_apply();
        if !changed {
            return apply;
        }
        let redraws = self
            .auth
            .surfaces
            .iter()
            .flatten()
            .map(|open| Task::done(Message::Auth(open.id, auth::Message::Redraw)));
        Task::batch(std::iter::once(apply).chain(redraws))
    }

    fn auth_apply(&mut self) -> Task<Message> {
        let mut tasks = Vec::with_capacity(self.auth.requests.len() + 2);
        let mut requests = std::mem::take(&mut self.auth.requests);
        for request in requests.drain(..) {
            if let Some(task) = self.auth_request(request) {
                tasks.push(task);
            }
        }
        self.auth.requests = requests;
        // What closes goes first, because its surface keeps the panel of the updates closed.
        for opens in [false, true] {
            for surface in Surface::ALL {
                if self.auth.state.visible(surface) == opens
                    && let Some(task) = self.auth_sync_surface(surface)
                {
                    tasks.push(task);
                }
            }
        }
        Task::batch(tasks)
    }

    fn auth_request(&mut self, request: Request) -> Option<Task<Message>> {
        match request {
            Request::Polkit(command) => {
                // A command that can't be sent comes back in the error and is dropped here. A
                // response in it wipes itself.
                match &self.auth.polkit {
                    Some(commands) => {
                        if let Err(error) = commands.send(command) {
                            warn!(command = ?error.0, "the polkit agent stopped, command dropped");
                        }
                    }
                    None => debug!(?command, "no polkit agent, dropped"),
                }
                None
            }
            Request::Keyring(command) => {
                match &self.auth.keyring {
                    Some(commands) => {
                        if let Err(error) = commands.send(command) {
                            warn!(command = ?error.0, "the keyring service stopped, command dropped");
                        }
                    }
                    None => debug!(?command, "no keyring prompter, dropped"),
                }
                None
            }
            Request::Notify(post) => {
                self.send_notify(NotifyCommand::Post(post));
                None
            }
            Request::Focus(id) => {
                self.auth.focus = Some(id);
                Some(operation::focus(Id::new(id)))
            }
            Request::OtherField => Some(other_field()),
            Request::ReadFaillock => {
                let source = Arc::clone(self.auth.faillock.as_ref()?);
                Some(Task::future(async move {
                    let read = tokio::task::spawn_blocking(move || faillock::read(&source))
                        .await
                        .unwrap_or_else(|_| faillock::Read {
                            config: deskshell_auth::faillock::Config::default(),
                            tally: deskshell_auth::faillock::Tally::Unknown,
                        });
                    Message::AuthEvent(Event::Faillock(read, faillock::unix_now()))
                }))
            }
            Request::ReadSessionLock(generation) => {
                let answer = move |read| {
                    Message::AuthEvent(Event::SessionLocked {
                        generation,
                        locked: touch_locked(read),
                    })
                };
                Some(match self.systemd.clone() {
                    Some(systemd) => {
                        Task::future(async move { answer(Some(session_locked(&systemd).await)) })
                    }
                    None => Task::done(answer(None)),
                })
            }
        }
    }

    fn auth_sync_surface(&mut self, surface: Surface) -> Option<Task<Message>> {
        let visible = self.auth.state.visible(surface);
        let height = self.auth.state.height(surface);
        let slot = surface.index();
        if surface == UPDATES && !visible {
            self.auth.panel_lost = false;
        }
        match self.auth.surfaces[slot] {
            None if visible && surface == UPDATES && !self.auth.panel_lost => {
                let opens = self.panel_command(Panel::AurReview, Op::Show);
                let asks = match self.aur_review_open() {
                    Some(panel) => self.auth_host_pin(panel, height),
                    None => self.auth_open_sheet(surface),
                };
                Some(Task::batch([opens, asks]))
            }
            None if visible => Some(self.auth_open_sheet(surface)),
            Some(open) if open.hosted => {
                if visible {
                    return None;
                }
                info!("the panel of the updates has its PIN answer");
                self.auth.surfaces[slot] = None;
                Some(self.margins.share_keyboard(open.id))
            }
            Some(open) if !visible => {
                info!(
                    surface = surface.namespace(),
                    "auth surface closes"
                );
                self.auth.surfaces[slot] = None;
                if surface == Surface::Keyring {
                    self.auth.focus = None;
                }
                Some(self.margins.close(open.id))
            }
            Some(open) if open.height != height => {
                self.auth.surfaces[slot] = Some(Open { height, ..open });
                Some(self.margins.layout(
                    open.id,
                    Anchor::Top,
                    sheet_size(surface, height, open.room),
                ))
            }
            _ => None,
        }
    }

    fn auth_host_pin(&mut self, panel: panels::Open<window::Id>, height: u32) -> Task<Message> {
        info!("the panel of the updates asks for the PIN");
        self.auth.surfaces[UPDATES.index()] = Some(Open {
            id: panel.id,
            output: panel.output,
            height,
            top: 0,
            room: Room::default(),
            hosted: true,
        });
        self.auth.claim.prompt_opens();
        self.auth.state.set_away(false);
        // It can have the keyboard already, and then no focus event tells it.
        if self.keyboard_focus.contains(&panel.id) {
            self.auth
                .claim
                .keyboard_moved(true, clock::now());
        }
        Task::batch([self.screenshot_yield(), self.margins.take_keyboard(panel.id)])
    }

    fn auth_open_sheet(&mut self, surface: Surface) -> Task<Message> {
        let height = self
            .auth
            .state
            .open_height(surface, &self.theme);
        let output = {
            let state = self
                .hypr_state
                .as_ref()
                .map(watch::Receiver::borrow);
            panels::choose_output(
                state
                    .as_ref()
                    .and_then(|state| state.focused_monitor.as_deref()),
                self.outputs
                    .iter()
                    .map(|output| (output.id, output.name.as_deref())),
            )
        };
        let id = window::Id::unique();
        info!(
            surface = surface.namespace(),
            "auth surface opens"
        );
        let top = self.popover_top(output);
        let room = self.bar_room(output);
        self.auth.surfaces[surface.index()] =
            Some(Open { id, output, height, top, room, hosted: false });
        let shot = if surface.keyboard() {
            self.auth.claim.prompt_opens();
            self.auth.state.set_away(false);
            self.screenshot_yield()
        } else {
            Task::none()
        };
        let settings = auth_settings(surface, output, height, room, top);
        Task::batch([
            shot,
            self.margins.hold(
                id,
                Task::done(Message::NewLayerShell { settings, id }),
            ),
        ])
    }

    /// An `Esc` that belongs to a PIN step closes no panel.
    pub(super) fn auth_takes_escape(&self, id: window::Id) -> bool {
        self.auth.host() == Some(id) || self.auth.spent_escape == Some(id)
    }

    /// The panel went away with its PIN step, so the sheet asks instead. What was typed is gone.
    pub(super) fn auth_host_closed(&mut self, id: window::Id) -> Task<Message> {
        if self.auth.host() != Some(id) {
            return Task::none();
        }
        info!("the panel of the updates closed during its PIN step");
        self.auth.surfaces[UPDATES.index()] = None;
        self.auth.panel_lost = true;
        self.auth.state.updates_moved();
        self.auth_apply()
    }

    pub(super) fn auth_view(&self, id: window::Id) -> Option<Element<'_, Message>> {
        let surface = self.auth.surface_of(id)?;
        let room = self.auth.surfaces[surface.index()]?.room;
        let sheet = self
            .auth
            .state
            .view(surface, &self.theme, room.scale_factor)
            .map(move |message| Message::Auth(id, message));
        let card = panel::hanging(sheet, room.height, room.scale_factor, false);
        Some(
            container(card)
                .padding(padding::bottom(room.edge() as f32))
                .into(),
        )
    }

    /// Panel key subscriptions pause while this holds, since they ignore the window and Enter
    /// would act on an open panel too.
    pub(super) fn auth_has_keyboard(&self) -> bool {
        Surface::ALL
            .into_iter()
            .any(|surface| surface.keyboard() && self.auth.surfaces[surface.index()].is_some())
    }

    /// Also after the PIN step, until the release of its `Esc`. A closed panel gets no release.
    fn auth_hears_keys(&self) -> bool {
        let spent = self.auth.spent_escape;
        self.auth_has_keyboard() || spent.is_some_and(|id| self.panels.panel_of(id).is_some())
    }

    /// Hyprland 0.57.2 gives the keyboard to a layer surface that maps with OnDemand focus, even
    /// while an exclusive one holds it. So no panel opens while an auth surface holds the keyboard.
    pub(super) fn auth_refuses_panel(&self, panel: Panel, op: Op) -> bool {
        if !self.auth_has_keyboard() {
            return false;
        }
        let open = self
            .panels
            .current()
            .filter(|open| open.panel == panel);
        let asks = open.is_some_and(|open| self.auth.host() == Some(open.id));
        if !asks && (op == Op::Hide || open.is_some()) {
            return false;
        }
        info!(
            panel = panel.title(),
            "an auth prompt holds the keyboard, the panel stays closed"
        );
        true
    }

    /// The tray menu takes the keyboard on demand too.
    pub(super) fn auth_refuses_menu(&self) -> bool {
        let refused = self.auth_has_keyboard();
        if refused {
            info!("an auth prompt holds the keyboard, the tray menu stays closed");
        }
        refused
    }

    /// The share picker takes the keyboard as well. While an auth prompt holds it, a pick gets an
    /// empty line at once, which the portal reads as a cancel.
    pub(super) fn auth_refuse_picker(
        &self,
        route: pickers::Route,
        request: IpcRequest,
    ) -> Result<(), IpcRequest> {
        if !self.auth_has_keyboard() || request.is_cancelled() {
            return Err(request);
        }
        match route {
            pickers::Route::SharePick => {
                info!("an auth prompt holds the keyboard, the share picker is refused");
                request.reply(ipc::Reply::Text(String::new()));
                Ok(())
            }
            _ => Err(request),
        }
    }

    /// A decoded frame maps a selector surface with the keyboard above the auth surfaces. So while
    /// an auth prompt holds the keyboard, a decoded frame cancels the selection instead.
    pub(super) fn auth_cancels_selection(&self, message: &screenshot::Message) -> bool {
        if !matches!(message, screenshot::Message::Decoded { .. }) || !self.auth_has_keyboard() {
            return false;
        }
        info!("an auth prompt holds the keyboard, the pending screenshot selection is cancelled");
        true
    }

    pub(super) fn auth_owns(&self, id: window::Id) -> bool {
        self.auth.surface_of(id).is_some()
    }

    pub(super) fn auth_opened(&self, id: window::Id) -> Task<Message> {
        match (self.auth.surface_of(id), self.auth.focus) {
            (Some(Surface::Keyring), Some(field)) => operation::focus(Id::new(field)),
            _ => Task::none(),
        }
    }

    pub(super) fn auth_closed(&mut self, id: window::Id) {
        if let Some(surface) = self.auth.surface_of(id) {
            info!(
                surface = surface.namespace(),
                "the toolkit closed an auth surface"
            );
            self.auth.surfaces[surface.index()] = None;
        }
    }

    pub(super) fn auth_sync_margins(&mut self) -> Task<Message> {
        let mut tasks = Vec::with_capacity(Surface::ALL.len());
        for surface in Surface::ALL {
            let slot = surface.index();
            let Some(open) = self.auth.surfaces[slot].filter(|open| !open.hosted) else {
                continue;
            };
            let top = self.popover_top(open.output);
            if top != open.top {
                self.auth.surfaces[slot] = Some(Open { top, ..open });
                tasks.push(
                    self.margins
                        .margin(open.id, below_bar(open.room.hang(top))),
                );
            }
        }
        Task::batch(tasks)
    }

    pub(super) fn auth_lock_changed(&mut self, locked: bool) -> Task<Message> {
        self.auth.claim.lock_changed(locked);
        self.auth
            .state
            .lock_changed(locked, clock::now());
        Task::batch([self.auth_ask_keyboard(), self.auth_tell_away()])
    }

    pub(super) fn auth_keyboard_moved(
        &mut self,
        id: window::Id,
        had: bool,
        has: bool,
    ) -> Task<Message> {
        if self.auth.keyboard_surface() != Some(id) || had == has {
            return Task::none();
        }
        self.auth
            .claim
            .keyboard_moved(has, clock::now());
        self.auth_tell_away()
    }

    /// On a press Hyprland gives the keyboard back only if another window than the last focused one
    /// lies below, and never with `follow_mouse = 3`. The press ends any menu, so this closes none.
    fn auth_clicked(&mut self, id: window::Id) -> Task<Message> {
        if self.auth.keyboard_surface() != Some(id) || self.keyboard_focus.contains(&id) {
            return Task::none();
        }
        self.margins.take_keyboard(id)
    }

    fn auth_tell_away(&mut self) -> Task<Message> {
        let away = self.auth.claim.is_away();
        match self.auth.keyboard_surface() {
            Some(id) if self.auth.state.set_away(away) => {
                info!(
                    away,
                    "the auth prompt's line about the keyboard changes"
                );
                Task::done(Message::Auth(id, auth::Message::Redraw))
            }
            _ => Task::none(),
        }
    }

    pub(super) fn auth_layer(&mut self, notice: Notice) {
        let open = self
            .auth
            .keyboard_surface()
            .and_then(|id| self.auth.surface_of(id));
        let Some(open) = open else {
            return;
        };
        match notice {
            Notice::OpenLayer(namespace) => self.auth.claim.layer_opened(namespace),
            Notice::CloseLayer(namespace) if namespace != open.namespace() => self
                .auth
                .claim
                .layer_closed(&namespace, clock::now()),
            _ => {}
        }
    }

    pub(super) fn auth_take_keyboard(&mut self) -> Task<Message> {
        let open = self.auth.keyboard_surface();
        // Ticks pile up while the loop is busy, and one behind another adds nothing.
        if open.is_some_and(|id| self.margins.holds(id)) {
            return Task::none();
        }
        self.auth_ask_keyboard()
    }

    /// Hyprland applies everything that waits behind a held frame of a surface at once, and there
    /// the two requests merge. So they go out again while the surface is without the keyboard.
    fn auth_ask_keyboard(&mut self) -> Task<Message> {
        let Some(id) = self.auth.keyboard_surface() else {
            self.auth.claim.stop();
            return Task::none();
        };
        if self
            .auth
            .claim
            .step(self.keyboard_focus.contains(&id))
        {
            self.margins.take_keyboard(id)
        } else {
            Task::none()
        }
    }

    pub(super) fn auth_output_removed(&mut self, output: u32) -> Task<Message> {
        let mut closes = Vec::new();
        for slot in &mut self.auth.surfaces {
            if let Some(open) = slot.filter(|open| open.output == Some(output) && !open.hosted) {
                closes.push(self.margins.close(open.id));
                *slot = None;
            }
        }
        closes.push(self.auth_apply());
        Task::batch(closes)
    }

    pub(super) fn auth_subscriptions(&self) -> Vec<Subscription<Message>> {
        let mut subscriptions = vec![
            Subscription::run_with(self.auth.touch.clone(), changes::<TouchState>)
                .map(|touch| Message::AuthEvent(Event::Touch(touch))),
            Subscription::run_with(self.auth.flow.clone(), changes::<Option<Flow>>)
                .map(|flow| Message::AuthEvent(Event::Flow(flow))),
            Subscription::run_with(self.auth.polkit_events.clone(), polkit_events)
                .map(|event| Message::AuthEvent(Event::Polkit(event))),
            Subscription::run_with(
                self.auth.keyring_state.clone(),
                changes::<keyring::State>,
            )
            .map(|state| Message::AuthEvent(Event::Keyring(state))),
        ];
        if self.auth.state.sheet_visible() {
            subscriptions.push(
                iced::time::every(auth::FAILLOCK_POLL)
                    .map(|_| Message::AuthEvent(Event::PollFaillock)),
            );
        }
        if self.auth.state.counting_down() {
            subscriptions.push(
                iced::time::every(auth::FAILLOCK_CLOCK)
                    .map(|_| Message::AuthEvent(Event::Clock(faillock::unix_now()))),
            );
        }
        if self.auth_hears_keys() {
            subscriptions.push(event::listen_with(auth_key));
        }
        if let (Some(id), Some(since)) = (
            self.auth.keyboard_surface(),
            self.auth.claim.away_since(),
        ) {
            subscriptions.push(Subscription::run_with((id, since), away));
        }
        if self.auth.claim.asking() {
            subscriptions.push(iced::time::every(claim::EVERY).map(|_| Message::AuthTakeKeyboard));
        }
        subscriptions
    }
}

/// One message, when the prompt has been without the keyboard for long enough to say so.
fn away(&(id, since): &(window::Id, Instant)) -> impl Stream<Item = Message> + use<> {
    stream::once(async move {
        tokio::time::sleep_until((since + claim::AWAY).into()).await;
        Message::Auth(id, auth::Message::Away)
    })
}

// iced's own next and previous leave the last field with no focus, and count the fields of every
// other surface. Without a confirm field nothing moves.
fn other_field<T: Send + 'static>() -> Task<T> {
    operation::is_focused(Id::new(CONFIRM_ID)).then(|confirm| {
        operation::focus(Id::new(if confirm {
            PASSWORD_ID
        } else {
            CONFIRM_ID
        }))
    })
}

// A press marked as a repeat is dropped. [`Auth`] also drops a press whose key was not released.
fn auth_key(event: IcedEvent, status: event::Status, window: window::Id) -> Option<Message> {
    let message = match event {
        IcedEvent::Keyboard(keyboard::Event::KeyPressed { repeat: true, .. }) => return None,
        IcedEvent::Keyboard(keyboard::Event::KeyPressed { key, .. }) => match key {
            keyboard::Key::Named(key::Named::Escape) => auth::Message::Escape,
            _ if status == event::Status::Captured => return None,
            keyboard::Key::Named(key::Named::Enter) => auth::Message::Enter,
            keyboard::Key::Named(key::Named::Tab) => auth::Message::Tab,
            _ => return None,
        },
        IcedEvent::Keyboard(keyboard::Event::KeyReleased { key, .. }) => match key {
            keyboard::Key::Named(key::Named::Escape) => auth::Message::Released(auth::Key::Escape),
            keyboard::Key::Named(key::Named::Enter) => auth::Message::Released(auth::Key::Enter),
            _ => return None,
        },
        // In here and not with the other focus messages, so it stays behind the keys before it.
        IcedEvent::Window(window::Event::Unfocused) => auth::Message::KeyboardLeft,
        IcedEvent::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
        | IcedEvent::Touch(touch::Event::FingerLifted { .. }) => auth::Message::Clicked,
        _ => return None,
    };
    Some(Message::Auth(window, message))
}

// Both failures count as unlocked. The card only informs, and the compositor hides it under a
// lock anyway.
fn touch_locked(read: Option<zbus::Result<bool>>) -> bool {
    match read {
        Some(Ok(locked)) => locked,
        Some(Err(err)) => {
            warn!(%err, "cannot read the state of {LOCK_UNIT}, the touch prompt counts it unlocked");
            false
        }
        None => {
            debug!("no systemd user manager, the touch prompt counts the session unlocked");
            false
        }
    }
}

fn polkit_events(
    feed: &Feed<mpsc::UnboundedReceiver<PolkitEvent>>,
) -> impl Stream<Item = PolkitEvent> + use<> {
    stream::iter(feed.take()).flat_map(|receiver| {
        stream::unfold(receiver, |mut receiver| async move {
            let event = receiver.recv().await?;
            Some((event, receiver))
        })
    })
}

fn below_bar(hang: Hang) -> Margin {
    Margin { top: hang.top, right: 0, bottom: 0, left: 0 }
}

pub(super) fn sheet_size(surface: Surface, height: u32, room: Room) -> LayerSize {
    LayerSize::px(
        surface.width(),
        height.max(1) + room.height as u32 + room.edge(),
    )
}

fn auth_settings(
    surface: Surface,
    output: Option<u32>,
    height: u32,
    room: Room,
    top: i32,
) -> NewLayerShellSettings {
    NewLayerShellSettings {
        size: sheet_size(surface, height, room),
        layer: Layer::Top,
        anchor: Anchor::Top,
        exclusive_zone: Some(-1),
        margin: Some(below_bar(room.hang(top))),
        keyboard_interactivity: if surface.keyboard() {
            KeyboardInteractivity::Exclusive
        } else {
            KeyboardInteractivity::None
        },
        output_option: output.map_or(OutputOption::Active, OutputOption::GlobalName),
        namespace: Some(surface.namespace().to_owned()),
        blur_option: BlurOption::FullRegion,
        ..NewLayerShellSettings::default()
    }
}

pub(super) fn layers(
    feed: &Feed<broadcast::Receiver<Notice>>,
) -> impl Stream<Item = Notice> + use<> {
    stream::iter(feed.take()).flat_map(|receiver| {
        stream::unfold(receiver, |mut receiver| async move {
            loop {
                match receiver.recv().await {
                    Ok(notice @ (Notice::OpenLayer(_) | Notice::CloseLayer(_))) => {
                        return Some((notice, receiver));
                    }
                    Ok(_) | Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => return None,
                }
            }
        })
    })
}

#[cfg(test)]
impl Shell {
    pub(super) fn hold_auth_keyboard(&mut self) {
        let slot = Surface::Sheet(auth::SheetKind::Polkit).index();
        self.auth.surfaces[slot] = Some(Open {
            id: window::Id::unique(),
            output: None,
            height: 220,
            top: 60,
            room: Room::default(),
            hosted: false,
        });
    }
}

#[cfg(test)]
mod held_keys;

#[cfg(test)]
mod hosted;

#[cfg(test)]
pub(super) mod tests {
    use std::assert_matches;
    use std::hash::Hasher as _;
    use std::path::Path;
    use std::time::{Duration, Instant};

    use deskshell_ui::{focus_grab, theme};
    use iced::advanced::subscription;
    use iced::futures::executor::block_on;
    use iced_exwlshell::redraw::Scope;

    use super::*;
    use crate::auth::SheetKind;
    use crate::auth::keyring::service::{Kind, State as KeyringState, test_prompt, test_state};
    use crate::screenshot::flow::Mode;
    use crate::shell::tests::{Change, deliver, holds, known_output};
    use crate::shell::{redraw_scope, screenshot_link};

    fn shell() -> Shell {
        Shell::new(known_output())
    }

    fn hold_keyboard(shell: &mut Shell, held: bool) {
        let slot = Surface::Sheet(SheetKind::Polkit).index();
        shell.auth.surfaces[slot] = None;
        if held {
            place(shell, Surface::Sheet(SheetKind::Polkit));
        }
    }

    pub(in crate::shell) fn place(shell: &mut Shell, surface: Surface) -> window::Id {
        place_at(shell, surface, Room::at(1.0))
    }

    pub(in crate::shell) fn place_at(
        shell: &mut Shell,
        surface: Surface,
        room: Room,
    ) -> window::Id {
        let id = window::Id::unique();
        shell.auth.surfaces[surface.index()] =
            Some(Open { id, output: None, height: 220, top: 60, room, hosted: false });
        id
    }

    struct Ipc {
        socket: std::path::PathBuf,
        requests: mpsc::Receiver<deskshell_ipc::Request>,
    }

    impl Ipc {
        fn start(dir: &Path) -> Self {
            let socket = dir.join("ipc.sock");
            let server = deskshell_ipc::Server::bind(&socket).unwrap();
            Self { socket, requests: server.spawn(Duration::from_secs(5)) }
        }

        async fn call(&mut self, shell: &mut Shell, args: &'static [&'static str]) -> String {
            self.call_as(shell, args, Message::Ipc)
                .await
        }

        async fn call_as(
            &mut self,
            shell: &mut Shell,
            args: &'static [&'static str],
            wrap: impl FnOnce(deskshell_ipc::Request) -> Message,
        ) -> String {
            let socket = self.socket.clone();
            let client = tokio::task::spawn_blocking(move || {
                deskshell_ipc::call(
                    &socket,
                    args[0],
                    args[1],
                    &args[2..],
                    Duration::from_secs(5),
                )
            });
            let request = tokio::time::timeout(Duration::from_secs(5), self.requests.recv())
                .await
                .unwrap()
                .unwrap();
            let _ = shell.update(wrap(request));
            match client.await.unwrap() {
                Ok(reply) => format!("{reply:?}"),
                Err(error) => format!("error: {error}"),
            }
        }
    }

    fn open_panel(shell: &Shell) -> Option<Panel> {
        shell
            .panels
            .current()
            .map(|open| open.panel)
    }

    #[tokio::test]
    async fn no_panel_opens_while_an_auth_prompt_holds_the_keyboard() {
        let dir = std::env::temp_dir().join(format!(
            "deskshell-auth-ipc-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let mut ipc = Ipc::start(&dir);
        let mut shell = shell();
        hold_keyboard(&mut shell, true);
        assert!(shell.auth_has_keyboard());
        ipc.call(&mut shell, &["launcher", "toggle"])
            .await;
        assert_eq!(open_panel(&shell), None, "IPC and keybinds");
        let _ = shell.panel_command_on(Panel::PowerMenu, Op::Show, None);
        assert_eq!(open_panel(&shell), None, "the bar's buttons");

        hold_keyboard(&mut shell, false);
        ipc.call(&mut shell, &["launcher", "toggle"])
            .await;
        assert_eq!(
            open_panel(&shell),
            Some(Panel::Launcher),
            "keys work again after the sheet"
        );

        hold_keyboard(&mut shell, true);
        ipc.call(&mut shell, &["powermenu", "toggle"])
            .await;
        assert_eq!(
            open_panel(&shell),
            Some(Panel::Launcher),
            "no switch to another panel"
        );
        ipc.call(&mut shell, &["launcher", "toggle"])
            .await;
        assert_eq!(
            open_panel(&shell),
            None,
            "an open panel may still close"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn the_pickers_are_answered_while_an_auth_prompt_holds_the_keyboard() {
        let dir = std::env::temp_dir().join(format!(
            "deskshell-auth-pick-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let mut ipc = Ipc::start(&dir);
        let mut shell = shell();
        hold_keyboard(&mut shell, true);
        let reply = ipc
            .call(&mut shell, &["screenshot", "area"])
            .await;
        assert!(reply.contains("busy"), "{reply}");
        assert!(!shell.shots.flow.is_active(), "nothing captured");
        assert!(
            !shell.selector.has_keyboard(),
            "no selector surface"
        );
        let reply = ipc
            .call(&mut shell, &["sharepicker", "pick", "", "share"])
            .await;
        assert_eq!(
            reply, "Text(\"\")",
            "an empty line, which the portal reads as a cancel"
        );
        assert_eq!(
            open_panel(&shell),
            None,
            "the share picker stays closed"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn with_output(shell: &mut Shell) {
        shell
            .outputs
            .push(crate::shell::Output {
                id: 7,
                name: Some(String::from("TEST-1")),
                logical: None,
            });
    }

    fn looked_up(run: u64) -> impl FnOnce(deskshell_ipc::Request) -> Message {
        move |request| {
            Message::Screenshot(screenshot_link::Event::Trigger {
                run,
                request: Some(request),
                locked: false,
            })
        }
    }

    #[tokio::test]
    async fn a_trigger_that_waited_for_the_lock_state_is_busy_under_an_auth_prompt() {
        let dir = std::env::temp_dir().join(format!(
            "deskshell-auth-shot-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let mut ipc = Ipc::start(&dir);
        let mut shell = shell();
        with_output(&mut shell);
        // The call passed the first check, then a sheet took the keyboard while the lock's
        // state was read.
        let run = shell.shots.flow.reserve(Mode::Area);
        hold_keyboard(&mut shell, true);
        let reply = ipc
            .call_as(
                &mut shell,
                &["screenshot", "area"],
                looked_up(run),
            )
            .await;
        assert!(reply.contains("busy"), "{reply}");
        assert!(!shell.shots.flow.is_active());
        hold_keyboard(&mut shell, false);
        let run = shell.shots.flow.reserve(Mode::Area);
        let reply = ipc
            .call_as(
                &mut shell,
                &["screenshot", "area"],
                looked_up(run),
            )
            .await;
        assert!(reply.contains("ok"), "{reply}");
        assert!(
            shell.shots.flow.capturing(run),
            "captures again once the sheet is gone"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_frame_converted_under_an_auth_prompt_cancels_the_selection() {
        for held in [false, true] {
            let mut shell = shell();
            let mut requests = Vec::new();
            let frames: screenshot::flow::Frames = Arc::from(vec![deskshell_wl::shot::Frame {
                output: String::from("TEST-1"),
                width: 1,
                height: 1,
                stride: 4,
                format: deskshell_wl::shot::Format::Xrgb8888,
                pixels: vec![0; 4],
            }]);
            let shown = shell.selector.show(
                1,
                screenshot::SelectorMode::Area,
                &frames,
                [(7, Some("TEST-1"))],
                &mut requests,
            );
            assert_eq!(shown, 1);
            let Some((generation, surface)) = requests
                .iter()
                .find_map(|request| match request {
                    screenshot::Request::Convert { generation, surface, .. } => {
                        Some((*generation, *surface))
                    }
                    _ => None,
                })
            else {
                panic!("no conversion: {requests:?}");
            };
            // A sheet takes the keyboard while the frame converts.
            hold_keyboard(&mut shell, held);
            let frame = deskshell_ui::image::Image {
                handle: iced::widget::image::Handle::from_rgba(1, 1, vec![0; 4]),
                width: 1,
                height: 1,
            };
            let _ = shell.update(Message::Shots(screenshot::Message::Decoded {
                generation,
                surface,
                frame: Ok(frame),
            }));
            assert_eq!(
                shell.selector.has_keyboard(),
                !held,
                "a selector surface maps only without a sheet (held: {held})"
            );
            assert_eq!(shell.selector.is_pending(), !held);
        }
    }

    #[test]
    fn the_touch_prompt_alone_holds_no_keyboard() {
        let mut shell = shell();
        shell.auth.surfaces[Surface::Touch.index()] = Some(Open {
            id: window::Id::unique(),
            output: None,
            height: 128,
            top: 60,
            room: Room::default(),
            hosted: false,
        });
        assert!(!shell.auth_has_keyboard());
        assert!(!shell.auth_refuses_panel(Panel::Launcher, Op::Show));
        hold_keyboard(&mut shell, true);
        assert!(shell.auth_refuses_menu());
    }

    #[test]
    fn the_panel_of_the_updates_stays_closed_while_a_sheet_holds_the_keyboard() {
        let mut shell = shell();
        hold_keyboard(&mut shell, true);
        assert!(shell.auth_refuses_panel(Panel::AurReview, Op::Show));
        assert!(shell.auth_refuses_panel(Panel::AurReview, Op::Toggle));
        let _ = shell.panel_command(Panel::AurReview, Op::Show);
        assert_eq!(open_panel(&shell), None);
        hold_keyboard(&mut shell, false);
        shell.auth.surfaces[Surface::Sheet(SheetKind::Updates).index()] = Some(Open {
            id: window::Id::unique(),
            output: None,
            height: 220,
            top: 60,
            room: Room::default(),
            hosted: false,
        });
        assert!(shell.auth_refuses_panel(Panel::AurReview, Op::Show));
        hold_keyboard(&mut shell, false);
        shell.auth.surfaces[Surface::Sheet(SheetKind::Updates).index()] = None;
        assert!(!shell.auth_refuses_panel(Panel::AurReview, Op::Show));
    }

    #[test]
    fn a_failed_lock_read_counts_unlocked() {
        assert!(touch_locked(Some(Ok(true))));
        assert!(!touch_locked(Some(Ok(false))));
        let error = zbus::Error::Failure(String::from("no reply"));
        assert!(!touch_locked(Some(Err(error))), "a failed read");
        assert!(!touch_locked(None), "no user manager");
    }

    #[test]
    fn the_touch_surface_opens_once_the_lock_read_answers() {
        let mut shell = shell();
        assert!(shell.systemd.is_none());
        let waiting = TouchState { u2f: Some(true), ..TouchState::default() };
        let _ = shell.update(Message::AuthEvent(Event::Touch(waiting)));
        assert!(
            shell.auth.surfaces[Surface::Touch.index()].is_none(),
            "held while the lock is read"
        );
        let _ = shell.update(Message::AuthEvent(Event::SessionLocked {
            generation: 1,
            locked: false,
        }));
        assert!(shell.auth.surfaces[Surface::Touch.index()].is_some());
    }

    /// What the surface asks for once it has drawn.
    fn first_frame(shell: &mut Shell, surface: Surface) -> Vec<Change> {
        use iced::advanced::renderer::Headless as _;
        use iced_test::runtime::user_interface::{Cache, UserInterface};

        let Open { id, height, room, .. } =
            shell.auth.surfaces[surface.index()].expect("it is open");
        let mut renderer = block_on(iced::Renderer::new(
            deskshell_ui::fonts::PLEX,
            iced::Pixels(16.0),
            Some("tiny-skia"),
        ))
        .expect("a tiny-skia renderer");
        let size = iced::Size::new(
            surface.width() as f32,
            (height + room.height as u32 + room.edge()) as f32,
        );
        let mut messages = Vec::new();
        let _ = UserInterface::build(
            shell.auth_view(id).expect("its view"),
            size,
            Cache::new(),
            &mut renderer,
        )
        .update(
            &[IcedEvent::Window(window::Event::RedrawRequested(Instant::now()))],
            mouse::Cursor::Unavailable,
            &mut renderer,
            &mut iced::advanced::clipboard::Null,
            &mut messages,
        );
        let mut changes = Vec::new();
        for message in messages {
            let task = shell.update(message);
            changes.extend(deliver(shell, task));
        }
        changes
    }

    /// An event whose surface changes have all landed.
    fn tell(shell: &mut Shell, event: Event) {
        let task = shell.auth_event(event);
        deliver(shell, task);
    }

    fn polkit_flow(cookie: &str, conversation: u64, message: &str) -> Event {
        Event::Flow(Some(Flow {
            prompt: conversation,
            cookie: cookie.to_owned(),
            action_id: String::from("org.example.test"),
            message: message.to_owned(),
            icon_name: String::new(),
            identity: deskshell_polkit::Identity { uid: 1000, name: Some(String::from("tester")) },
            conversation,
            stage: deskshell_polkit::Stage::Prompt { text: String::from("PIN:"), echo: false },
            submitted: false,
            failed: conversation > 1,
            error: None,
            info: None,
        }))
    }

    /// Runs `task` and gives back what the surface it opened asks of the keyboard.
    fn opened(shell: &mut Shell, task: Task<Message>) -> Option<KeyboardInteractivity> {
        use iced_test::runtime::{Action, task::into_stream};

        let mut opened = None;
        for action in block_on(into_stream(task)?.collect::<Vec<_>>()) {
            match action {
                Action::Output(Message::NewLayerShell { settings, .. }) => {
                    opened = Some(settings.keyboard_interactivity);
                }
                Action::Output(Message::MarginSent(id)) => {
                    let task = shell.update(Message::MarginSent(id));
                    deliver(shell, task);
                }
                _ => {}
            }
        }
        opened
    }

    fn lock_changed(shell: &mut Shell, locked: bool) -> Vec<Change> {
        let task = shell.grab_event(focus_grab::Event::LockChanged(locked));
        deliver(shell, task)
    }

    /// What the surface asks for when the lock ends, as two requests.
    fn taken(id: window::Id) -> [Change; 2] {
        [
            Change::Keyboard(id, KeyboardInteractivity::OnDemand),
            Change::Keyboard(id, KeyboardInteractivity::Exclusive),
        ]
    }

    fn polkit_id(shell: &Shell) -> window::Id {
        shell.auth.surfaces[Surface::Sheet(SheetKind::Polkit).index()]
            .expect("the sheet is open")
            .id
    }

    #[test]
    fn a_sheet_takes_the_keyboard_again_after_a_lock() {
        let mut shell = shell();
        let task = shell.auth_event(polkit_flow("a", 1, "Authentication is needed"));
        assert_eq!(
            opened(&mut shell, task),
            Some(KeyboardInteractivity::Exclusive)
        );
        place(&mut shell, Surface::Touch);
        let id = polkit_id(&shell);
        assert_eq!(
            lock_changed(&mut shell, true),
            [],
            "exclusive under the lock, so no window gets the keyboard first"
        );
        assert_eq!(lock_changed(&mut shell, false), taken(id));
    }

    #[test]
    fn a_sheet_that_opens_under_the_lock_takes_the_keyboard_after_it() {
        let mut shell = shell();
        assert_eq!(lock_changed(&mut shell, true), []);
        let task = shell.auth_event(polkit_flow("a", 1, "Authentication is needed"));
        assert_eq!(
            opened(&mut shell, task),
            Some(KeyboardInteractivity::Exclusive)
        );
        let id = polkit_id(&shell);
        assert_eq!(lock_changed(&mut shell, false), taken(id));
    }

    #[test]
    fn a_sheet_drawn_under_the_lock_waits_again_at_the_unlock() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let (commands, mut sent) = mpsc::unbounded_channel();
        let mut shell = shell();
        shell.auth.polkit = Some(commands);
        assert_eq!(lock_changed(&mut shell, true), []);
        tell(
            &mut shell,
            polkit_flow("a", 1, "Authentication is needed"),
        );
        let id = polkit_id(&shell);
        let token = shell.auth.state.polkit().request();
        let mut message = |ms, message| {
            clock::at(at(ms), || {
                let _ = shell.update(message);
            });
        };
        message(0, Message::Auth(id, auth::Message::Shown(token)));
        message(
            2000,
            Message::Grab(focus_grab::Event::LockChanged(false)),
        );
        for (ms, cancels) in [(2100, false), (2399, false), (2400, true)] {
            message(ms, Message::Auth(id, auth::Message::Escape));
            message(
                ms,
                Message::Auth(id, auth::Message::Released(auth::Key::Escape)),
            );
            assert_eq!(sent.try_recv().is_ok(), cancels, "{ms} ms");
        }
    }

    #[test]
    fn a_sheet_still_being_created_at_the_unlock_takes_the_keyboard_once_it_exists() {
        let mut shell = shell();
        let created = shell.auth_event(polkit_flow("a", 1, "Authentication is needed"));
        let id = polkit_id(&shell);
        assert_eq!(lock_changed(&mut shell, true), []);
        assert_eq!(lock_changed(&mut shell, false), []);
        assert_eq!(deliver(&mut shell, created), taken(id));
    }

    #[test]
    fn a_sheet_that_resizes_at_the_unlock_takes_the_keyboard_after_it() {
        let mut shell = shell();
        tell(
            &mut shell,
            polkit_flow("a", 1, "Authentication is needed"),
        );
        let id = polkit_id(&shell);
        assert_eq!(lock_changed(&mut shell, true), []);
        let size = LayerSize::px(700, 300);
        let resize = shell
            .margins
            .layout(id, Anchor::Top, size);
        assert_eq!(lock_changed(&mut shell, false), []);
        let [on_demand, exclusive] = taken(id);
        assert_eq!(
            deliver(&mut shell, resize),
            [Change::Size(id, size), on_demand, exclusive]
        );
    }

    #[test]
    fn every_unlock_makes_the_sheet_take_the_keyboard() {
        let mut shell = shell();
        tell(
            &mut shell,
            polkit_flow("a", 1, "Authentication is needed"),
        );
        let id = polkit_id(&shell);
        assert_eq!(lock_changed(&mut shell, true), []);
        let first = shell.grab_event(focus_grab::Event::LockChanged(false));
        assert_eq!(lock_changed(&mut shell, true), []);
        assert_eq!(lock_changed(&mut shell, false), []);
        assert_eq!(
            deliver(&mut shell, first),
            taken(id)
                .into_iter()
                .chain(taken(id))
                .collect::<Vec<_>>(),
            "the second unlock counts while the first one's requests are on their way"
        );
    }

    fn take_keyboard(shell: &mut Shell) -> Vec<Change> {
        let task = shell.update(Message::AuthTakeKeyboard);
        deliver(shell, task)
    }

    #[test]
    fn a_sheet_asks_until_it_has_the_keyboard() {
        let mut shell = shell();
        tell(
            &mut shell,
            polkit_flow("a", 1, "Authentication is needed"),
        );
        let id = polkit_id(&shell);
        assert_eq!(lock_changed(&mut shell, false), taken(id));
        assert_eq!(take_keyboard(&mut shell), taken(id));
        let _ = shell.update(Message::KeyboardFocus(id, true));
        assert_eq!(take_keyboard(&mut shell), []);

        assert_eq!(lock_changed(&mut shell, true), []);
        let _ = shell.update(Message::KeyboardFocus(id, false));
        assert_eq!(take_keyboard(&mut shell), [], "not under a lock");

        assert_eq!(lock_changed(&mut shell, false), taken(id));
        let asked = (0..100)
            .filter(|_| !take_keyboard(&mut shell).is_empty())
            .count();
        assert_eq!(asked, 9, "it gives up");
        assert!(!shell.auth.claim.asking(), "and the clock stops");
    }

    #[test]
    fn a_sheet_that_has_the_keyboard_at_the_unlock_is_left_alone() {
        let mut shell = shell();
        assert_eq!(lock_changed(&mut shell, true), []);
        tell(
            &mut shell,
            polkit_flow("a", 1, "Authentication is needed"),
        );
        let id = polkit_id(&shell);
        let _ = shell.update(Message::KeyboardFocus(id, true));
        assert_eq!(lock_changed(&mut shell, false), []);
        assert_eq!(take_keyboard(&mut shell), []);
        let _ = shell.update(Message::KeyboardFocus(id, false));
        assert_eq!(
            take_keyboard(&mut shell),
            taken(id),
            "the leave of the lock can be read late"
        );
    }

    #[test]
    fn an_unlock_without_a_sheet_starts_no_clock() {
        let mut shell = shell();
        assert_eq!(lock_changed(&mut shell, false), []);
        assert!(!shell.auth.claim.asking());
    }

    /// A shell with a sheet that has the keyboard since `at`.
    fn asking(at: Instant) -> (Shell, window::Id) {
        let mut shell = shell();
        tell(
            &mut shell,
            polkit_flow("a", 1, "Authentication is needed"),
        );
        let id = polkit_id(&shell);
        focused(&mut shell, id, true, at);
        (shell, id)
    }

    fn focused(shell: &mut Shell, id: window::Id, focused: bool, at: Instant) {
        let task = clock::at(at, || {
            shell.update(Message::KeyboardFocus(id, focused))
        });
        assert_eq!(
            deliver(shell, task),
            [],
            "nothing goes out at once"
        );
    }

    fn layer_closed(shell: &mut Shell, namespace: &str, at: Instant) {
        let closed = Message::Layer(Notice::CloseLayer(namespace.to_owned()));
        let task = clock::at(at, || shell.update(closed));
        assert_eq!(
            deliver(shell, task),
            [],
            "nothing goes out at once"
        );
    }

    fn layer_opened(shell: &mut Shell, namespace: &str) {
        let task = shell.update(Message::Layer(Notice::OpenLayer(
            namespace.to_owned(),
        )));
        assert_eq!(deliver(shell, task), []);
    }

    /// A toast closes and the sheet loses the keyboard.
    fn robbed(shell: &mut Shell, id: window::Id, at: Instant) {
        layer_closed(shell, "example", at);
        focused(shell, id, false, at);
    }

    #[test]
    fn a_sheet_asks_for_the_keyboard_a_closed_layer_took_after_a_tick() {
        let start = Instant::now();
        let (mut shell, id) = asking(start);
        layer_closed(&mut shell, "example", start);
        assert!(
            !shell.auth.claim.asking(),
            "it still has the keyboard"
        );
        focused(&mut shell, id, false, start + claim::SAME_MOMENT);
        assert!(shell.auth.claim.asking());
        assert_eq!(take_keyboard(&mut shell), taken(id));
        assert_eq!(take_keyboard(&mut shell), taken(id));
        focused(&mut shell, id, true, start);
        assert!(!shell.auth.claim.asking());
        assert_eq!(take_keyboard(&mut shell), []);
    }

    #[test]
    fn the_leave_can_be_read_before_the_layer_that_closed() {
        let start = Instant::now();
        let (mut shell, id) = asking(start);
        layer_closed(&mut shell, "example", start);
        let later = start + claim::SAME_MOMENT * 10;
        focused(&mut shell, id, false, later);
        assert!(
            !shell.auth.claim.asking(),
            "the first layer is long gone"
        );
        layer_closed(&mut shell, "example", later + claim::SAME_MOMENT);
        assert!(shell.auth.claim.asking());
        assert_eq!(take_keyboard(&mut shell), taken(id));
    }

    #[test]
    fn a_keyboard_that_no_closed_layer_took_is_left_alone() {
        let start = Instant::now();
        let far = start + claim::SAME_MOMENT + Duration::from_millis(1);

        let (mut shell, id) = asking(start);
        focused(&mut shell, id, false, start);
        assert!(!shell.auth.claim.asking(), "a menu or a launcher");
        layer_closed(&mut shell, crate::toasts::NAMESPACE, far);
        assert!(
            !shell.auth.claim.asking(),
            "a toast under the menu"
        );

        let (mut shell, id) = asking(start);
        layer_closed(&mut shell, "example", start);
        focused(&mut shell, id, false, far);
        assert!(
            !shell.auth.claim.asking(),
            "a menu after the toast"
        );
        assert_eq!(take_keyboard(&mut shell), []);
    }

    #[test]
    fn a_sheet_takes_the_keyboard_back_when_the_launcher_over_it_closes() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let (mut shell, id) = asking(start);
        layer_opened(&mut shell, "launcher");
        focused(&mut shell, id, false, at(1));
        layer_closed(&mut shell, "wallpaper", at(3000));
        assert_eq!(take_keyboard(&mut shell), [], "it is open");
        layer_closed(&mut shell, "launcher", at(5000));
        assert!(shell.auth.claim.asking());
        assert_eq!(take_keyboard(&mut shell), taken(id));
        focused(&mut shell, id, true, at(5060));
        assert!(!shell.auth.claim.asking());

        layer_opened(&mut shell, "launcher");
        focused(&mut shell, id, false, at(9000));
        tell(&mut shell, Event::Flow(None));
        tell(
            &mut shell,
            polkit_flow("b", 1, "Authentication is needed"),
        );
        let next = polkit_id(&shell);
        focused(&mut shell, next, true, at(9100));
        focused(&mut shell, next, false, at(9500));
        layer_closed(&mut shell, "launcher", at(12000));
        assert_eq!(
            take_keyboard(&mut shell),
            taken(next),
            "it was open before this sheet"
        );
    }

    #[test]
    fn a_sheet_that_replaces_one_without_the_keyboard_starts_no_clock() {
        let start = Instant::now();
        let (mut shell, id) = asking(start);
        robbed(&mut shell, id, start);
        tell(&mut shell, Event::Flow(None));
        tell(
            &mut shell,
            polkit_flow("b", 1, "Authentication is needed"),
        );
        assert!(!shell.auth.claim.asking());
        assert_eq!(take_keyboard(&mut shell), []);
        assert_eq!(shell.auth.claim.tries(), claim::TRIES);
    }

    #[test]
    fn a_toast_that_closes_after_the_clock_of_an_unlock_is_blamed() {
        let start = Instant::now();
        let (mut shell, id) = asking(start);
        assert_eq!(lock_changed(&mut shell, true), []);
        focused(&mut shell, id, false, start);
        assert_eq!(lock_changed(&mut shell, false), taken(id));
        focused(&mut shell, id, true, start);
        while shell.auth.claim.asking() {
            assert_eq!(take_keyboard(&mut shell), []);
        }
        robbed(&mut shell, id, start + Duration::from_millis(700));
        assert_eq!(take_keyboard(&mut shell), taken(id));
    }

    #[test]
    fn a_closed_layer_of_the_sheet_itself_takes_nothing() {
        let start = Instant::now();
        let own = Surface::Sheet(SheetKind::Polkit).namespace();
        let (mut shell, id) = asking(start);
        layer_closed(&mut shell, own, start);
        focused(&mut shell, id, false, start);
        layer_closed(&mut shell, own, start);
        assert!(!shell.auth.claim.asking());
    }

    #[test]
    fn a_closed_layer_counts_for_one_loss() {
        let start = Instant::now();
        let (mut shell, id) = asking(start);
        robbed(&mut shell, id, start);
        focused(&mut shell, id, true, start);
        focused(&mut shell, id, false, start);
        assert!(
            !shell.auth.claim.asking(),
            "a menu right after it"
        );
    }

    #[test]
    fn a_sheet_that_has_the_keyboard_back_before_the_tick_asks_for_nothing() {
        let start = Instant::now();
        let (mut shell, id) = asking(start);
        robbed(&mut shell, id, start);
        focused(&mut shell, id, true, start);
        assert_eq!(take_keyboard(&mut shell), []);
        assert_eq!(shell.auth.claim.tries(), claim::TRIES);
    }

    #[test]
    fn a_client_that_wants_the_keyboard_too_gets_it_in_the_end() {
        let start = Instant::now();
        let (mut shell, id) = asking(start);
        let mut now = start;
        let mut asked = 0;
        for _ in 0..100 {
            robbed(&mut shell, id, now);
            if !take_keyboard(&mut shell).is_empty() {
                asked += 1;
                focused(&mut shell, id, true, now);
                now += claim::KEPT / 2;
            }
        }
        assert_eq!(asked, claim::TRIES);
        assert!(!shell.auth.claim.asking(), "the clock stops");

        focused(&mut shell, id, true, now);
        robbed(&mut shell, id, now + claim::KEPT);
        assert_eq!(
            take_keyboard(&mut shell),
            taken(id),
            "a sheet that kept it for a while asks again"
        );
    }

    #[test]
    fn a_click_on_a_sheet_without_the_keyboard_asks_for_it() {
        let start = Instant::now();
        let (mut shell, id) = asking(start);
        let release = || {
            let left = mouse::Event::ButtonReleased(mouse::Button::Left);
            auth_key(
                IcedEvent::Mouse(left),
                event::Status::Captured,
                id,
            )
            .expect("a message")
        };
        let click = |shell: &mut Shell| {
            let task = shell.update(release());
            deliver(shell, task)
        };
        assert_eq!(click(&mut shell), [], "it has the keyboard");
        focused(&mut shell, id, false, start);
        assert_eq!(click(&mut shell), taken(id));
        assert!(!shell.auth.claim.asking(), "once, with no clock");

        let touch = place(&mut shell, Surface::Touch);
        let task = shell.update(Message::Auth(touch, auth::Message::Clicked));
        assert_eq!(
            deliver(&mut shell, task),
            [],
            "the touch prompt takes no keys"
        );
    }

    #[test]
    fn a_new_sheet_has_all_its_tries() {
        let start = Instant::now();
        let (mut shell, id) = asking(start);
        robbed(&mut shell, id, start);
        while !take_keyboard(&mut shell).is_empty() {}
        tell(&mut shell, Event::Flow(None));
        tell(
            &mut shell,
            polkit_flow("b", 1, "Authentication is needed"),
        );
        let next = polkit_id(&shell);
        assert_ne!(next, id);
        focused(&mut shell, next, true, start);
        robbed(&mut shell, next, start);
        assert_eq!(take_keyboard(&mut shell), taken(next));
    }

    #[test]
    fn a_new_sheet_does_not_ask_for_what_the_last_one_lost() {
        let start = Instant::now();
        let (mut shell, id) = asking(start);
        focused(&mut shell, id, false, start);
        tell(&mut shell, Event::Flow(None));
        tell(
            &mut shell,
            polkit_flow("b", 1, "Authentication is needed"),
        );
        layer_closed(&mut shell, "example", start);
        assert!(!shell.auth.claim.asking());
    }

    #[test]
    fn a_keyboard_lost_to_a_lock_or_by_a_closed_sheet_is_not_asked_for() {
        let now = Instant::now();
        let (mut shell, id) = asking(now);
        robbed(&mut shell, id, now);
        assert_eq!(
            lock_changed(&mut shell, true),
            [],
            "the leave can come before the lock is told"
        );
        assert_eq!(take_keyboard(&mut shell), []);
        layer_closed(&mut shell, "example", now);
        assert!(
            !shell.auth.claim.asking(),
            "a layer that closes under the lock"
        );

        let (mut shell, id) = asking(now);
        assert_eq!(lock_changed(&mut shell, true), []);
        robbed(&mut shell, id, now);
        assert!(!shell.auth.claim.asking(), "or after it");

        let (mut shell, id) = asking(now);
        tell(&mut shell, Event::Flow(None));
        robbed(&mut shell, id, now);
        assert!(!shell.auth.claim.asking());

        let (mut shell, id) = asking(now);
        robbed(&mut shell, id, now);
        tell(&mut shell, Event::Flow(None));
        assert_eq!(take_keyboard(&mut shell), []);
        assert!(!shell.auth.claim.asking());

        let mut shell = self::shell();
        tell(
            &mut shell,
            polkit_flow("a", 1, "Authentication is needed"),
        );
        let id = polkit_id(&shell);
        robbed(&mut shell, id, now);
        assert!(
            !shell.auth.claim.asking(),
            "a sheet that never had it lost nothing"
        );
    }

    #[test]
    fn the_shell_hears_only_of_layers() {
        let (sender, receiver) = broadcast::channel(8);
        let layers =
            [Notice::OpenLayer(String::from("opened")), Notice::CloseLayer(String::from("closed"))];
        for notice in [Notice::Focus]
            .iter()
            .chain(&layers)
            .chain(&[Notice::Synced])
        {
            sender.send(notice.clone()).unwrap();
        }
        drop(sender);
        let heard: Vec<_> = block_on(super::layers(&Feed::new(Some(receiver))).collect());
        assert_eq!(heard, layers);
    }

    #[tokio::test]
    async fn the_shell_follows_the_layers_of_its_store() {
        let mut boot = known_output();
        let nowhere = deskshell_hypr::Paths::in_dir(Path::new("/nonexistent"));
        boot.store = Some(deskshell_hypr::Store::spawn(deskshell_hypr::Client::new(nowhere)).0);
        assert!(
            Shell::new(boot)
                .layer_feed
                .take()
                .is_some(),
            "fed by the store"
        );

        let hashed = |recipe: &dyn subscription::Recipe<Output = Message>| {
            let mut hasher = subscription::Hasher::default();
            recipe.hash(&mut hasher);
            hasher.finish()
        };
        let (sender, receiver) = broadcast::channel(8);
        let (mut shell, id) = asking(Instant::now());
        shell.layer_feed = Feed::new(Some(receiver));
        let layers = Subscription::run_with(shell.layer_feed.clone(), layers).map(Message::Layer);
        let layers = hashed(&*subscription::into_recipes(layers)[0]);
        // Only this one runs, because others reach for the compositor.
        let recipe = subscription::into_recipes(shell.subscription())
            .into_iter()
            .find(|recipe| hashed(&**recipe) == layers)
            .expect("the shell listens");
        let mut messages = recipe.stream(stream::pending().boxed());
        layer_opened(&mut shell, "launcher");
        focused(&mut shell, id, false, Instant::now());
        sender
            .send(Notice::CloseLayer(String::from("launcher")))
            .unwrap();
        let _ = shell.update(messages.next().await.unwrap());
        assert!(shell.auth.claim.asking());
    }

    #[test]
    fn ticks_behind_a_request_on_its_way_spend_no_try() {
        let (mut shell, id) = asking(Instant::now());
        assert_eq!(lock_changed(&mut shell, true), []);
        let _ = shell.update(Message::KeyboardFocus(id, false));
        let first = shell.grab_event(focus_grab::Event::LockChanged(false));
        let left = shell.auth.claim.tries();
        for _ in 0..claim::TRIES {
            assert_eq!(take_keyboard(&mut shell), []);
        }
        assert_eq!(shell.auth.claim.tries(), left);
        assert_eq!(
            deliver(&mut shell, first),
            taken(id),
            "and add no second pair behind it"
        );
        let _ = shell.update(Message::KeyboardFocus(id, true));
        assert_eq!(take_keyboard(&mut shell), []);
    }

    #[tokio::test(start_paused = true)]
    async fn the_clock_ticks_while_a_sheet_asks_for_the_keyboard() {
        let ticks = |shell: &Shell| {
            let streams =
                subscription::into_recipes(Subscription::batch(shell.auth_subscriptions()))
                    .into_iter()
                    .map(|recipe| recipe.stream(stream::pending().boxed()));
            let mut messages = stream::select_all(streams);
            async move {
                let tick = async {
                    while let Some(message) = messages.next().await {
                        if matches!(message, Message::AuthTakeKeyboard) {
                            return;
                        }
                    }
                    std::future::pending().await
                };
                tokio::time::timeout(claim::EVERY * 2, tick)
                    .await
                    .is_ok()
            }
        };
        let now = Instant::now();
        let (mut shell, id) = asking(now);
        assert!(!ticks(&shell).await, "not at rest");
        robbed(&mut shell, id, now);
        assert!(ticks(&shell).await);
    }

    /// What the shell's own clocks say about the open prompt within 400 ms.
    async fn told(shell: &Shell) -> Vec<Message> {
        let streams = subscription::into_recipes(Subscription::batch(shell.auth_subscriptions()))
            .into_iter()
            .map(|recipe| recipe.stream(stream::pending().boxed()));
        let messages = stream::select_all(streams)
            .filter(|message| std::future::ready(matches!(message, Message::Auth(..))));
        messages
            .take_until(tokio::time::sleep(Duration::from_millis(400)))
            .collect()
            .await
    }

    #[tokio::test(start_paused = true)]
    async fn a_prompt_that_stays_without_the_keyboard_draws_again() {
        let long_ago = Instant::now() - Duration::from_secs(1);
        let (mut shell, id) = asking(long_ago);
        let token = shell.auth.state.polkit().request();
        let _ = clock::at(long_ago, || {
            shell.update(Message::Auth(id, auth::Message::Shown(token)))
        });
        assert_eq!(
            told(&shell).await.len(),
            0,
            "not while it has the keyboard"
        );
        focused(&mut shell, id, false, long_ago);
        let told = told(&shell).await;
        assert_eq!(told.len(), 1, "{told:?}");
        let task = shell.update(told.into_iter().next().unwrap());
        assert_eq!(redrawn(task), [id]);
        let task = shell.update(Message::KeyboardFocus(id, true));
        assert_eq!(redrawn(task), [id], "and when it is back");
    }

    /// The auth surfaces that a task draws again.
    fn redrawn(task: Task<Message>) -> Vec<window::Id> {
        let Some(actions) = iced_test::runtime::task::into_stream(task) else {
            return Vec::new();
        };
        block_on(actions.collect::<Vec<_>>())
            .into_iter()
            .filter_map(|action| match action {
                iced_test::runtime::Action::Output(message) => match redraw_scope(&message) {
                    Scope::Window(id) => Some(id),
                    _ => None,
                },
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_sheet_that_closes_at_the_unlock_only_goes_away() {
        let mut shell = shell();
        let created = shell.auth_event(polkit_flow("a", 1, "Authentication is needed"));
        let id = polkit_id(&shell);
        assert_eq!(lock_changed(&mut shell, true), []);
        assert_eq!(lock_changed(&mut shell, false), []);
        tell(&mut shell, Event::Flow(None));
        assert_eq!(lock_changed(&mut shell, false), []);
        assert_eq!(deliver(&mut shell, created), [Change::Remove(id)]);
    }

    #[test]
    fn a_polkit_sheet_opens_at_its_own_height() {
        const POLKIT: Surface = Surface::Sheet(SheetKind::Polkit);
        let short = "Authentication is needed to run a test";
        let long = "Authentication is needed to run a test whose name is so long that the text \
                    needs a second line on the card of the sheet";
        let mut shell = shell();
        let mut heights = Vec::new();
        for (cookie, message) in [("a", short), ("b", short), ("c", long), ("d", short)] {
            tell(&mut shell, polkit_flow(cookie, 1, message));
            assert_eq!(
                first_frame(&mut shell, POLKIT),
                [],
                "{cookie}: no resize after the map"
            );
            let open = shell.auth.surfaces[POLKIT.index()].unwrap();
            heights.push(open.height);
            tell(&mut shell, polkit_flow(cookie, 2, message));
            let refused = first_frame(&mut shell, POLKIT);
            assert!(
                message == long || matches!(refused[..], [Change::Size(..)]),
                "{cookie}: the error form is taller, {refused:?}"
            );
            tell(&mut shell, Event::Flow(None));
        }
        let [a, b, c, d] = heights[..] else { unreachable!() };
        assert_eq!(
            (a, b),
            (b, d),
            "the last request's form does not count"
        );
        assert!(c > a, "{c} for two lines and {a} for one");
    }

    #[test]
    fn a_keyring_prompt_opens_at_its_own_height() {
        let prompt = |kind, password_new, warning: &str| auth::keyring::service::Prompt {
            password_new,
            warning: warning.to_owned(),
            ..test_prompt(kind, 0)
        };
        let mut shell = shell();
        for (serial, prompt) in [
            prompt(
                Kind::Password,
                true,
                "The passwords did not match",
            ),
            prompt(Kind::Password, false, ""),
            prompt(Kind::Confirm, false, ""),
            prompt(Kind::Yubikey, false, ""),
        ]
        .into_iter()
        .enumerate()
        {
            let token = test_prompt(prompt.kind, serial as u64 + 1).token;
            let state = test_state(auth::keyring::service::Prompt { token, ..prompt });
            tell(&mut shell, Event::Keyring(state));
            assert_eq!(
                first_frame(&mut shell, Surface::Keyring),
                [],
                "prompt {serial}"
            );
            tell(
                &mut shell,
                Event::Keyring(KeyringState::default()),
            );
        }
    }

    #[test]
    fn a_keyring_prompt_opens_at_its_own_height_after_one_with_another_header() {
        let prompt = |serial, description: &str, warning: &str| auth::keyring::service::Prompt {
            message: String::from("Authentication required"),
            description: description.to_owned(),
            warning: warning.to_owned(),
            ..test_prompt(Kind::Password, serial)
        };
        let long = "An application wants access to the keyring, but it is locked. ".repeat(3);
        let mut shell = shell();
        for (serial, description, warning) in [
            (
                1,
                long.as_str(),
                "The unlock password was incorrect",
            ),
            (2, "An application wants access", ""),
            (
                3,
                long.as_str(),
                "The unlock password was incorrect",
            ),
        ] {
            tell(
                &mut shell,
                Event::Keyring(test_state(prompt(serial, description, warning))),
            );
            let opened = shell
                .auth
                .state
                .height(Surface::Keyring);
            assert_eq!(
                first_frame(&mut shell, Surface::Keyring),
                [],
                "prompt {serial} opened at {opened} px"
            );
            tell(
                &mut shell,
                Event::Keyring(KeyringState::default()),
            );
        }
    }

    #[test]
    fn the_updates_sheet_opens_at_its_own_height() {
        use deskshell_system::install::{Job, PamStage, Phase, State as Install};

        const UPDATES: Surface = Surface::Sheet(SheetKind::Updates);
        let mut shell = shell();
        for total in [1, 9, 0] {
            let packages = (0..total)
                .map(|index| deskshell_system::Package {
                    name: format!("example-{index}"),
                    old: String::from("1.0-1"),
                    new: String::from("1.1-1"),
                    ..Default::default()
                })
                .collect();
            let updates = deskshell_system::Updates { total, packages, ..Default::default() };
            let link = &mut shell.auth.state.updates;
            link.set_updates(&updates, true, std::time::SystemTime::UNIX_EPOCH);
            link.set_job(&Install {
                run_id: total.to_string(),
                unit_active: true,
                pam_stage: PamStage::Pin,
                auth_attempt: Some(1),
                job: Job {
                    id: Some(total.to_string()),
                    phase: Some(Phase::Auth),
                    ..Job::default()
                },
                ..Install::default()
            });
            tell(&mut shell, Event::Updates);
            assert_eq!(
                first_frame(&mut shell, UPDATES),
                [],
                "{total} packages"
            );
            shell
                .auth
                .state
                .updates
                .set_job(&Install::default());
            tell(&mut shell, Event::Updates);
        }
    }

    fn under_bar(top: i32) -> Margin {
        Margin { top, right: 0, bottom: 0, left: 0 }
    }

    #[test]
    fn open_auth_surfaces_follow_a_theme_reload() {
        let mut shell = shell();
        let waiting = TouchState { u2f: Some(true), ..TouchState::default() };
        let _ = shell.update(Message::AuthEvent(Event::Touch(waiting)));
        let created = shell.update(Message::AuthEvent(Event::SessionLocked {
            generation: 1,
            locked: false,
        }));
        let id = shell.auth.surfaces[Surface::Touch.index()]
            .expect("the touch surface opens")
            .id;
        let mut theme = shell.theme.clone();
        theme.sizes.bar_margin_top = 24.0;
        let task = shell.update(Message::Theme(theme::Update::Changed(Box::new(
            theme.clone(),
        ))));
        assert_eq!(
            deliver(&mut shell, task),
            [],
            "no margin before the surface exists"
        );
        assert_eq!(
            deliver(&mut shell, created),
            [Change::Margin(id, under_bar(24 + 48))],
            "the surface moves under the moved bar once it exists"
        );
        theme.sizes.bar_margin_top = 6.0;
        let task = shell.update(Message::Theme(theme::Update::Changed(Box::new(
            theme,
        ))));
        assert_eq!(
            deliver(&mut shell, task),
            [Change::Margin(id, under_bar(6 + 48))]
        );
    }

    #[test]
    fn an_auth_surface_closed_right_after_it_opens_still_goes_away() {
        let mut shell = shell();
        let waiting = TouchState { u2f: Some(true), ..TouchState::default() };
        let _ = shell.update(Message::AuthEvent(Event::Touch(waiting)));
        let created = shell.update(Message::AuthEvent(Event::SessionLocked {
            generation: 1,
            locked: false,
        }));
        let id = shell.auth.surfaces[Surface::Touch.index()]
            .expect("the touch surface opens")
            .id;
        let closed = shell.update(Message::AuthEvent(Event::Touch(
            TouchState::default(),
        )));
        assert!(!shell.auth_owns(id));
        assert_eq!(
            deliver(&mut shell, closed),
            [],
            "no removal before the surface exists"
        );
        assert_eq!(
            deliver(&mut shell, created),
            [Change::Remove(id)],
            "the removal follows the creation"
        );
        let landed = shell.update(Message::MarginSent(id));
        assert_eq!(
            deliver(&mut shell, landed),
            [],
            "nothing else is held"
        );
    }

    #[test]
    fn a_closed_auth_surface_presents_nothing_new() {
        let mut shell = shell();
        let prompt = test_state(test_prompt(Kind::Password, 1));
        let created = shell.update(Message::AuthEvent(Event::Keyring(prompt)));
        let id = shell.auth.surfaces[Surface::Keyring.index()]
            .expect("the prompt opens")
            .id;
        assert_eq!(deliver(&mut shell, created), []);
        assert!(!holds(&shell, id));
        let _ = shell.update(Message::Auth(id, auth::Message::Escape));
        let closed = shell.update(Message::AuthEvent(Event::Keyring(
            KeyringState::default(),
        )));
        assert!(holds(&shell, id));
        assert_eq!(deliver(&mut shell, closed), [Change::Remove(id)]);
    }

    #[test]
    fn auth_surface_settings() {
        let room = Room::at(1.0);
        let top = shell().popover_top(Some(3));
        let sheet = auth_settings(
            Surface::Sheet(SheetKind::Polkit),
            Some(3),
            220,
            room,
            top,
        );
        assert_eq!(
            sheet.namespace.as_deref(),
            Some("deskshell-polkit-auth")
        );
        assert_eq!(sheet.layer, Layer::Top);
        assert_eq!(sheet.anchor, Anchor::Top);
        assert_eq!(sheet.exclusive_zone, Some(-1));
        assert_eq!(
            sheet.margin.unwrap().top,
            54,
            "at the bar's bottom edge, 6 px above the card"
        );
        assert_eq!(
            sheet.keyboard_interactivity,
            KeyboardInteractivity::Exclusive
        );
        assert_eq!(
            sheet.size,
            LayerSize::px(700, 227),
            "the card, the room above it and a clear row below"
        );
        assert_eq!(sheet.output_option, OutputOption::GlobalName(3));
        let touch = auth_settings(Surface::Touch, None, 108, room, top);
        assert_eq!(
            touch.keyboard_interactivity,
            KeyboardInteractivity::None
        );
        assert_eq!(touch.size, LayerSize::px(480, 115));
        assert_eq!(touch.output_option, OutputOption::Active);
        let keyring = auth_settings(Surface::Keyring, None, 0, room, top);
        assert_eq!(keyring.size, LayerSize::px(700, 8), "never 0");
        assert_eq!(
            keyring.keyboard_interactivity,
            KeyboardInteractivity::Exclusive
        );
    }

    #[test]
    fn auth_messages_redraw_only_their_surface() {
        use crate::auth::{Secret, sheet};

        let id = window::Id::unique();
        let scope = |message| redraw_scope(&Message::Auth(id, message));
        assert_eq!(scope(auth::Message::Redraw), Scope::Window(id));
        assert_eq!(
            scope(auth::Message::Sheet(sheet::Message::Input(
                1,
                Secret::new("1")
            ))),
            Scope::Window(id)
        );
        assert_eq!(scope(auth::Message::Escape), Scope::Window(id));
        assert_eq!(
            scope(auth::Message::Sheet(sheet::Message::FormHeight(
                200.0
            ))),
            Scope::None
        );
        for event in [
            Event::PollFaillock,
            Event::Clock(1),
            Event::Touch(TouchState::default()),
            Event::Updates,
            Event::SessionLocked { generation: 1, locked: false },
        ] {
            assert_eq!(
                redraw_scope(&Message::AuthEvent(event)),
                Scope::None
            );
        }
    }

    #[test]
    fn keys() {
        let id = window::Id::unique();
        let pressed = |named, status, repeat| {
            auth_key(
                IcedEvent::Keyboard(keyboard::Event::KeyPressed {
                    key: keyboard::Key::Named(named),
                    modified_key: keyboard::Key::Named(named),
                    physical_key: key::Physical::Unidentified(key::NativeCode::Unidentified),
                    location: keyboard::Location::Standard,
                    modifiers: keyboard::Modifiers::empty(),
                    text: None,
                    repeat,
                }),
                status,
                id,
            )
        };
        let press = |named, status| pressed(named, status, false);
        let release = |named, status| {
            auth_key(
                IcedEvent::Keyboard(keyboard::Event::KeyReleased {
                    key: keyboard::Key::Named(named),
                    modified_key: keyboard::Key::Named(named),
                    physical_key: key::Physical::Unidentified(key::NativeCode::Unidentified),
                    location: keyboard::Location::Standard,
                    modifiers: keyboard::Modifiers::empty(),
                }),
                status,
                id,
            )
        };
        assert!(
            pressed(key::Named::Escape, event::Status::Ignored, true).is_none(),
            "a marked repeat"
        );
        assert!(pressed(key::Named::Enter, event::Status::Ignored, true).is_none());
        assert_matches!(
            release(key::Named::Escape, event::Status::Ignored),
            Some(Message::Auth(
                _,
                auth::Message::Released(auth::Key::Escape)
            ))
        );
        assert_matches!(
            release(key::Named::Enter, event::Status::Captured),
            Some(Message::Auth(
                _,
                auth::Message::Released(auth::Key::Enter)
            )),
            "a field's Enter goes up here too"
        );
        assert!(release(key::Named::Tab, event::Status::Ignored).is_none());
        assert_matches!(
            press(key::Named::Escape, event::Status::Captured),
            Some(Message::Auth(_, auth::Message::Escape))
        );
        assert_matches!(
            press(key::Named::Enter, event::Status::Ignored),
            Some(Message::Auth(_, auth::Message::Enter))
        );
        assert!(
            press(key::Named::Enter, event::Status::Captured).is_none(),
            "the field took it"
        );
        assert_matches!(
            press(key::Named::Tab, event::Status::Ignored),
            Some(Message::Auth(_, auth::Message::Tab))
        );
        assert!(press(key::Named::Space, event::Status::Ignored).is_none());
    }
}
