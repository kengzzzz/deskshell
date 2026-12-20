//! The MPRIS query against fake players on a private bus.

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{PrivateBus, owner_is, within};
use deskshell_idle::media::{TOTAL_LIMIT, playing};
use tokio::sync::Notify;
use zbus::{Connection, interface};

enum Mode {
    Answer,
    Hang,
    Leave(Arc<Notify>),
}

struct Player {
    status: &'static str,
    mode: Mode,
}

#[interface(name = "org.mpris.MediaPlayer2.Player")]
impl Player {
    #[zbus(property)]
    async fn playback_status(&self) -> String {
        match &self.mode {
            Mode::Answer => {}
            Mode::Hang => tokio::time::sleep(Duration::from_secs(30)).await,
            Mode::Leave(asked) => {
                asked.notify_one();
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
        }
        self.status.to_owned()
    }
}

async fn player(bus: &PrivateBus, name: &str, status: &'static str, mode: Mode) -> Connection {
    let conn = bus.connect().await;
    conn.object_server()
        .at("/org/mpris/MediaPlayer2", Player { status, mode })
        .await
        .unwrap();
    conn.request_name(name).await.unwrap();
    owner_is(&conn, name, true).await;
    conn
}

#[tokio::test]
async fn no_player_is_not_playing() {
    let bus = PrivateBus::start();
    let _other = player(
        &bus,
        "org.example.NotAPlayer",
        "Playing",
        Mode::Answer,
    )
    .await;
    assert!(!playing(&bus.connect().await).await);
}

#[tokio::test]
async fn one_playing_player() {
    let bus = PrivateBus::start();
    let _player = player(
        &bus,
        "org.mpris.MediaPlayer2.music",
        "Playing",
        Mode::Answer,
    )
    .await;
    assert!(playing(&bus.connect().await).await);
}

#[tokio::test]
async fn two_players_with_one_playing() {
    let bus = PrivateBus::start();
    let _paused = player(
        &bus,
        "org.mpris.MediaPlayer2.music",
        "Paused",
        Mode::Answer,
    )
    .await;
    let query = bus.connect().await;
    assert!(!playing(&query).await);
    let _video = player(
        &bus,
        "org.mpris.MediaPlayer2.video",
        "Playing",
        Mode::Answer,
    )
    .await;
    assert!(playing(&query).await);
}

#[tokio::test]
async fn a_player_that_never_answers_counts_as_not_playing() {
    let bus = PrivateBus::start();
    let _stuck = player(
        &bus,
        "org.mpris.MediaPlayer2.stuck",
        "Playing",
        Mode::Hang,
    )
    .await;
    let query = bus.connect().await;
    let start = Instant::now();
    assert!(!within(playing(&query)).await);
    assert!(start.elapsed() < TOTAL_LIMIT + Duration::from_millis(500));

    let _video = player(
        &bus,
        "org.mpris.MediaPlayer2.video",
        "Playing",
        Mode::Answer,
    )
    .await;
    let start = Instant::now();
    assert!(within(playing(&query)).await);
    assert!(start.elapsed() < Duration::from_millis(900));
}

#[tokio::test]
async fn a_player_that_leaves_during_the_query_counts_as_not_playing() {
    let bus = PrivateBus::start();
    let asked = Arc::new(Notify::new());
    let leaving = player(
        &bus,
        "org.mpris.MediaPlayer2.leaving",
        "Playing",
        Mode::Leave(Arc::clone(&asked)),
    )
    .await;
    let query = bus.connect().await;
    let start = Instant::now();
    let (answer, ()) = tokio::join!(playing(&query), async {
        asked.notified().await;
        leaving.close().await.unwrap();
    });
    assert!(!answer);
    assert!(start.elapsed() < Duration::from_millis(900));
}
