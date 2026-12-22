//! The shell's side of the capture clearance: the layer fade and Hyprland's reload notices.

use deskshell_hypr::Notice;
use iced::Task;
use iced::futures::{Stream, StreamExt, stream};
use tokio::sync::broadcast::{self, error::RecvError};
use tracing::{info, warn};

use super::{Message, Shell};
use crate::feed::Feed;
use crate::screenshot::clearance::Fade;

impl Shell {
    pub(super) fn layer_fade_query(&self) -> Task<Message> {
        let Some(client) = self.hypr_client.clone() else {
            return Task::none();
        };
        Task::future(async move {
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
        })
    }

    pub(super) fn layer_fade(&mut self, fade: Fade) {
        info!(?fade, "layer fade");
        self.clearance.set_fade(fade);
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
