//! Tells the keyboard layout module which of the shell's surfaces has the keyboard.

use std::env;

use deskshell_hypr::{Client, Notice};
use iced::{Event, Subscription, window};
use tokio::sync::broadcast;
use tracing::info;

use super::{Message, Shell};
use crate::auth::Surface;
use crate::keyboard_layout::{self, Holder, Link, Paths, Prompt};
use crate::panels::Panel;

const MOST_FOCUSED: usize = 4;

/// Needs the runtime's context.
pub(super) fn start(client: &Client, notices: broadcast::Receiver<Notice>) -> Option<Link> {
    if !keyboard_layout::enabled(env::var_os(keyboard_layout::ENV).as_deref()) {
        info!(
            "{}=0, the keyboard layout is left alone",
            keyboard_layout::ENV
        );
        return None;
    }
    let paths = Paths::in_runtime_dir(env::var_os("XDG_RUNTIME_DIR").as_deref());
    Some(keyboard_layout::start(
        client.clone(),
        notices,
        paths,
    ))
}

pub(super) fn focus() -> Subscription<Message> {
    iced::event::listen_with(|event, _status, id| match event {
        Event::Window(window::Event::Focused) => Some(Message::KeyboardFocus(id, true)),
        Event::Window(window::Event::Unfocused) => Some(Message::KeyboardFocus(id, false)),
        _ => None,
    })
}

impl Shell {
    /// iced groups a batch of events by surface, so when the focus goes to another surface and back
    /// the last event can be the other one's. A surface that closes may send no unfocus.
    pub(super) fn keyboard_focus(&mut self, id: window::Id, focused: bool) {
        self.keyboard_focus
            .retain(|&other| other != id);
        if focused {
            if self.keyboard_focus.len() == MOST_FOCUSED {
                self.keyboard_focus.remove(0);
            }
            self.keyboard_focus.push(id);
        }
    }

    pub(super) fn session_lock_changed(&self) {
        if let Some(layouts) = &self.layouts {
            layouts.lock_changed();
        }
    }

    pub(super) fn tell_keyboard(&self) {
        if let Some(layouts) = &self.layouts {
            layouts.hold(self.keyboard_holder());
        }
    }

    // A surface that just closed is in none of these, and the window below gets the keyboard.
    fn keyboard_holder(&self) -> Holder {
        let Some(&id) = self.keyboard_focus.last() else {
            return Holder::Window;
        };
        if let Some(surface) = self.auth.surface_of(id) {
            return match surface {
                Surface::Sheet(_) => Holder::Pin,
                Surface::Keyring => Holder::Password(Prompt::Keyring(
                    self.auth
                        .state
                        .keyring_state()
                        .prompt
                        .as_ref()
                        .map_or(0, |prompt| prompt.token.serial),
                )),
                Surface::Touch => Holder::Other,
            };
        }
        if self.selector.is_surface(id) || self.bar_is_menu(id) {
            return Holder::Other;
        }
        match self.panels.panel_of(id) {
            Some(Panel::Hub) => match self.hub_password_prompt() {
                Some(prompt) => Holder::Password(Prompt::Wifi(prompt)),
                None => Holder::Typing(Panel::Hub),
            },
            Some(panel @ (Panel::Launcher | Panel::Clipboard | Panel::Keybindings)) => {
                Holder::Typing(panel)
            }
            Some(
                Panel::Overview
                | Panel::PowerMenu
                | Panel::Calendar
                | Panel::Media
                | Panel::Updates
                | Panel::SharePicker
                | Panel::AurReview,
            ) => Holder::Other,
            None => Holder::Window,
        }
    }

    fn hub_password_prompt(&self) -> Option<u64> {
        self.contents.hub.password_prompt(
            self.hub
                .inputs(self.bar.bars.keep_awake),
        )
    }
}

#[cfg(test)]
mod tests {
    use deskshell_net::{Security, WifiDevice, WifiNetwork};

    use super::*;
    use crate::auth::keyring::service::{Kind, test_prompt, test_state};
    use crate::auth::{Event as AuthEvent, SheetKind};
    use crate::panel::hub::{self, ConnectionsMessage, Tab};
    use crate::panels::Op;
    use crate::shell::auth_link::tests::place;
    use crate::shell::{Boot, panel};

    fn shell() -> Shell {
        Shell::new(Boot::inert())
    }

    fn focus(shell: &mut Shell, id: window::Id) -> Holder {
        let _ = shell.update(Message::KeyboardFocus(id, true));
        shell.keyboard_holder()
    }

    fn open(shell: &mut Shell, panel: Panel) -> window::Id {
        let id = window::Id::unique();
        shell
            .panels
            .command(panel, Op::Show, None, || id)
            .open
            .expect("the panel opens");
        id
    }

