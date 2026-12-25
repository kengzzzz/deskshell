//! Whether a display is on, as Hyprland tells every client that asks (`zwlr_output_power_v1`).

use std::convert::Infallible;
use std::thread;
use std::time::Duration;

use iced::futures::{Stream, StreamExt, stream};
use tokio::sync::watch;
use tokio::time::timeout;
use tracing::warn;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols_wlr::output_power_management::v1::client::zwlr_output_power_manager_v1::ZwlrOutputPowerManagerV1;
use wayland_protocols_wlr::output_power_management::v1::client::zwlr_output_power_v1::{
    self, Mode, ZwlrOutputPowerV1,
};

/// Hyprland says "on" right behind the key that asked for it, on another socket, and the panel
/// lights up later. The display counts as dark for this long after it.
const LIGHT_UP: Duration = Duration::from_millis(500);
/// Hyprland makes this output up while no monitor is left.
const NO_MONITOR: &str = "FALLBACK";

/// Yields the first state and then only changes. It ends with "on" when Hyprland stops telling.
pub fn on(_: &()) -> impl Stream<Item = bool> + use<> {
    // The thread starts with the first poll, when the lock has its own connection: the first
    // one takes `WAYLAND_SOCKET`.
    stream::once(async { follow(watch(), LIGHT_UP) }).flatten()
}

fn follow(receiver: watch::Receiver<Option<bool>>, light_up: Duration) -> impl Stream<Item = bool> {
    stream::unfold(
        (receiver, None),
        move |(mut receiver, last)| async move {
            loop {
                let on = *receiver.borrow_and_update();
                if on == last {
                    receiver.changed().await.ok()?;
                    continue;
                }
                if last == Some(false)
                    && let Ok(Ok(())) = timeout(light_up, receiver.changed()).await
                {
                    continue;
                }
                return on.map(|state| (state, (receiver, on)));
            }
        },
    )
}

/// A thread of its own, so nothing here can hold up a key.
fn watch() -> watch::Receiver<Option<bool>> {
    let (sender, receiver) = watch::channel(None);
    let started = thread::Builder::new()
        .name(String::from("display"))
        .spawn(move || {
            let Err(err) = run(&sender);
            warn!(%err, "cannot tell whether a display is on, so it counts as on");
            sender.send_replace(Some(true));
        });
    if let Err(err) = started {
        warn!(%err, "cannot start the display thread");
    }
    receiver
}

fn run(sender: &watch::Sender<Option<bool>>) -> Result<Infallible, String> {
    let connection = Connection::connect_to_env().map_err(|err| err.to_string())?;
    let (globals, mut queue) =
        registry_queue_init::<State>(&connection).map_err(|err| err.to_string())?;
    let handle = queue.handle();
    let manager = globals
        .bind(&handle, 1..=1, ())
        .map_err(|err| format!("zwlr_output_power_manager_v1: {err}"))?;
    let mut state = State { manager, displays: Vec::new() };
    for global in globals.contents().clone_list() {
        if global.interface == WlOutput::interface().name {
            state.add(
                globals.registry(),
                global.name,
                global.version,
                &handle,
            );
        }
    }
    queue
        .roundtrip(&mut state)
        .map_err(|err| err.to_string())?;
    loop {
        let on = any_on(
            state
                .displays
                .iter()
                .map(|display| display.on),
        );
        sender.send_if_modified(|known| known.replace(on) != Some(on));
        queue
            .blocking_dispatch(&mut state)
            .map_err(|err| err.to_string())?;
    }
}

/// A display whose state is not known counts as on. No display at all is dark.
fn any_on(mut displays: impl Iterator<Item = Option<bool>>) -> bool {
    displays.any(|on| on != Some(false))
}

struct State {
    manager: ZwlrOutputPowerManagerV1,
    displays: Vec<Display>,
}

struct Display {
    global: u32,
    output: WlOutput,
    power: ZwlrOutputPowerV1,
    on: Option<bool>,
}

impl Drop for Display {
    fn drop(&mut self) {
        self.power.destroy();
        if self.output.version() >= 3 {
            self.output.release();
        }
    }
}

