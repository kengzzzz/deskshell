//! The recording edge: a red line around one output, on its own connection.

use std::io;
use std::os::fd::OwnedFd;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use rustix::event::{EventfdFlags, PollFd, PollFlags, Timespec, eventfd, poll};
use rustix::io::Errno;
use wayland_client::backend::WaylandError;
use wayland_client::globals::{BindError, GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_region::WlRegion;
use wayland_client::protocol::wl_registry::WlRegistry;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, delegate_noop};
use wayland_protocols::wp::single_pixel_buffer::v1::client::wp_single_pixel_buffer_manager_v1::WpSinglePixelBufferManagerV1;
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::{
    Layer, ZwlrLayerShellV1,
};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::{
    self, Anchor, KeyboardInteractivity, ZwlrLayerSurfaceV1,
};

const NAMESPACE: &str = "deskshell-recording";
const WIDTH: u32 = 3;
const RETRY: Duration = Duration::from_secs(1);

const TOP_BOTTOM: Anchor = Anchor::Top.union(Anchor::Bottom);
const LEFT_RIGHT: Anchor = Anchor::Left.union(Anchor::Right);
// A side of 0 takes the output's length.
const STRIPS: [(Anchor, u32, u32); 4] = [
    (Anchor::Top.union(LEFT_RIGHT), 0, WIDTH),
    (Anchor::Bottom.union(LEFT_RIGHT), 0, WIDTH),
    (Anchor::Left.union(TOP_BOTTOM), WIDTH, 0),
    (Anchor::Right.union(TOP_BOTTOM), WIDTH, 0),
];

/// Dropping it takes the edge away.
#[derive(Debug)]
pub struct Edge {
    stop: Arc<OwnedFd>,
}

impl Edge {
    pub const RED: [u8; 3] = [0xe5, 0x48, 0x4d];

    /// Draws around `output`, or around the focused output when that one is not there. The edge
    /// comes back after an unplug. `report` gets each new reason why it cannot be drawn.
    pub fn show(
        output: Option<String>,
        report: impl FnMut(&str) + Send + 'static,
    ) -> io::Result<Self> {
        let stop = Arc::new(eventfd(
            0,
            EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK,
        )?);
        let stopped = Arc::clone(&stop);
        thread::Builder::new()
            .name(String::from("recording-edge"))
            .spawn(move || run(output.as_deref(), &stopped, report))?;
        Ok(Self { stop })
    }
}

impl Drop for Edge {
    fn drop(&mut self) {
        let _ = rustix::io::write(&*self.stop, &1u64.to_ne_bytes());
    }
}

fn run(output: Option<&str>, stop: &OwnedFd, mut report: impl FnMut(&str)) {
    let mut reported = String::new();
    loop {
        let reason = match Session::open(output).and_then(|mut session| session.run(stop)) {
            Ok(()) => return,
            Err(reason) => reason,
        };
        if reason != reported {
            report(&reason);
            reported = reason;
        }
        if stopped_within(stop, RETRY) {
            return;
        }
    }
}

fn stopped_within(stop: &OwnedFd, timeout: Duration) -> bool {
    let timeout = Timespec::try_from(timeout).ok();
    let mut fds = [PollFd::new(stop, PollFlags::IN)];
    matches!(poll(&mut fds, timeout.as_ref()), Ok(ready) if ready > 0)
}

struct State {
    compositor: WlCompositor,
    pixel: WlBuffer,
    strips: Vec<Strip>,
    names: Vec<(WlOutput, String)>,
    closed: bool,
}

struct Strip {
    surface: WlSurface,
    viewport: WpViewport,
}

struct Session {
    queue: EventQueue<State>,
    state: State,
}

