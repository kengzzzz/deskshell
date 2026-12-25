//! The curtain: the lock's last picture on a layer over the desktop, faded out after the unlock.

use std::fs::File;
use std::io::{ErrorKind, Write};
use std::os::fd::AsFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use deskshell_ui::anim::{Easing, Tween, motion};
use iced::window::Screenshot;
use rustix::event::{PollFd, PollFlags, Timespec};
use rustix::io::Errno;
use tokio::sync::oneshot;
use tracing::{info, warn};
use wayland_client::backend::WaylandError;
use wayland_client::globals::{BindError, GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_callback::{self, WlCallback};
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_output::WlOutput;
use wayland_client::protocol::wl_region::WlRegion;
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_shm::{self, WlShm};
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, delegate_noop};
use wayland_protocols::wp::alpha_modifier::v1::client::wp_alpha_modifier_surface_v1::WpAlphaModifierSurfaceV1;
use wayland_protocols::wp::alpha_modifier::v1::client::wp_alpha_modifier_v1::WpAlphaModifierV1;
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::{
    Layer, ZwlrLayerShellV1,
};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::{
    self, Anchor, KeyboardInteractivity, ZwlrLayerSurfaceV1,
};

const NAMESPACE: &str = "deskshell-unlock";
const LENGTH: Duration = motion::TRAVEL;
/// The longest an unlock waits for its curtain.
pub const PATIENCE: Duration = Duration::from_millis(150);
/// How long past its length a fade may take. A dark display asks for no frame.
const GRACE: Duration = Duration::from_millis(200);

/// Set by [`Curtain::lift`]. `main` waits on it, because the exit ends the fade.
static LIFTED: Mutex<Option<Receiver<()>>> = Mutex::new(None);

enum Command {
    Cover(Vec<Screenshot>, oneshot::Sender<()>),
    Lift,
}

/// It has its own connection, so whatever goes wrong here leaves the lock alone. Dropping it
/// takes the layers away.
pub struct Curtain {
    commands: Sender<Command>,
    ended: Receiver<()>,
    /// Whoever sets it first decides: the thread right before it shows the picture, or the
    /// unlock that goes on without one.
    decided: Arc<AtomicBool>,
}

impl Curtain {
    /// Hangs an empty layer under the lock. By the unlock Hyprland's own fade-in of it is over.
    pub fn hang() -> Option<Self> {
        if motion::off() {
            return None;
        }
        let (commands, received) = mpsc::channel();
        let (end, ended) = mpsc::channel();
        let decided = Arc::new(AtomicBool::new(false));
        let shared = Arc::clone(&decided);
        let started = thread::Builder::new()
            .name(String::from("curtain"))
            .spawn(move || {
                let _end = end;
                if let Err(err) = run(&received, &shared) {
                    warn!(%err, "no fade at the unlock");
                }
            });
        match started {
            Ok(_) => Some(Self { commands, ended, decided }),
            Err(err) => {
                warn!(%err, "cannot start the curtain thread");
                None
            }
        }
    }

    /// Answers when the pictures are up, or with an error when they never will be.
    pub fn cover(&self, pictures: Vec<Screenshot>) -> oneshot::Receiver<()> {
        let (covered, answer) = oneshot::channel();
        let _ = self
            .commands
            .send(Command::Cover(pictures, covered));
        answer
    }

    /// Call it with the unlock. A picture that is not up by now never comes.
    pub fn lift(self) {
        if self
            .decided
            .swap(true, Ordering::SeqCst)
            && self
                .commands
                .send(Command::Lift)
                .is_ok()
        {
            *LIFTED
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(self.ended);
        }
    }
}

#[cfg(test)]
impl Curtain {
    /// One with nobody behind it.
    pub fn stuck() -> Self {
        let (commands, _) = mpsc::channel();
        let (_, ended) = mpsc::channel();
        Self { commands, ended, decided: Arc::default() }
    }
}

/// Waits for the fade of a lifted curtain.
pub fn wait() {
    let lifted = LIFTED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take();
    if let Some(ended) = lifted {
        let _ = ended.recv_timeout(motion::length(LENGTH) + 2 * GRACE);
    }
}

struct Globals {
    compositor: WlCompositor,
    shm: WlShm,
    layer_shell: ZwlrLayerShellV1,
    viewporter: WpViewporter,
    alpha: WpAlphaModifierV1,
}