impl State {
    fn add(
        &mut self,
        registry: &WlRegistry,
        global: u32,
        version: u32,
        handle: &QueueHandle<Self>,
    ) {
        let output: WlOutput = registry.bind(global, version.min(4), handle, global);
        let power = self
            .manager
            .get_output_power(&output, handle, global);
        self.displays
            .push(Display { global, output, power, on: None });
    }

    fn remove(&mut self, global: u32) {
        self.displays
            .retain(|display| display.global != global);
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wl_registry::Event,
        _data: &GlobalListContents,
        _connection: &Connection,
        handle: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global { name, interface, version }
                if interface == WlOutput::interface().name =>
            {
                state.add(registry, name, version, handle);
            }
            wl_registry::Event::GlobalRemove { name } => state.remove(name),
            _ => {}
        }
    }
}

impl Dispatch<WlOutput, u32> for State {
    fn event(
        state: &mut Self,
        _output: &WlOutput,
        event: wl_output::Event,
        global: &u32,
        _connection: &Connection,
        _handle: &QueueHandle<Self>,
    ) {
        if matches!(event, wl_output::Event::Name { name } if name == NO_MONITOR) {
            state.remove(*global);
        }
    }
}

impl Dispatch<ZwlrOutputPowerV1, u32> for State {
    fn event(
        state: &mut Self,
        _power: &ZwlrOutputPowerV1,
        event: zwlr_output_power_v1::Event,
        global: &u32,
        _connection: &Connection,
        _handle: &QueueHandle<Self>,
    ) {
        let on = match event {
            zwlr_output_power_v1::Event::Mode { mode: WEnum::Value(Mode::On) } => Some(true),
            zwlr_output_power_v1::Event::Mode { mode: WEnum::Value(Mode::Off) } => Some(false),
            _ => None,
        };
        if let Some(display) = state
            .displays
            .iter_mut()
            .find(|display| display.global == *global)
        {
            display.on = on;
        }
    }
}

delegate_noop!(State: ZwlrOutputPowerManagerV1);

#[cfg(test)]
mod tests {
    use iced::futures::FutureExt;
    use tokio::time::{advance, sleep};

    use super::*;

    #[test]
    fn one_display_that_is_on_or_unknown_is_enough() {
        assert!(any_on([Some(false), Some(true)].into_iter()));
        assert!(any_on([Some(false), None].into_iter()));
        assert!(!any_on([Some(false), Some(false)].into_iter()));
        assert!(!any_on([].into_iter()), "no monitor is dark");
    }

    #[tokio::test(start_paused = true)]
    async fn off_comes_at_once_and_on_only_when_the_panel_can_be_lit() {
        let (sender, receiver) = watch::channel(None);
        let mut states = std::pin::pin!(follow(receiver, LIGHT_UP));
        assert_eq!(
            states.next().now_or_never(),
            None,
            "nothing known yet"
        );
        sender.send_replace(Some(true));
        assert_eq!(states.next().now_or_never(), Some(Some(true)));
        sender.send_replace(Some(false));
        assert_eq!(states.next().now_or_never(), Some(Some(false)));
        sender.send_replace(Some(true));
        assert_eq!(
            states.next().now_or_never(),
            None,
            "the waking key may still come"
        );
        advance(LIGHT_UP).await;
        assert_eq!(states.next().now_or_never(), Some(Some(true)));
    }

    #[tokio::test(start_paused = true)]
    async fn a_display_that_goes_dark_again_stays_dark() {
        let (sender, receiver) = watch::channel(Some(false));
        let mut states = std::pin::pin!(follow(receiver, LIGHT_UP));
        assert_eq!(states.next().await, Some(false));
        let flicker = async {
            sender.send_replace(Some(true));
            sleep(LIGHT_UP / 2).await;
            sender.send_replace(Some(false));
            sleep(LIGHT_UP * 2).await;
        };
        tokio::select! {
            state = states.next() => panic!("{state:?} for a flicker"),
            () = flicker => {}
        }
        sender.send_replace(Some(true));
        assert_eq!(states.next().await, Some(true));
        drop(sender);
        assert_eq!(states.next().await, None);
    }
}