impl Session {
    fn open(wanted: Option<&str>) -> Result<Self, String> {
        let connection = Connection::connect_to_env().map_err(|err| err.to_string())?;
        let (globals, mut queue) =
            registry_queue_init::<State>(&connection).map_err(|err| err.to_string())?;
        let handle = queue.handle();
        let bind = |name: &str, err: BindError| format!("{name}: {err}");
        let compositor: WlCompositor = globals
            .bind(&handle, 4..=6, ())
            .map_err(|err| bind("wl_compositor", err))?;
        let layer_shell: ZwlrLayerShellV1 = globals
            .bind(&handle, 1..=4, ())
            .map_err(|err| bind("zwlr_layer_shell_v1", err))?;
        let viewporter: WpViewporter = globals
            .bind(&handle, 1..=1, ())
            .map_err(|err| bind("wp_viewporter", err))?;
        let pixels: WpSinglePixelBufferManagerV1 = globals
            .bind(&handle, 1..=1, ())
            .map_err(|err| bind("wp_single_pixel_buffer_manager_v1", err))?;
        if !bind_outputs(&globals, &handle) {
            return Err(String::from("there is no output"));
        }
        let [r, g, b] = Edge::RED.map(|channel| u32::from(channel) * 0x0101_0101);
        let pixel = pixels.create_u32_rgba_buffer(r, g, b, u32::MAX, &handle, ());
        let mut state =
            State { compositor, pixel, strips: Vec::new(), names: Vec::new(), closed: false };
        queue
            .roundtrip(&mut state)
            .map_err(|err| err.to_string())?;
        let output = state
            .names
            .iter()
            .find(|(_, name)| Some(name.as_str()) == wanted)
            .map(|(output, _)| output);
        let strips = STRIPS
            .iter()
            .enumerate()
            .map(|(index, &(anchor, width, height))| {
                let surface = state
                    .compositor
                    .create_surface(&handle, ());
                let viewport = viewporter.get_viewport(&surface, &handle, ());
                let region = state
                    .compositor
                    .create_region(&handle, ());
                surface.set_input_region(Some(&region));
                region.destroy();
                let layer = layer_shell.get_layer_surface(
                    &surface,
                    output,
                    Layer::Overlay,
                    String::from(NAMESPACE),
                    &handle,
                    index,
                );
                layer.set_size(width, height);
                layer.set_anchor(anchor);
                layer.set_exclusive_zone(-1);
                layer.set_keyboard_interactivity(KeyboardInteractivity::None);
                surface.commit();
                Strip { surface, viewport }
            })
            .collect();
        state.strips = strips;
        Ok(Self { queue, state })
    }

    fn run(&mut self, stop: &OwnedFd) -> Result<(), String> {
        loop {
            self.queue
                .dispatch_pending(&mut self.state)
                .map_err(|err| err.to_string())?;
            if self.state.closed {
                return Err(String::from("the compositor closed it"));
            }
            match self.queue.flush() {
                Err(WaylandError::Io(err)) if err.kind() == io::ErrorKind::WouldBlock => {}
                result => result.map_err(|err| err.to_string())?,
            }
            let Some(guard) = self.queue.prepare_read() else {
                continue;
            };
            let connection = guard.connection_fd();
            let mut fds =
                [PollFd::new(&connection, PollFlags::IN), PollFd::new(stop, PollFlags::IN)];
            match poll(&mut fds, None) {
                Ok(_) => {}
                Err(Errno::INTR) => continue,
                Err(err) => return Err(format!("poll: {err}")),
            }
            if !fds[1].revents().is_empty() {
                return Ok(());
            }
            match guard.read() {
                Err(WaylandError::Io(err)) if err.kind() == io::ErrorKind::WouldBlock => {}
                result => {
                    result.map_err(|err| err.to_string())?;
                }
            }
        }
    }
}

fn bind_outputs(globals: &GlobalList, handle: &QueueHandle<State>) -> bool {
    globals.contents().with_list(|list| {
        let mut any = false;
        for global in list {
            if global.interface == WlOutput::interface().name {
                any = true;
                let version = global.version.min(4);
                let _: WlOutput = globals
                    .registry()
                    .bind(global.name, version, handle, ());
            }
        }
        any
    })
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

impl Dispatch<WlOutput, ()> for State {
    fn event(
        state: &mut Self,
        output: &WlOutput,
        event: wl_output::Event,
        _data: &(),
        _connection: &Connection,
        _queue: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Name { name } = event {
            state.names.push((output.clone(), name));
        }
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, usize> for State {
    fn event(
        state: &mut Self,
        layer: &ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        &index: &usize,
        _connection: &Connection,
        queue: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_layer_surface_v1::Event::Configure { serial, width, height } => {
                let Strip { surface, viewport } = &state.strips[index];
                let (width, height) = (width.max(1) as i32, height.max(1) as i32);
                layer.ack_configure(serial);
                viewport.set_destination(width, height);
                let region = state
                    .compositor
                    .create_region(queue, ());
                region.add(0, 0, width, height);
                // The patched Hyprland keeps only an opaque overlay without input out of captures.
                surface.set_opaque_region(Some(&region));
                region.destroy();
                surface.attach(Some(&state.pixel), 0, 0);
                surface.damage_buffer(0, 0, 1, 1);
                surface.commit();
            }
            zwlr_layer_surface_v1::Event::Closed => state.closed = true,
            _ => {}
        }
    }
}

delegate_noop!(State: WlCompositor);
delegate_noop!(State: WlRegion);
delegate_noop!(State: ignore WlSurface);
delegate_noop!(State: ignore WlBuffer);
delegate_noop!(State: ZwlrLayerShellV1);
delegate_noop!(State: WpViewporter);
delegate_noop!(State: WpViewport);
delegate_noop!(State: WpSinglePixelBufferManagerV1);
