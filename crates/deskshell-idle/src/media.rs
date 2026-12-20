//! Whether any MPRIS player is playing, asked fresh each time a step comes due.

use std::time::Duration;

use tokio::task::JoinSet;
use tokio::time::timeout;
use tracing::debug;
use zbus::fdo::DBusProxy;
use zbus::names::OwnedBusName;
use zbus::{Connection, OwnedVariant};

pub const CALL_LIMIT: Duration = Duration::from_secs(1);
pub const TOTAL_LIMIT: Duration = Duration::from_secs(2);
const PREFIX: &str = "org.mpris.MediaPlayer2.";
const PLAYER_PATH: &str = "/org/mpris/MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";

/// A player that does not answer counts as not playing, so a stuck player never keeps the
/// screen unlocked.
pub async fn playing(conn: &Connection) -> bool {
    timeout(TOTAL_LIMIT, any_playing(conn))
        .await
        .unwrap_or_else(|_| {
            debug!("the media query hit its limit");
            false
        })
}

async fn any_playing(conn: &Connection) -> bool {
    let names = match timeout(CALL_LIMIT, list_names(conn)).await {
        Ok(Ok(names)) => names,
        Ok(Err(err)) => {
            debug!(%err, "cannot list the bus names");
            return false;
        }
        Err(_) => {
            debug!("ListNames did not answer");
            return false;
        }
    };
    let mut calls = JoinSet::new();
    for name in names
        .into_iter()
        .filter(|name| name.as_str().starts_with(PREFIX))
    {
        let conn = conn.clone();
        calls.spawn(async move {
            let name = name.as_str();
            match timeout(CALL_LIMIT, status(&conn, name)).await {
                Ok(Ok(status)) => {
                    debug!(player = name, status, "media player");
                    status == "Playing"
                }
                Ok(Err(err)) => {
                    debug!(player = name, %err, "a media player did not answer");
                    false
                }
                Err(_) => {
                    debug!(player = name, "a media player is stuck");
                    false
                }
            }
        });
    }
    while let Some(result) = calls.join_next().await {
        if result.unwrap_or(false) {
            return true;
        }
    }
    false
}

async fn list_names(conn: &Connection) -> zbus::fdo::Result<Vec<OwnedBusName>> {
    DBusProxy::new(conn)
        .await?
        .list_names()
        .await
}

async fn status(conn: &Connection, name: &str) -> zbus::Result<String> {
    let reply = conn
        .call_method(
            Some(name),
            PLAYER_PATH,
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &(PLAYER, "PlaybackStatus"),
        )
        .await?;
    let value: OwnedVariant = reply.body().deserialize()?;
    String::try_from(value)
}