    #[test]
    fn a_panel_holds_the_keyboard_only_while_it_has_it() {
        let mut shell = shell();
        let id = open(&mut shell, Panel::Launcher);
        assert_eq!(
            shell.keyboard_holder(),
            Holder::Window,
            "a game may keep the keyboard"
        );
        assert_eq!(
            focus(&mut shell, id),
            Holder::Typing(Panel::Launcher)
        );
        let _ = shell.update(Message::KeyboardFocus(id, false));
        assert_eq!(shell.keyboard_holder(), Holder::Window);
        assert_eq!(
            focus(&mut shell, window::Id::unique()),
            Holder::Window,
            "a surface that is gone"
        );
    }

    #[test]
    fn a_late_unfocus_of_another_surface_changes_nothing() {
        let mut shell = shell();
        let id = open(&mut shell, Panel::Launcher);
        focus(&mut shell, id);
        let _ = shell.update(Message::KeyboardFocus(
            window::Id::unique(),
            false,
        ));
        assert_eq!(
            shell.keyboard_holder(),
            Holder::Typing(Panel::Launcher)
        );
    }

    #[test]
    fn the_focus_goes_to_another_surface_and_back_in_one_batch() {
        let mut shell = shell();
        let (first, second) = (
            open(&mut shell, Panel::Launcher),
            window::Id::unique(),
        );
        focus(&mut shell, first);
        for (id, focused) in [(first, false), (first, true), (second, true), (second, false)] {
            let _ = shell.update(Message::KeyboardFocus(id, focused));
        }
        assert_eq!(
            shell.keyboard_holder(),
            Holder::Typing(Panel::Launcher)
        );
        for _ in 0..20 {
            focus(&mut shell, window::Id::unique());
        }
        assert_eq!(shell.keyboard_focus.len(), MOST_FOCUSED);
    }

    #[test]
    fn each_panel_has_its_group() {
        for panel in Panel::ALL {
            let mut shell = shell();
            let id = open(&mut shell, panel);
            let typing = matches!(
                panel,
                Panel::Launcher | Panel::Clipboard | Panel::Keybindings | Panel::Hub
            );
            assert_eq!(
                focus(&mut shell, id),
                if typing { Holder::Typing(panel) } else { Holder::Other }
            );
        }
    }

    #[test]
    fn prompts_are_pins_or_passwords() {
        let mut shell = shell();
        for kind in SheetKind::ALL {
            let id = place(&mut shell, Surface::Sheet(kind));
            assert_eq!(focus(&mut shell, id), Holder::Pin);
        }
        let id = place(&mut shell, Surface::Keyring);
        for serial in [4, 5] {
            shell.auth.state.event(
                AuthEvent::Keyring(test_state(test_prompt(Kind::Password, serial))),
                &mut Vec::new(),
            );
            assert_eq!(
                focus(&mut shell, id),
                Holder::Password(Prompt::Keyring(serial))
            );
        }
    }

    fn network(ssid: &str) -> WifiNetwork {
        WifiNetwork {
            ssid: ssid.to_owned(),
            strength: 80,
            security: Security::Wpa2Psk,
            known: false,
            state: deskshell_net::ConnState::default(),
            connected: false,
        }
    }

    fn pick(shell: &mut Shell, id: window::Id, ssid: &str) {
        let message =
            ConnectionsMessage::Network { interface: String::from("wlan0"), ssid: ssid.to_owned() };
        hub_message(shell, id, message);
    }

    fn hub_message(shell: &mut Shell, id: window::Id, message: ConnectionsMessage) {
        let _ = shell.update(Message::Panel(
            id,
            panel::Message::Hub(hub::Message::Connections(message)),
        ));
    }

    #[test]
    fn the_wifi_password_row_is_a_password_for_as_long_as_it_shows() {
        let mut shell = shell();
        let id = open(&mut shell, Panel::Hub);
        let typing = Holder::Typing(Panel::Hub);
        let wifi = |shell: &mut Shell, enabled: bool| {
            let state = &mut shell.hub.sources.net.network;
            state.wifi_enabled = enabled;
            state.wifi = vec![WifiDevice {
                interface: String::from("wlan0"),
                networks: vec![network("Home"), network("Cafe")],
                state: deskshell_net::ConnState::default(),
                bitrate_kbps: 0,
                scanning: false,
                addresses: None,
            }];
        };
        wifi(&mut shell, true);
        assert_eq!(focus(&mut shell, id), typing);
        pick(&mut shell, id, "Home");
        let home = shell.keyboard_holder();
        assert!(
            matches!(home, Holder::Password(Prompt::Wifi(_))),
            "{home:?}"
        );
        pick(&mut shell, id, "Cafe");
        let cafe = shell.keyboard_holder();
        assert!(
            matches!(cafe, Holder::Password(Prompt::Wifi(_))) && cafe != home,
            "{cafe:?}"
        );
        hub_message(
            &mut shell,
            id,
            ConnectionsMessage::Tab(Tab::Audio),
        );
        assert_eq!(shell.keyboard_holder(), typing, "another tab");
        hub_message(
            &mut shell,
            id,
            ConnectionsMessage::Tab(Tab::Network),
        );
        assert_eq!(shell.keyboard_holder(), cafe);
        wifi(&mut shell, false);
        assert_eq!(shell.keyboard_holder(), typing, "Wi-Fi off");
    }
}
