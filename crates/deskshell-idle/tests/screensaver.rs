//! The ScreenSaver server on a private bus, its inputs applied in order.

mod common;

use std::time::Duration;

use common::{PrivateBus, next, owner_is, within};
use deskshell_idle::screensaver::{Input, NAME, PATHS, PER_CLIENT, ScreenSaver, TOTAL};
use tokio::sync::{mpsc, watch};
use zbus::Connection;
use zbus::fdo::RequestNameReply;

#[zbus::proxy(
    interface = "org.freedesktop.ScreenSaver",
    default_service = "org.freedesktop.ScreenSaver",
    default_path = "/org/freedesktop/ScreenSaver"
)]
trait Saver {
    fn inhibit(&self, application_name: &str, reason_for_inhibit: &str) -> zbus::Result<u32>;
    #[zbus(name = "UnInhibit")]
    fn un_inhibit(&self, cookie: u32) -> zbus::Result<()>;
    fn get_active(&self) -> zbus::Result<bool>;
    #[zbus(signal)]
    fn active_changed(&self, new_value: bool) -> zbus::Result<()>;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Seen {
    cookies: usize,
    held: bool,
    lost: bool,
}

/// The server, with a task that applies each input in order and publishes the result.
struct Server {
    bus: PrivateBus,
    seen: watch::Receiver<Seen>,
    active: mpsc::UnboundedSender<(bool, bool)>,
}

async fn serve(bus: PrivateBus, conn: Connection) -> Server {
    let (saver, inputs) = ScreenSaver::start(&conn).await.unwrap();
    let (seen_tx, seen) = watch::channel(Seen::default());
    let (active, actives) = mpsc::unbounded_channel();
    tokio::spawn(apply(saver, inputs, actives, seen_tx));
    Server { bus, seen, active }
}

async fn apply(
    mut saver: ScreenSaver,
    mut inputs: mpsc::UnboundedReceiver<Input>,
    mut actives: mpsc::UnboundedReceiver<(bool, bool)>,
    seen: watch::Sender<Seen>,
) {
    let mut held = false;
    loop {
        tokio::select! {
            input = inputs.recv() => {
                let Some(input) = input else { return };
                if matches!(input, Input::Lost) {
                    seen.send_modify(|seen| seen.lost = true);
                    continue;
                }
                if let Some(now) = saver.handle(input) {
                    assert_ne!(now, held, "a change must change the state");
                    held = now;
                }
                let cookies = saver.cookies().len();
                seen.send_modify(|seen| {
                    seen.cookies = cookies;
                    seen.held = held;
                });
            }
            Some((active, emit)) = actives.recv() => {
                if emit {
                    saver.active_changed(active);
                } else {
                    saver.set_active(active);
                }
            }
        }
    }
}

impl Server {
    async fn start() -> Self {
        let bus = PrivateBus::start();
        let conn = bus.connect().await;
        let server = serve(bus, conn).await;
        let probe = server.bus.connect().await;
        owner_is(&probe, NAME, true).await;
        server
    }

    async fn client(&self) -> (Connection, SaverProxy<'static>) {
        let conn = self.bus.connect().await;
        let proxy = SaverProxy::new(&conn).await.unwrap();
        (conn, proxy)
    }

    fn seen(&self) -> Seen {
        *self.seen.borrow()
    }

