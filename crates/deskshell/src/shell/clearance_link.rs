//! What the shell reads of Hyprland's animations: the layer fade, the switch and the reloads.

use deskshell_hypr::{Client, Notice};
use iced::Task;
use iced::futures::{Stream, StreamExt, stream};
use tokio::sync::broadcast::{self, error::RecvError};
use tracing::{info, warn};

use super::{Message, Shell};
use crate::feed::Feed;
use crate::screenshot::clearance::Fade;

impl Shell {
    pub(super) fn animation_query(&self) -> Task<Message> {
        let Some(client) = &self.hypr_client else {
            return Task::none();
        };
        Task::batch([
            Task::future(layer_fade(client.clone())),
            Task::future(switch(client.clone())).and_then(Task::done),
        ])
    }

    pub(super) fn layer_fade(&mut self, fade: Fade) {
        info!(?fade, "layer fade");
        self.clearance.set_fade(fade);
    }
}

async fn layer_fade(client: Client) -> Message {
    let fade = match client.layer_close_time().await {
        Ok(Some(fade)) => Fade::Known(fade),
        Ok(None) => {
            info!("the layer fade has no fixed length, captures wait the long default");
            Fade::Unknown
        }
        Err(err) => {
            warn!(%err, "cannot read the layer fade, captures wait the long default");
            Fade::Unknown
        }
    };
    Message::LayerFade(fade)
}

async fn switch(client: Client) -> Option<Message> {
    match client.animations_enabled().await {
        Ok(on) => Some(Message::Animations(on)),
        Err(err) => {
            warn!(%err, "cannot read Hyprland's animation switch, motion stays as it is");
            None
        }
    }
}

pub(super) fn reload_notices(
    feed: &Feed<broadcast::Receiver<Notice>>,
) -> impl Stream<Item = ()> + use<> {
    stream::iter(feed.take()).flat_map(|receiver| {
        stream::unfold(receiver, |mut receiver| async move {
            loop {
                match receiver.recv().await {
                    // A reload may be among the missed notices, or before a reconnect.
                    Ok(Notice::ConfigReloaded | Notice::Synced) | Err(RecvError::Lagged(_)) => {
                        return Some(((), receiver));
                    }
                    Ok(_) => {}
                    Err(RecvError::Closed) => return None,
                }
            }
        })
    })
}

#[cfg(test)]
mod tests {
    use deskshell_hypr::Paths;
    use deskshell_ui::Theme;
    use deskshell_ui::anim::motion::{self, State, isolate};
    use deskshell_ui::theme::Update;
    use iced_test::runtime::Action;
    use iced_test::runtime::task::into_stream;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::UnixListener;

    use super::*;
    use crate::shell::Boot;

    fn reload(shell: &mut Shell, scale: f32) {
        let mut theme = Theme::default();
        theme.motion.scale = scale;
        let _ = shell.update(Message::Theme(Update::Changed(Box::new(theme))));
    }

    #[test]
    fn the_theme_and_hyprland_set_the_motion() {
        let _motion = isolate(State::DEFAULT);
        let mut boot = Boot::inert();
        boot.theme.motion.scale = 0.5;
        let mut shell = Shell::new(boot);
        assert_eq!(motion::current(), State { scale: 0.5, on: true });

        reload(&mut shell, 2.0);
        let _ = shell.update(Message::Theme(Update::Rejected(String::from(
            "line 2, column 9",
        ))));
        assert_eq!(motion::current(), State { scale: 2.0, on: true });

        let _ = shell.update(Message::Animations(false));
        assert!(motion::off());
        reload(&mut shell, 1.0);
        assert!(
            motion::off(),
            "a reload does not undo Hyprland's switch"
        );
        let _ = shell.update(Message::Animations(true));
        assert_eq!(motion::current(), State::DEFAULT);
    }

    /// Hyprland with its animations off or on, or one that hangs up.
    async fn query(name: &str, reply: Option<&'static str>) -> Vec<Message> {
        let dir = std::env::temp_dir().join(format!(
            "deskshell-animations-{name}-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let paths = Paths::in_dir(&dir);
        let listener = UnixListener::bind(&paths.request).unwrap();
        let server = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut request = [0; 256];
                let read = stream.read(&mut request).await.unwrap();
                let Some(reply) = reply else { continue };
                let answer = if request[..read].starts_with(b"[[BATCH]]") {
                    format!("{reply}\n\n\n[[], []]")
                } else {
                    reply.to_owned()
                };
                stream
                    .write_all(answer.as_bytes())
                    .await
                    .unwrap();
            }
        });
        let mut shell = Shell::new(Boot::inert());
        shell.hypr_client = Some(Client::new(paths));
        let actions = into_stream(shell.animation_query())
            .unwrap()
            .collect::<Vec<_>>()
            .await;
        server.abort();
        std::fs::remove_dir_all(&dir).unwrap();
        actions
            .into_iter()
            .filter_map(|action| match action {
                Action::Output(message) => Some(message),
                _ => None,
            })
            .collect()
    }

    #[tokio::test]
    async fn the_query_sends_the_fade_and_the_switch() {
        let off = query(
            "off",
            Some(r#"{"option": "animations:enabled", "bool": false, "set": true }"#),
        )
        .await;
        assert_eq!(off.len(), 2, "{off:?}");
        assert!(
            off.iter()
                .any(|message| matches!(message, Message::Animations(false)))
        );
        assert!(off.iter().any(
            |message| matches!(message, Message::LayerFade(Fade::Known(fade)) if fade.is_zero())
        ));
        let on = query(
            "on",
            Some(r#"{"option": "animations:enabled", "bool": true, "set": true }"#),
        )
        .await;
        assert!(
            on.iter()
                .any(|message| matches!(message, Message::Animations(true)))
        );
        let lost = query("lost", None).await;
        assert!(
            lost.iter()
                .all(|message| matches!(message, Message::LayerFade(Fade::Unknown))),
            "an unread switch leaves the motion as it is: {lost:?}"
        );
    }
}