struct Panel {
    surface: WlSurface,
    layer: ZwlrLayerSurfaceV1,
    viewport: WpViewport,
    alpha: WpAlphaModifierSurfaceV1,
    size: (u32, u32),
    /// The frame it asked for came.
    due: bool,
}

struct State {
    panels: Vec<Panel>,
}

fn run(commands: &Receiver<Command>, decided: &AtomicBool) -> Result<(), String> {
    let connection = Connection::connect_to_env().map_err(|err| format!("connect: {err}"))?;
    let (list, mut queue) =
        registry_queue_init::<State>(&connection).map_err(|err| format!("registry: {err}"))?;
    let handle = queue.handle();
    let bind = |name: &str, err: BindError| format!("{name}: {err}");
    let globals = Globals {
        compositor: list
            .bind(&handle, 4..=6, ())
            .map_err(|err| bind("wl_compositor", err))?,
        shm: list
            .bind(&handle, 1..=1, ())
            .map_err(|err| bind("wl_shm", err))?,
        layer_shell: list
            .bind(&handle, 1..=4, ())
            .map_err(|err| bind("zwlr_layer_shell_v1", err))?,
        viewporter: list
            .bind(&handle, 1..=1, ())
            .map_err(|err| bind("wp_viewporter", err))?,
        alpha: list
            .bind(&handle, 1..=1, ())
            .map_err(|err| bind("wp_alpha_modifier_v1", err))?,
    };
    let mut state = State { panels: Vec::new() };
    for global in list.contents().clone_list() {
        if global.interface == WlOutput::interface().name {
            let output = list
                .registry()
                .bind(global.name, global.version.min(4), &handle, ());
            let index = state.panels.len();
            state
                .panels
                .push(globals.panel(&handle, &output, index));
        }
    }
    roundtrip(&mut queue, &mut state)?;
    let empty = globals.buffer(&handle, (1, 1), wl_shm::Format::Argb8888, &[0; 4])?;
    for panel in &state.panels {
        panel.show(&empty);
    }
    roundtrip(&mut queue, &mut state)?;

    let Ok(Command::Cover(pictures, covered)) = commands.recv() else {
        return Ok(());
    };
    let started = Instant::now();
    roundtrip(&mut queue, &mut state)?;
    let mut shown = Vec::with_capacity(state.panels.len());
    for panel in &state.panels {
        if let Some(picture) = fitting(&pictures, panel.size) {
            let size = (picture.size.width, picture.size.height);
            let pixels = bgrx(&picture.rgba);
            shown.push((
                panel,
                globals.buffer(&handle, size, wl_shm::Format::Xrgb8888, &pixels)?,
            ));
        }
    }
    if shown.is_empty() {
        return Err(String::from("no picture fits a display"));
    }
    if decided.swap(true, Ordering::SeqCst) {
        return Err(format!(
            "the picture took over {} ms",
            PATIENCE.as_millis()
        ));
    }
    for (panel, picture) in &shown {
        panel.show(picture);
    }
    drop(shown);
    roundtrip(&mut queue, &mut state)?;
    info!(ms = started.elapsed().as_millis(), "curtain up");
    let _ = covered.send(());

    let Ok(Command::Lift) = commands.recv() else {
        return Ok(());
    };
    fade(&connection, &mut queue, &mut state)
}

fn fade(
    connection: &Connection,
    queue: &mut EventQueue<State>,
    state: &mut State,
) -> Result<(), String> {
    let handle = queue.handle();
    let limit = Instant::now() + motion::length(LENGTH) + GRACE;
    let mut opacity = Tween::new(1.0_f32, LENGTH, Easing::OutCubic);
    let mut frames = 0u32;
    for (index, panel) in state.panels.iter().enumerate() {
        panel.surface.frame(&handle, index);
        panel.surface.commit();
    }
    while next(connection, queue, state, limit)? {
        let now = Instant::now();
        // Only the first call starts it, so it starts with a frame and not before.
        opacity.set(0.0, now);
        let moving = opacity.settle(now);
        frames += 1;
        for (index, panel) in state.panels.iter_mut().enumerate() {
            if !moving {
                panel.alpha.set_multiplier(0);
                panel.surface.commit();
            } else if std::mem::take(&mut panel.due) {
                panel
                    .alpha
                    .set_multiplier(factor(opacity.value()));
                panel.surface.frame(&handle, index);
                panel.surface.commit();
            }
        }
        if !moving {
            break;
        }
    }
    for panel in &state.panels {
        panel.layer.destroy();
        panel.surface.destroy();
    }
    roundtrip(queue, state)?;
    info!(frames, "curtain gone");
    Ok(())
}