    async fn cookies(&self, count: usize) {
        let mut seen = self.seen.clone();
        within(seen.wait_for(|seen| seen.cookies == count))
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn inhibit_and_uninhibit() {
    let server = Server::start().await;
    let (_conn, saver) = server.client().await;
    let first = saver
        .inhibit("Video Player", "Playing a video")
        .await
        .unwrap();
    let second = saver
        .inhibit("Video Player", "Another")
        .await
        .unwrap();
    assert_eq!((first, second), (1, 2));
    assert_eq!(
        server.seen(),
        Seen { cookies: 2, held: true, lost: false }
    );
    saver.un_inhibit(first).await.unwrap();
    assert_eq!(server.seen().cookies, 1);
    assert!(server.seen().held);
    saver.un_inhibit(second).await.unwrap();
    assert_eq!(server.seen(), Seen::default());
    saver.un_inhibit(77).await.unwrap();
    assert_eq!(server.seen(), Seen::default());
}

#[tokio::test]
async fn two_clients_and_an_uninhibit_from_the_wrong_sender() {
    let server = Server::start().await;
    let (_a, alice) = server.client().await;
    let (_b, bob) = server.client().await;
    let cookie = alice
        .inhibit("Music", "Playing")
        .await
        .unwrap();
    let other = bob
        .inhibit("Browser", "Video")
        .await
        .unwrap();
    assert_ne!(cookie, other);
    bob.un_inhibit(cookie).await.unwrap();
    assert_eq!(server.seen().cookies, 2);
    alice.un_inhibit(cookie).await.unwrap();
    assert_eq!(server.seen().cookies, 1);
    bob.un_inhibit(other).await.unwrap();
    assert!(!server.seen().held);
}

#[tokio::test]
async fn a_client_that_disconnects_loses_its_cookies() {
    let server = Server::start().await;
    let (stays, stayer) = server.client().await;
    let (leaves, leaver) = server.client().await;
    stayer
        .inhibit("Stays", "Reason")
        .await
        .unwrap();
    leaver
        .inhibit("Leaves", "Reason")
        .await
        .unwrap();
    leaver
        .inhibit("Leaves", "Again")
        .await
        .unwrap();
    assert_eq!(server.seen().cookies, 3);
    drop(leaver);
    leaves.close().await.unwrap();
    server.cookies(1).await;
    assert!(server.seen().held);
    drop(stays);
}

#[tokio::test]
async fn a_client_that_leaves_before_the_reply_does_not_strand_a_cookie() {
    let bus = PrivateBus::start();
    let conn = bus.connect().await;
    let (mut saver, mut inputs) = ScreenSaver::start(&conn).await.unwrap();
    let client = bus.connect().await;
    owner_is(&client, NAME, true).await;
    let name = client.unique_name().unwrap().to_owned();
    let call = zbus::Message::method_call(PATHS[0], "Inhibit")
        .destination(NAME)
        .interface(NAME)
        .build(&("Gone", "Before the reply"))
        .unwrap();
    client.send(&call).await.unwrap();
    client.close().await.unwrap();

    // The worst order: the disconnect is applied before the cookie is stored.
    let mut inhibit = None;
    let mut gone = None;
    while inhibit.is_none() || gone.is_none() {
        match within(inputs.recv()).await.unwrap() {
            input @ Input::Inhibit { .. } => inhibit = Some(input),
            Input::Gone(left) if left.as_str() == name.as_str() => gone = Some(Input::Gone(left)),
            _ => {}
        }
    }
    assert_eq!(saver.handle(gone.unwrap()), None);
    assert_eq!(saver.handle(inhibit.unwrap()), Some(true));
    let checked = within(async {
        loop {
            if let Some(input @ Input::Checked { .. }) = inputs.recv().await {
                return input;
            }
        }
    })
    .await;
    assert_eq!(saver.handle(checked), Some(false));
    assert!(saver.cookies().is_empty());
}

#[tokio::test]
async fn a_released_well_known_name_keeps_the_cookies() {
    let server = Server::start().await;
    let (player, saver) = server.client().await;
    let (other, other_saver) = server.client().await;
    assert_eq!(
        player
            .request_name_with_flags(
                "org.example.Player",
                zbus::fdo::RequestNameFlags::empty()
            )
            .await
            .unwrap(),
        RequestNameReply::PrimaryOwner
    );
    saver
        .inhibit("Player", "Playing")
        .await
        .unwrap();
    other_saver
        .inhibit("Other", "Reason")
        .await
        .unwrap();
    player
        .release_name("org.example.Player")
        .await
        .unwrap();
    // Signals are applied in order, so once the other client's exit is seen, so was the release.
    drop(other_saver);
    other.close().await.unwrap();
    server.cookies(1).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(server.seen().cookies, 1);
    drop(player);
}

#[tokio::test]
async fn the_per_client_limit() {
    let server = Server::start().await;
    let (_conn, saver) = server.client().await;
    for _ in 0..PER_CLIENT {
        saver
            .inhibit("Many", "Reason")
            .await
            .unwrap();
    }
    let err = saver
        .inhibit("Many", "One more")
        .await
        .unwrap_err();
    assert!(limits_exceeded(&err), "{err}");
    let (_other, other) = server.client().await;
    other
        .inhibit("Other", "Reason")
        .await
        .unwrap();
    assert_eq!(server.seen().cookies, PER_CLIENT + 1);
}

#[tokio::test]
async fn the_total_limit() {
    let server = Server::start().await;
    let mut clients = Vec::new();
    for _ in 0..TOTAL / PER_CLIENT {
        let (conn, saver) = server.client().await;
        for _ in 0..PER_CLIENT {
            saver
                .inhibit("Many", "Reason")
                .await
                .unwrap();
        }
        clients.push((conn, saver));
    }
    assert_eq!(server.seen().cookies, TOTAL);
    let (_conn, late) = server.client().await;
    let err = late
        .inhibit("Late", "Reason")
        .await
        .unwrap_err();
    assert!(limits_exceeded(&err), "{err}");
    let (conn, saver) = clients.pop().unwrap();
    drop(saver);
    conn.close().await.unwrap();
    server.cookies(TOTAL - PER_CLIENT).await;
    late.inhibit("Late", "Reason")
        .await
        .unwrap();
}

#[tokio::test]
async fn both_object_paths_share_the_cookies() {
    let server = Server::start().await;
    let (conn, freedesktop) = server.client().await;
    let short = SaverProxy::builder(&conn)
        .path(PATHS[1])
        .build()
        .await
        .unwrap();
    let cookie = short
        .inhibit("Short path", "Reason")
        .await
        .unwrap();
    assert_eq!(server.seen().cookies, 1);
    freedesktop
        .un_inhibit(cookie)
        .await
        .unwrap();
    assert_eq!(server.seen().cookies, 0);
    let cookie = freedesktop
        .inhibit("Long path", "Reason")
        .await
        .unwrap();
    short.un_inhibit(cookie).await.unwrap();
    assert_eq!(server.seen().cookies, 0);
}

#[tokio::test]
async fn get_active_and_active_changed() {
    let server = Server::start().await;
    let (conn, saver) = server.client().await;
    let short = SaverProxy::builder(&conn)
        .path(PATHS[1])
        .build()
        .await
        .unwrap();
    assert!(!saver.get_active().await.unwrap());
    let mut changes = saver
        .receive_active_changed()
        .await
        .unwrap();
    server
        .active
        .send((true, false))
        .unwrap();
    until_active(&saver, true).await;
    assert!(short.get_active().await.unwrap());
    server
        .active
        .send((false, true))
        .unwrap();
    let change = within(next(&mut changes))
        .await
        .unwrap();
    assert!(!change.args().unwrap().new_value);
    assert!(!saver.get_active().await.unwrap());
    server
        .active
        .send((true, true))
        .unwrap();
    let change = within(next(&mut changes))
        .await
        .unwrap();
    assert!(change.args().unwrap().new_value);
}

fn limits_exceeded(err: &zbus::Error) -> bool {
    matches!(err, zbus::Error::FDO(err) if matches!(**err, zbus::fdo::Error::LimitsExceeded(_)))
}

async fn until_active(saver: &SaverProxy<'_>, active: bool) {
    within(async {
        while saver.get_active().await.unwrap() != active {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
}

#[tokio::test]
async fn a_taken_name_is_served_once_its_owner_leaves() {
    let bus = PrivateBus::start();
    let holder = bus.connect().await;
    // A holder with an object server answers calls it has no object for.
    let _ = holder.object_server();
    holder.request_name(NAME).await.unwrap();
    let conn = bus.connect().await;
    let server = serve(bus, conn).await;
    let (_client, saver) = server.client().await;
    assert!(
        within(saver.inhibit("Early", "Reason"))
            .await
            .is_err()
    );
    assert_eq!(server.seen().cookies, 0);
    holder.release_name(NAME).await.unwrap();
    within(async {
        while saver
            .inhibit("Late", "Reason")
            .await
            .is_err()
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert_eq!(server.seen().cookies, 1);
}

#[tokio::test]
async fn a_lost_bus_is_reported() {
    let server = Server::start().await;
    let Server { bus, mut seen, active: _active } = server;
    drop(bus);
    within(seen.wait_for(|seen| seen.lost))
        .await
        .unwrap();
}
