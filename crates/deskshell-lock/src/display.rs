//! Whether a display is on, as Hyprland tells every client that asks (`zwlr_output_power_v1`).

use std::convert::Infallible;
use std::thread;
use std::time::Duration;

use deskshell_auth::flow::Light;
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

/// Hyprland says "on" right behind the key that asked for it, on another socket. The display
/// counts as dark for this long after it.
const KEY_BEHIND: Duration = Duration::from_millis(500);
/// A monitor can stay black for up to 3 s after "on". This is the rest of them.
const LIGHT_UP: Duration = Duration::from_millis(2500);
/// A monitor can leave and come back when it wakes, while a person already types.
const MOMENT: Duration = Duration::from_secs(2);
/// Hyprland makes this output up while no monitor is left.
const NO_MONITOR: &str = "FALLBACK";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Power {
    On,
    Off,
    /// No monitor is left.
    Gone,
}

/// Yields the first state and then only changes. It ends with `On` when Hyprland stops telling.
pub fn light(_: &()) -> impl Stream<Item = Light> + use<> {
    // The thread starts with the first poll, when the lock has its own connection: the first
    // one takes `WAYLAND_SOCKET`.
    stream::once(async { follow(watch()) }).flatten()
}

/// Goes one state on after its wait, and any news starts the wait again.
fn follow(receiver: watch::Receiver<Option<Power>>) -> impl Stream<Item = Light> {
    stream::unfold(
        (receiver, None),
        |(mut receiver, last)| async move {
            loop {
                let power = *receiver.borrow_and_update();
                let (light, wait) = match (power, last) {
                    (Some(Power::Gone), Some(_)) => (Some(Light::Off), Some(MOMENT)),
                    (Some(Power::Gone | Power::Off), _) => (Some(Light::Off), None),
                    (Some(Power::On), Some(Light::Off)) => (Some(Light::Waking), Some(KEY_BEHIND)),
                    (Some(Power::On), Some(Light::Waking)) => (Some(Light::On), Some(LIGHT_UP)),
                    (Some(Power::On), _) => (Some(Light::On), None),
                    (None, _) => (None, None),
                };
                if light == last {
                    receiver.changed().await.ok()?;
                    continue;
                }
                if let Some(wait) = wait
                    && let Ok(Ok(())) = timeout(wait, receiver.changed()).await
                {
                    continue;
                }
                return light.map(|state| (state, (receiver, light)));
            }
        },
    )
}

/// A thread of its own, so nothing here can hold up a key.
fn watch() -> watch::Receiver<Option<Power>> {
    let (sender, receiver) = watch::channel(None);
    let started = thread::Builder::new()
        .name(String::from("display"))
        .spawn(move || {
            let Err(err) = run(&sender);
            warn!(%err, "cannot tell whether a display is on, so it counts as on");
            sender.send_replace(Some(Power::On));
        });
    if let Err(err) = started {
        warn!(%err, "cannot start the display thread");
    }
    receiver
}

fn run(sender: &watch::Sender<Option<Power>>) -> Result<Infallible, String> {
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
        let power = power(
            state
                .displays
                .iter()
                .map(|display| display.on),
        );
        sender.send_if_modified(|known| known.replace(power) != Some(power));
        queue
            .blocking_dispatch(&mut state)
            .map_err(|err| err.to_string())?;
    }
}