/// False past `limit`.
fn next(
    connection: &Connection,
    queue: &mut EventQueue<State>,
    state: &mut State,
    limit: Instant,
) -> Result<bool, String> {
    loop {
        queue
            .dispatch_pending(state)
            .map_err(|err| format!("dispatch: {err}"))?;
        if state
            .panels
            .iter()
            .any(|panel| panel.due)
        {
            return Ok(true);
        }
        connection
            .flush()
            .map_err(|err| format!("flush: {err}"))?;
        let Some(guard) = queue.prepare_read() else {
            continue;
        };
        let left = limit.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(false);
        }
        let left = Timespec::try_from(left).map_err(|err| format!("poll: {err}"))?;
        let fd = guard.connection_fd();
        let mut fds = [PollFd::new(&fd, PollFlags::IN)];
        match rustix::event::poll(&mut fds, Some(&left)) {
            Ok(0) => return Ok(false),
            Ok(_) => {}
            Err(Errno::INTR) => continue,
            Err(err) => return Err(format!("poll: {err}")),
        }
        match guard.read() {
            Ok(_) => {}
            Err(WaylandError::Io(err)) if err.kind() == ErrorKind::WouldBlock => {}
            Err(err) => return Err(format!("read: {err}")),
        }
    }
}

fn roundtrip(queue: &mut EventQueue<State>, state: &mut State) -> Result<(), String> {
    queue
        .roundtrip(state)
        .map(|_| ())
        .map_err(|err| format!("dispatch: {err}"))
}

/// The lock draws the same on every display, so any picture of the right size will do.
fn fitting(pictures: &[Screenshot], (width, height): (u32, u32)) -> Option<&Screenshot> {
    pictures.iter().find(|picture| {
        let near = |pixels: u32, wanted: u32| {
            (f64::from(pixels) / f64::from(picture.scale_factor) - f64::from(wanted)).abs() < 1.5
        };
        near(picture.size.width, width) && near(picture.size.height, height)
    })
}

/// `Xrgb8888` as it lies in memory, the format every compositor takes.
fn bgrx(rgba: &[u8]) -> Vec<u8> {
    let mut bytes = rgba.to_vec();
    for pixel in bytes.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    bytes
}

fn factor(opacity: f32) -> u32 {
    (f64::from(opacity.clamp(0.0, 1.0)) * f64::from(u32::MAX)) as u32
}

