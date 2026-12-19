//! The shell's side of the media panel: its copy of the players, MPRIS commands and height.

use deskshell_media::Players;
use deskshell_media::mpris::Command;
use iced::{Subscription, Task, window};
use iced_exwlshell::reexport::{Anchor, LayerSize};
use tokio::sync::watch;
use tracing::debug;

use super::{Env, Message, Shell, bars};
use crate::feed::Feed;
use crate::panel::{self, media};
use crate::panels::{Op, Panel};

pub struct MediaLink {
    /// The panel's view borrows titles for as long as the frame lives, which a `watch` borrow
    /// cannot. So this copy is taken on open and on each change of the players.
    pub players: Players,
    feed: Feed<watch::Receiver<Players>>,
    surface: Option<Surface>,
}

#[derive(Debug)]
struct Surface {
    id: window::Id,
    screen_height: Option<i32>,
    size: (u32, u32),
}

impl MediaLink {
    pub fn new(bar: &bars::BarState) -> Self {
        Self {
            players: Players::default(),
            feed: Feed::new(
                bar.mpris()
                    .map(|(_, players)| players.clone()),
            ),
            surface: None,
        }
    }
}

impl Shell {
    pub(super) fn media_refused(&self, panel: Panel, op: Op) -> bool {
        let refused = panel == Panel::Media
            && op != Op::Hide
            && !self
                .panels
                .current()
                .is_some_and(|open| open.panel == Panel::Media)
            && !self
                .bar
                .mpris()
                .is_some_and(|(_, players)| media::can_open(&players.borrow()));
        if refused {
            debug!("no player, the media panel stays closed");
        }
        refused
    }

    pub(super) fn media_opening(
        &mut self,
        panel: Panel,
        id: window::Id,
        logical: Option<(i32, i32)>,
    ) {
        if panel != Panel::Media {
            return;
        }
        self.copy_players();
        let screen_height = logical.map(|(_, height)| height);
        let size = (
            media::surface_width(&self.theme),
            media::max_height(screen_height),
        );
        self.media.surface = Some(Surface { id, screen_height, size });
    }

    pub(super) fn media_players(&mut self) -> Task<Message> {
        match self.panels.current().copied() {
            Some(open) if open.panel == Panel::Media => {
                self.copy_players();
                Task::done(Message::Panel(
                    open.id,
                    panel::Message::Media(media::Message::Changed),
                ))
            }
            _ => {
                self.copy_players();
                let env = Env {
                    theme: &self.theme,
                    apps: &self.apps,
                    bangs: &self.bangs,
                    launcher: &self.launcher,
                    hypr: self.hypr_client.as_ref(),
                    clipboard: &self.clipboard,
                    hypr_state: self.hypr_state.as_ref(),
                    capture: Some(&self.captures),
                    screens: &self.share_screens,
                    players: &self.media.players,
                    hub: None,
                    updates: None,
                };
                self.contents
                    .prewarm(Panel::Media, &env)
                    .map(Message::Prewarm)
            }
        }
    }

    pub(super) fn media_prewarmed(&self, message: &panel::Message) -> Option<window::Id> {
        self.panels
            .current()
            .filter(|open| {
                open.panel == Panel::Media && matches!(message, panel::Message::Media(_))
            })
            .map(|open| open.id)
    }

    pub(super) fn send_mpris(&self, command: Command) {
        match self.bar.mpris() {
            Some((commands, _)) => {
                let _ = commands.send(command);
            }
            None => debug!(?command, "no MPRIS, dropped"),
        }
    }

    pub(super) fn media_resize(&mut self, id: window::Id) -> Task<Message> {
        let Some(surface) = self
            .media
            .surface
            .as_mut()
            .filter(|surface| surface.id == id)
        else {
            return Task::none();
        };
        let size = (
            media::surface_width(&self.theme),
            self.contents
                .media
                .surface_height(&self.theme, surface.screen_height),
        );
        if size == surface.size {
            return Task::none();
        }
        surface.size = size;
        Task::done(Message::LayoutChange {
            id,
            anchor: Anchor::Top,
            size: LayerSize::px(size.0, size.1),
        })
    }

    pub(super) fn media_subscription(&self) -> Subscription<Message> {
        Subscription::run_with(self.media.feed.clone(), bars::units::<Players>)
            .map(|()| Message::MediaPlayers)
    }

    fn copy_players(&mut self) {
        if let Some((_, players)) = self.bar.mpris() {
            self.media
                .players
                .clone_from(&players.borrow());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::Boot;

    #[test]
    fn a_theme_reload_resizes_the_media_surface() {
        let mut shell = Shell::new(Boot::inert());
        let id = window::Id::unique();
        shell.media_opening(Panel::Media, id, Some((3440, 1440)));
        let size = |shell: &Shell| {
            shell
                .media
                .surface
                .as_ref()
                .map(|surface| surface.size)
        };
        assert_eq!(size(&shell), Some((480, 680)));
        let _ = shell.media_resize(id);
        assert_eq!(size(&shell), Some((480, 680)), "nothing changed");
        shell.theme.sizes.panel_padding = 24.0;
        let _ = shell.media_resize(id);
        assert_eq!(size(&shell), Some((508, 680)));
    }
}
