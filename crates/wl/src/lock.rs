//! Waits for the session's unlock through Hyprland's lock notify protocol.

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_registry::WlRegistry;
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop};
use wayland_protocols_hyprland::lock_notify::v1::client::hyprland_lock_notification_v1::{
    self, HyprlandLockNotificationV1,
};
use wayland_protocols_hyprland::lock_notify::v1::client::hyprland_lock_notifier_v1::HyprlandLockNotifierV1;

/// Blocks while the session is locked. Programs start on `Ok`, so a compositor that cannot tell
/// or goes away is an error.
pub fn wait_unlocked() -> Result<(), String> {
    let connection = Connection::connect_to_env().map_err(|err| err.to_string())?;
    wait_on(&connection)
}

fn wait_on(connection: &Connection) -> Result<(), String> {
    let (globals, mut queue) =
        registry_queue_init::<State>(connection).map_err(|err| err.to_string())?;
    let handle = queue.handle();
    let notifier: HyprlandLockNotifierV1 = globals
        .bind(&handle, 1..=1, ())
        .map_err(|err| format!("hyprland_lock_notifier_v1: {err}"))?;
    let _notification = notifier.get_lock_notification(&handle, ());
    let mut state = State { locked: false };
    // Hyprland reports an existing lock as soon as the notification is made. At a locked start it
    // locks itself before it serves a client, and it never reports a dead lock program as unlocked.
    queue
        .roundtrip(&mut state)
        .map_err(|err| err.to_string())?;
    while state.locked {
        queue
            .blocking_dispatch(&mut state)
            .map_err(|err| err.to_string())?;
    }
    Ok(())
}

struct State {
    locked: bool,
}

delegate_noop!(State: HyprlandLockNotifierV1);

impl Dispatch<HyprlandLockNotificationV1, ()> for State {
    fn event(
        state: &mut Self,
        _notification: &HyprlandLockNotificationV1,
        event: hyprland_lock_notification_v1::Event,
        _data: &(),
        _connection: &Connection,
        _queue: &QueueHandle<Self>,
    ) {
        match event {
            hyprland_lock_notification_v1::Event::Locked => state.locked = true,
            hyprland_lock_notification_v1::Event::Unlocked => state.locked = false,
            _ => {}
        }
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _state: &mut Self,
        _registry: &WlRegistry,
        _event: <WlRegistry as Proxy>::Event,
        _data: &GlobalListContents,
        _connection: &Connection,
        _queue: &QueueHandle<Self>,
    ) {
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    use super::*;

    const DISPLAY: u32 = 1;

    fn message(object: u32, opcode: u32, args: &[u8]) -> Vec<u8> {
        let size = u32::try_from(8 + args.len()).unwrap();
        let mut message = object.to_ne_bytes().to_vec();
        message.extend((size << 16 | opcode).to_ne_bytes());
        message.extend(args);
        message
    }

    /// The server end of a Wayland connection, one message at a time.
    struct Compositor(UnixStream);

    impl Compositor {
        fn request(&mut self) -> (u32, u32, Vec<u32>) {
            let mut word = || {
                let mut bytes = [0; 4];
                self.0.read_exact(&mut bytes).unwrap();
                u32::from_ne_bytes(bytes)
            };
            let object = word();
            let head = word();
            let args = (2..head >> 18)
                .map(|_| word())
                .collect();
            (object, head & 0xffff, args)
        }

        fn event(&mut self, object: u32, opcode: u32, args: &[u8]) {
            self.0
                .write_all(&message(object, opcode, args))
                .unwrap();
        }

        /// Serves the client up to the answer that tells it the first state. Returns the id of its
        /// notification.
        fn serve(&mut self, locked: bool) -> u32 {
            let (mut registry, mut notifier, mut notification) = (0, 0, None);
            loop {
                let (object, opcode, args) = self.request();
                let id = *args.last().unwrap();
                match (object, opcode) {
                    (DISPLAY, 0) => {
                        // One write, because the client may hang up after the first message.
                        let mut done = message(id, 0, &[0; 4]);
                        done.extend(message(DISPLAY, 1, &id.to_ne_bytes()));
                        self.0.write_all(&done).unwrap();
                        if let Some(notification) = notification {
                            return notification;
                        }
                    }
                    (DISPLAY, 1) => {
                        registry = id;
                        let mut global = 1u32.to_ne_bytes().to_vec();
                        global.extend(26u32.to_ne_bytes());
                        global.extend(b"hyprland_lock_notifier_v1\0\0\0");
                        global.extend(1u32.to_ne_bytes());
                        self.event(registry, 0, &global);
                    }
                    (object, 0) if object == registry => notifier = id,
                    (object, 1) if object == notifier => {
                        notification = Some(id);
                        if locked {
                            self.event(id, 0, &[]);
                        }
                    }
                    other => panic!("unexpected request {other:?}"),
                }
            }
        }
    }

    fn start(locked: bool) -> (Compositor, u32, JoinHandle<Result<(), String>>) {
        let (client, server) = UnixStream::pair().unwrap();
        let waiting = thread::spawn(move || wait_on(&Connection::from_socket(client).unwrap()));
        let mut compositor = Compositor(server);
        let notification = compositor.serve(locked);
        (compositor, notification, waiting)
    }

    #[test]
    fn a_session_that_is_not_locked_passes_at_once() {
        let (_compositor, _, waiting) = start(false);
        assert_eq!(waiting.join().unwrap(), Ok(()));
    }

    #[test]
    fn a_locked_session_waits_for_the_unlock() {
        let (mut compositor, notification, waiting) = start(true);
        thread::sleep(Duration::from_millis(100));
        assert!(!waiting.is_finished());
        compositor.event(notification, 1, &[]);
        assert_eq!(waiting.join().unwrap(), Ok(()));
    }

    #[test]
    fn a_compositor_that_goes_away_is_an_error() {
        let (compositor, _, waiting) = start(true);
        drop(compositor);
        assert!(waiting.join().unwrap().is_err());
    }
}