impl Globals {
    fn panel(&self, handle: &QueueHandle<State>, output: &WlOutput, index: usize) -> Panel {
        let surface = self
            .compositor
            .create_surface(handle, ());
        let region = self
            .compositor
            .create_region(handle, ());
        surface.set_input_region(Some(&region));
        region.destroy();
        let layer = self.layer_shell.get_layer_surface(
            &surface,
            Some(output),
            Layer::Overlay,
            String::from(NAMESPACE),
            handle,
            index,
        );
        layer.set_anchor(Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        // No buffer before the first configure is acknowledged.
        surface.commit();
        Panel {
            viewport: self
                .viewporter
                .get_viewport(&surface, handle, ()),
            alpha: self
                .alpha
                .get_surface(&surface, handle, ()),
            surface,
            layer,
            size: (0, 0),
            due: false,
        }
    }

    fn buffer(
        &self,
        handle: &QueueHandle<State>,
        (width, height): (u32, u32),
        format: wl_shm::Format,
        pixels: &[u8],
    ) -> Result<WlBuffer, String> {
        let memory = |err: std::io::Error| format!("memfd: {err}");
        let fd = rustix::fs::memfd_create(NAMESPACE, rustix::fs::MemfdFlags::CLOEXEC)
            .map_err(|err| memory(err.into()))?;
        let mut file = File::from(fd);
        file.write_all(pixels).map_err(memory)?;
        let size = |value: usize| i32::try_from(value).map_err(|err| format!("picture: {err}"));
        let (width, height) = (size(width as usize)?, size(height as usize)?);
        let pool = self
            .shm
            .create_pool(file.as_fd(), size(pixels.len())?, handle, ());
        let buffer = pool.create_buffer(0, width, height, width * 4, format, handle, ());
        pool.destroy();
        Ok(buffer)
    }
}

impl Panel {
    fn show(&self, buffer: &WlBuffer) {
        let (Ok(width), Ok(height)) = (
            i32::try_from(self.size.0),
            i32::try_from(self.size.1),
        ) else {
            return;
        };
        if width == 0 || height == 0 {
            return;
        }
        self.viewport
            .set_destination(width, height);
        self.surface.attach(Some(buffer), 0, 0);
        self.surface
            .damage_buffer(0, 0, i32::MAX, i32::MAX);
        self.surface.commit();
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, usize> for State {
    fn event(
        state: &mut Self,
        layer: &ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        index: &usize,
        _connection: &Connection,
        _handle: &QueueHandle<Self>,
    ) {
        if let zwlr_layer_surface_v1::Event::Configure { serial, width, height } = event {
            layer.ack_configure(serial);
            if let Some(panel) = state.panels.get_mut(*index) {
                panel.size = (width, height);
            }
        }
    }
}

impl Dispatch<WlCallback, usize> for State {
    fn event(
        state: &mut Self,
        _callback: &WlCallback,
        event: wl_callback::Event,
        index: &usize,
        _connection: &Connection,
        _handle: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event
            && let Some(panel) = state.panels.get_mut(*index)
        {
            panel.due = true;
        }
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _state: &mut Self,
        _registry: &WlRegistry,
        _event: wl_registry::Event,
        _data: &GlobalListContents,
        _connection: &Connection,
        _handle: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(State: WlCompositor);
delegate_noop!(State: ignore WlShm);
delegate_noop!(State: WlShmPool);
delegate_noop!(State: WlRegion);
delegate_noop!(State: ignore WlBuffer);
delegate_noop!(State: ignore WlOutput);
delegate_noop!(State: ignore WlSurface);
delegate_noop!(State: ZwlrLayerShellV1);
delegate_noop!(State: WpViewporter);
delegate_noop!(State: WpViewport);
delegate_noop!(State: WpAlphaModifierV1);
delegate_noop!(State: WpAlphaModifierSurfaceV1);

#[cfg(test)]
mod tests {
    use iced::Size;

    use super::*;

    fn picture(width: u32, height: u32, scale: f32) -> Screenshot {
        Screenshot::new(Vec::new(), Size::new(width, height), scale)
    }

    #[test]
    fn a_picture_fits_a_display_of_its_own_size() {
        let pictures = [picture(2560, 1440, 1.0), picture(2880, 1800, 1.5)];
        let size = |wanted| fitting(&pictures, wanted).map(|picture| picture.size.width);
        assert_eq!(size((2560, 1440)), Some(2560));
        assert_eq!(size((1920, 1200)), Some(2880));
        assert_eq!(size((1440, 2560)), None);
        assert_eq!(size((0, 0)), None);
    }

    #[test]
    fn the_picture_is_turned_into_the_format_of_the_buffer() {
        assert_eq!(
            bgrx(&[1, 2, 3, 255, 4, 5, 6, 255]),
            [3, 2, 1, 255, 6, 5, 4, 255]
        );
    }

    #[test]
    fn the_factor_covers_the_whole_range() {
        assert_eq!(factor(1.0), u32::MAX);
        assert_eq!(factor(0.0), 0);
        assert_eq!(factor(1.5), u32::MAX);
        assert_eq!(factor(0.5), u32::MAX / 2);
    }

    #[test]
    fn no_curtain_with_motion_off() {
        let _own = motion::isolate(motion::State { scale: 0.0, on: true });
        assert!(Curtain::hang().is_none());
    }

    #[test]
    fn an_unlock_with_no_picture_up_waits_for_nothing() {
        let (commands, received) = mpsc::channel();
        let (_end, ended) = mpsc::channel();
        let decided = Arc::new(AtomicBool::new(false));
        Curtain { commands, ended, decided: Arc::clone(&decided) }.lift();
        assert!(
            decided.load(Ordering::SeqCst),
            "a late picture must not show"
        );
        assert!(received.recv().is_err(), "nothing to lift");
        assert!(LIFTED.lock().unwrap().is_none());
    }
}