/// A display whose state is not known counts as on.
fn power(displays: impl Iterator<Item = Option<bool>>) -> Power {
    displays.fold(Power::Gone, |power, on| match on {
        Some(false) if power != Power::On => Power::Off,
        _ => Power::On,
    })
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
    use deskshell_auth::flow::{Action, Event, LockFlow};
    use deskshell_auth::worker::ToParent;
    use iced::futures::FutureExt;
    use tokio::time::{advance, sleep};

    use super::*;

    #[test]
    fn one_display_that_is_on_or_unknown_is_enough() {
        for (displays, want) in [
            (&[Some(false), Some(true)][..], Power::On),
            (&[Some(true), Some(false)], Power::On),
            (&[Some(false), None], Power::On),
            (&[Some(false), Some(false)], Power::Off),
            (&[], Power::Gone),
        ] {
            assert!(
                power(displays.iter().copied()) == want,
                "{displays:?}"
            );
        }
    }

    #[derive(Clone)]
    enum Step {
        Outputs(&'static [Option<bool>]),
        Wait(u64),
        Keys(&'static str),
    }
    use Step::{Keys, Outputs, Wait};

    const ON: Step = Outputs(&[Some(true)]);
    const OFF: Step = Outputs(&[Some(false)]);
    const GONE: Step = Outputs(&[]);

    /// What PAM gets after these steps on a lock whose display was on.
    async fn sent(steps: &[Step]) -> String {
        let (sender, receiver) = watch::channel(None);
        let mut states = std::pin::pin!(follow(receiver));
        let mut flow = LockFlow::new();
        for step in [ON].iter().chain(steps) {
            let mut wait = 1;
            match step {
                Outputs(on) => drop(sender.send_replace(Some(power(on.iter().copied())))),
                Wait(ms) => wait = *ms,
                Keys(keys) => keys
                    .chars()
                    .for_each(|key| drop(flow.handle(Event::Type(key)))),
            }
            let told = async {
                while let Some(state) = states.next().await {
                    flow.handle(Event::Display(state));
                }
            };
            let _ = timeout(Duration::from_millis(wait), told).await;
        }
        flow.handle(Event::Submit);
        flow.handle(Event::KeyChecked(true));
        let message = ToParent::Prompt { echo: false, text: String::new() };
        match &flow.handle(Event::Worker { attempt: 1, message })[..] {
            [Action::Answer { secret, .. }] => String::from_utf8_lossy(secret.as_bytes()).into(),
            _ => String::new(),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_space_types_only_once_the_panel_had_the_time_to_light_up() {
        let mut got = Vec::new();
        for steps in [
            &[Keys(" "), ON, Wait(1500), Keys(" "), Wait(500), Keys("123456")][..],
            &[Keys(" "), ON, Wait(300), Keys("a"), Wait(2600), Keys("  123456")],
            &[Keys(" "), ON, Wait(600), Keys("a b")],
            &[Keys("12"), ON, Wait(1500), Keys(" 3")],
            &[Keys(" "), ON, Wait(3100), Keys(" 123")],
        ] {
            got.push(sent(&[&[OFF], steps].concat()).await);
        }
        assert_eq!(got, ["123456", "123456", "a b", "12 3", " 123"]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_monitor_that_leaves_for_a_moment_keeps_the_pin() {
        let mut got = Vec::new();
        for steps in [
            &[Keys("12"), GONE, Wait(1000), Keys("3"), ON, Keys("456")][..],
            &[Keys("12"), GONE, Outputs(&[None]), GONE, Wait(1900), ON, Keys("3456")],
            &[OFF, Keys(" "), ON, Wait(1500), Keys("12"), GONE, Wait(1000), ON, Keys("3456")],
            &[OFF, Keys("12"), ON, Wait(1500), GONE, Wait(4000), ON, Keys("3456")],
            &[OFF, Keys(" "), ON, Wait(1500), Keys("12"), OFF, Wait(500), Keys("3456")],
        ] {
            got.push(sent(steps).await);
        }
        assert_eq!(got, ["123456"; 5]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_pin_from_before_the_dark_is_cleared() {
        let mut got = Vec::new();
        for steps in [
            &[Keys("12"), GONE, Wait(2100), Keys(" 123456")][..],
            &[Keys("12"), GONE, Wait(4000), ON, Wait(1000), Keys(" 123456")],
            &[Keys("12"), GONE, Wait(1000), OFF, Keys(" 123456")],
            &[Keys("12"), GONE, Wait(1000), ON, Wait(1000), OFF, Keys(" 123456")],
            &[Keys("12"), OFF, GONE, Wait(1000), Keys(" 123456")],
            &[OFF, Keys(" "), ON, Wait(1500), Keys("12"), Wait(1600), OFF, Keys(" 123456")],
        ] {
            got.push(sent(steps).await);
        }
        assert_eq!(got, ["123456"; 6]);
    }

    #[tokio::test(start_paused = true)]
    async fn off_comes_at_once_and_on_in_two_steps() {
        let (sender, receiver) = watch::channel(None);
        let mut states = std::pin::pin!(follow(receiver));
        assert_eq!(
            states.next().now_or_never(),
            None,
            "nothing known yet"
        );
        sender.send_replace(Some(Power::On));
        assert_eq!(
            states.next().now_or_never(),
            Some(Some(Light::On))
        );
        sender.send_replace(Some(Power::Off));
        assert_eq!(
            states.next().now_or_never(),
            Some(Some(Light::Off))
        );
        sender.send_replace(Some(Power::On));
        for (wait, state) in [(KEY_BEHIND, Light::Waking), (LIGHT_UP, Light::On)] {
            assert_eq!(
                states.next().now_or_never(),
                None,
                "{state:?} came early"
            );
            advance(wait).await;
            assert_eq!(states.next().now_or_never(), Some(Some(state)));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_display_that_goes_dark_again_stays_dark() {
        let (sender, receiver) = watch::channel(Some(Power::Off));
        let mut states = std::pin::pin!(follow(receiver));
        assert_eq!(states.next().await, Some(Light::Off));
        let flicker = async {
            sender.send_replace(Some(Power::On));
            sleep(KEY_BEHIND / 2).await;
            sender.send_replace(Some(Power::Off));
            sleep(LIGHT_UP * 2).await;
        };
        tokio::select! {
            state = states.next() => panic!("{state:?} for a flicker"),
            () = flicker => {}
        }
        sender.send_replace(Some(Power::On));
        assert_eq!(states.next().await, Some(Light::Waking));
        drop(sender);
        assert_eq!(states.next().await, Some(Light::On));
        assert_eq!(states.next().await, None);
    }
}
