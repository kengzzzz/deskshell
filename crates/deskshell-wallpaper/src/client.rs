//! The Wayland client: a background layer per output, filled from immutable `wl_shm` buffers.

use std::convert::Infallible;
use std::env;
use std::fs::File;
use std::io::{ErrorKind, Write};
use std::os::fd::AsFd;
use std::path::{Path, PathBuf};
use std::time::Instant;

use rustix::event::{PollFd, PollFlags, Timespec};
use rustix::io::Errno;
use tracing::{debug, info, warn};
use wayland_client::backend::WaylandError;
use wayland_client::globals::{BindError, GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_callback::{self, WlCallback};
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::protocol::wl_display::WlDisplay;
use wayland_client::protocol::wl_output::{self, WlOutput};
use wayland_client::protocol::wl_region::WlRegion;
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_shm::{self, WlShm};
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::protocol::wl_surface::{self, WlSurface};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_v1::{
    self, WpFractionalScaleV1,
};
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::{
    Layer, ZwlrLayerShellV1,
};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::{
    self, Anchor, KeyboardInteractivity, ZwlrLayerSurfaceV1,
};

use crate::geometry::{Size, fill_bytes};
use crate::model::{Content, Drawn, Model};
use crate::picture::{BACKGROUND, MAX_FILL, MAX_SIDE, Picture, pack_row};
use crate::sd_notify::NotifySocket;

const NAMESPACE: &str = "deskshell-wallpaper";
const MAX_UNREAD: usize = 1 << 20;
const SOLID: [u8; 4] = [BACKGROUND[2], BACKGROUND[1], BACKGROUND[0], 0xff];

struct Globals {
    compositor: WlCompositor,
    shm: WlShm,
    layer_shell: ZwlrLayerShellV1,
    viewporter: Option<WpViewporter>,
    fractional: Option<WpFractionalScaleManagerV1>,
}

impl Globals {
    fn fractional(&self) -> bool {
        self.viewporter.is_some() && self.fractional.is_some()
    }
}

/// Dropping it destroys the protocol objects, children first.
struct Surface {
    output: WlOutput,
    surface: WlSurface,
    layer: ZwlrLayerSurfaceV1,
    viewport: Option<WpViewport>,
    fractional: Option<WpFractionalScaleV1>,
}

impl Drop for Surface {
    fn drop(&mut self) {
        if let Some(fractional) = &self.fractional {
            fractional.destroy();
        }
        if let Some(viewport) = &self.viewport {
            viewport.destroy();
        }
        self.layer.destroy();
        self.surface.destroy();
        if self.output.version() >= 3 {
            self.output.release();
        }
    }
}

/// A buffer whose memory is never written again.
struct ShmBuffer {
    buffer: WlBuffer,
    size: Size,
}

impl Drop for ShmBuffer {
    fn drop(&mut self) {
        self.buffer.destroy();
    }
}

struct State {
    globals: Globals,
    display: WlDisplay,
    model: Model<Surface, ShmBuffer>,
    path: Option<PathBuf>,
    /// Sticky: a missing or bad picture leaves the solid fill until a restart.
    picture_failed: bool,
    picture_size: Option<Size>,
    solid: Option<ShmBuffer>,
    fatal: Option<String>,
}

pub fn run(path: Option<PathBuf>) -> Result<Infallible, String> {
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
        viewporter: list.bind(&handle, 1..=1, ()).ok(),
        fractional: list.bind(&handle, 1..=1, ()).ok(),
    };
    let outputs: Vec<(u32, u32)> = list.contents().with_list(|globals| {
        globals
            .iter()
            .filter(|global| global.interface == WlOutput::interface().name)
            .map(|global| (global.name, global.version))
            .collect()
    });
    match &path {
        Some(path) => info!(
            path = %path.display(),
            fractional = globals.fractional(),
            viewporter = globals.viewporter.is_some(),
            outputs = outputs.len(),
            "started"
        ),
        None => warn!("neither XDG_CONFIG_HOME nor HOME is set, so the wallpaper is a solid fill"),
    }
    let mut state = State {
        picture_failed: path.is_none(),
        path,
        display: connection.display(),
        model: Model::new(
            outputs
                .iter()
                .map(|(name, _)| *name)
                .collect(),
        ),
        globals,
        picture_size: None,
        solid: None,
        fatal: None,
    };
    for (name, version) in outputs {
        state.add_output(list.registry(), &handle, name, version);
    }
    loop {
        queue
            .dispatch_pending(&mut state)
            .map_err(|err| format!("dispatch: {err}"))?;
        if let Some(err) = state.fatal.take() {
            return Err(err);
        }
        let announced = state.model.announced.take();
        for &(name, version) in &announced {
            state.add_output(list.registry(), &handle, name, version);
        }
        if !announced.is_empty() {
            // Sends the binds before a decode in `step` can hold them back.
            let _ = connection.flush();
        }
        state.step(&handle);
        wait(&connection, &queue)?;
    }
}

fn wait(connection: &Connection, queue: &EventQueue<State>) -> Result<(), String> {
    let blocked = match connection.flush() {
        Ok(()) => false,
        Err(WaylandError::Io(err)) if err.kind() == ErrorKind::WouldBlock => true,
        Err(WaylandError::Io(err)) => {
            return Err(posted_error(connection).unwrap_or_else(|| format!("flush: {err}")));
        }
        Err(err) => return Err(format!("flush: {err}")),
    };
    let Some(guard) = queue.prepare_read() else {
        return Ok(());
    };
    let readable = {
        let fd = guard.connection_fd();
        let flags = if blocked { PollFlags::IN | PollFlags::OUT } else { PollFlags::IN };
        let mut fds = [PollFd::new(&fd, flags)];
        match rustix::event::poll(&mut fds, None) {
            Ok(_) | Err(Errno::INTR) => {}
            Err(err) => return Err(format!("poll: {err}")),
        }
        fds[0].revents() != PollFlags::OUT && !fds[0].revents().is_empty()
    };
    if !readable {
        return Ok(());
    }
    match guard.read() {
        Ok(_) => Ok(()),
        Err(WaylandError::Io(err)) if err.kind() == ErrorKind::WouldBlock => Ok(()),
        Err(err) => Err(format!("read: {err}")),
    }
}

impl State {
    fn add_output(
        &mut self,
        registry: &WlRegistry,
        handle: &QueueHandle<Self>,
        name: u32,
        version: u32,
    ) {
        let output = registry.bind::<WlOutput, _, _>(name, version.min(4), handle, name);
        let globals = &self.globals;
        let surface = globals
            .compositor
            .create_surface(handle, name);
        let region = globals
            .compositor
            .create_region(handle, ());
        surface.set_input_region(Some(&region));
        region.destroy();
        let viewport = globals
            .viewporter
            .as_ref()
            .map(|viewporter| viewporter.get_viewport(&surface, handle, ()));
        let fractional = globals
            .fractional
            .as_ref()
            .filter(|_| viewport.is_some())
            .map(|manager| manager.get_fractional_scale(&surface, handle, name));
        let layer = globals.layer_shell.get_layer_surface(
            &surface,
            Some(&output),
            Layer::Background,
            String::from(NAMESPACE),
            handle,
            name,
        );
        layer.set_anchor(Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        // No buffer before the first configure is acknowledged.
        surface.commit();
        debug!(global = name, "output surface opens");
        self.model.add(
            name,
            Surface { output, surface, layer, viewport, fractional },
        );
    }

    fn remove_output(&mut self, global: u32, why: &str) {
        if let Some(removed) = self.model.remove(global) {
            info!(name = ?removed.name, global, why, "output removed");
        }
    }

    fn step(&mut self, handle: &QueueHandle<Self>) {
        let fractional = self.globals.fractional();
        let mut picture = Loaded::NotYet;
        for index in 0..self.model.outputs.len() {
            let output = &mut self.model.outputs[index];
            let acked = match output.serial.take() {
                Some(serial) => {
                    output
                        .surface
                        .layer
                        .ack_configure(serial);
                    true
                }
                None => false,
            };
            let (Some(logical), Some(size)) = (output.logical, output.wanted(fractional)) else {
                if acked {
                    output.surface.surface.commit();
                }
                continue;
            };
            let solid_final = self.picture_failed || !fill_fits(self.picture_size, size);
            let cached = self.model.buffers.contains(size);
            if output.up_to_date(logical, size, solid_final, cached) {
                if acked {
                    output.surface.surface.commit();
                }
                continue;
            }
            let has_viewport = output.surface.viewport.is_some();
            let global = output.global;
            let content = match self.content(handle, size, has_viewport, &mut picture) {
                Ok(content) => content,
                Err(err) => {
                    warn!(%err, global, width = size.width, height = size.height, "no buffer");
                    if acked {
                        self.model.outputs[index]
                            .surface
                            .surface
                            .commit();
                    }
                    self.model.failed(index, logical, size);
                    continue;
                }
            };
            let output = &self.model.outputs[index];
            let (buffer, scale) = match content {
                Content::Sized(size) => (
                    self.model.buffers.acquire(size),
                    if fractional { 1 } else { output.buffer_scale.unwrap_or(1).max(1) },
                ),
                Content::Solid => (self.solid.as_ref(), 1),
            };
            let Some(buffer) = buffer else {
                continue;
            };
            attach(&output.surface, buffer, logical, scale);
            info!(
                global,
                logical_width = logical.width,
                logical_height = logical.height,
                width = buffer.size.width,
                height = buffer.size.height,
                scale,
                "committed"
            );
            self.model
                .drew(index, Drawn { content, logical });
        }
        if self.model.ready.start_sync() {
            self.display.sync(handle, ());
        }
    }

    fn fill_within_budget(&mut self, source: Size, size: Size) -> bool {
        self.picture_size = Some(source);
        let bytes = fill_bytes(source, size);
        if bytes > MAX_FILL {
            warn!(
                width = size.width,
                height = size.height,
                mib = bytes >> 20,
                "the fill needs too much memory, so this output gets the solid fill"
            );
        }
        bytes <= MAX_FILL
    }

    /// Makes sure a buffer for the content exists, for the caller to acquire.
    fn content(
        &mut self,
        handle: &QueueHandle<Self>,
        size: Size,
        has_viewport: bool,
        picture: &mut Loaded,
    ) -> Result<Content, String> {
        if self.model.buffers.contains(size) {
            return Ok(Content::Sized(size));
        }
        if fits(size)
            && let Some(picture) = picture.get(self.path.as_deref(), &mut self.picture_failed)
            && self.fill_within_budget(picture.size(), size)
        {
            let start = Instant::now();
            let rgb = picture.render(size);
            let row_bytes = size.width as usize * 3;
            let buffer = shm_buffer(&self.globals.shm, handle, size, |y, row| {
                pack_row(
                    &rgb.as_raw()[y * row_bytes..(y + 1) * row_bytes],
                    row,
                );
            })?;
            info!(
                width = size.width,
                height = size.height,
                ms = start.elapsed().as_millis() as u64,
                "picture buffer filled"
            );
            self.model.buffers.insert(size, buffer);
            return Ok(Content::Sized(size));
        }
        if has_viewport {
            if self.solid.is_none() {
                self.solid = Some(shm_buffer(
                    &self.globals.shm,
                    handle,
                    Size::new(1, 1),
                    solid_row,
                )?);
            }
            return Ok(Content::Solid);
        }
        let buffer = shm_buffer(&self.globals.shm, handle, size, solid_row)?;
        self.model.buffers.insert(size, buffer);
        Ok(Content::Sized(size))
    }
}

enum Loaded {
    NotYet,
    Ready(Picture),
    Failed,
}

impl Loaded {
    fn get(&mut self, path: Option<&Path>, failed: &mut bool) -> Option<&Picture> {
        if matches!(self, Self::NotYet) {
            *self = match path.filter(|_| !*failed) {
                None => Self::Failed,
                Some(path) => {
                    let start = Instant::now();
                    match Picture::load(path) {
                        Ok(picture) => {
                            let size = picture.size();
                            info!(
                                width = size.width,
                                height = size.height,
                                ms = start.elapsed().as_millis() as u64,
                                "picture decoded"
                            );
                            Self::Ready(picture)
                        }
                        Err(err) => {
                            warn!(path = %path.display(), %err, "no picture, so the wallpaper is a solid fill");
                            *failed = true;
                            Self::Failed
                        }
                    }
                }
            };
        }
        match self {
            Self::Ready(picture) => Some(picture),
            Self::NotYet | Self::Failed => None,
        }
    }
}

fn fits(size: Size) -> bool {
    size.width <= MAX_SIDE && size.height <= MAX_SIDE
}

/// Before the first decode the picture's size is unknown, so the fill is tried.
fn fill_fits(picture: Option<Size>, size: Size) -> bool {
    fits(size) && picture.is_none_or(|source| fill_bytes(source, size) <= MAX_FILL)
}

fn solid_row(_y: usize, row: &mut [u8]) {
    for pixel in row.as_chunks_mut::<4>().0 {
        *pixel = SOLID;
    }
}

fn int(value: u32) -> i32 {
    i32::try_from(value).unwrap_or(i32::MAX)
}

fn attach(surface: &Surface, buffer: &ShmBuffer, logical: Size, scale: u32) {
    surface
        .surface
        .attach(Some(&buffer.buffer), 0, 0);
    surface.surface.damage_buffer(
        0,
        0,
        int(buffer.size.width),
        int(buffer.size.height),
    );
    surface
        .surface
        .set_buffer_scale(int(scale));
    if let Some(viewport) = &surface.viewport {
        viewport.set_destination(int(logical.width), int(logical.height));
    }
    surface.surface.commit();
}

/// The pool and the fd are closed before it returns, so nothing can change the pixels.
fn shm_buffer(
    shm: &WlShm,
    handle: &QueueHandle<State>,
    size: Size,
    mut fill: impl FnMut(usize, &mut [u8]),
) -> Result<ShmBuffer, String> {
    let stride = u64::from(size.width) * 4;
    let len = stride * u64::from(size.height);
    let (Ok(stride), Ok(len)) = (i32::try_from(stride), i32::try_from(len)) else {
        return Err(format!(
            "{}x{} is too large for a pool",
            size.width, size.height
        ));
    };
    let fd = rustix::fs::memfd_create(NAMESPACE, rustix::fs::MemfdFlags::CLOEXEC)
        .map_err(|err| format!("memfd: {err}"))?;
    let mut file = File::from(fd);
    let mut row = vec![0; stride as usize];
    for y in 0..size.height as usize {
        fill(y, &mut row);
        file.write_all(&row)
            .map_err(|err| format!("memfd: {err}"))?;
    }
    let pool = shm.create_pool(file.as_fd(), len, handle, ());
    let buffer = pool.create_buffer(
        0,
        int(size.width),
        int(size.height),
        stride,
        wl_shm::Format::Xrgb8888,
        handle,
        (),
    );
    pool.destroy();
    Ok(ShmBuffer { buffer, size })
}

fn notify_ready() -> Result<(), String> {
    let Some(address) = env::var_os("NOTIFY_SOCKET").filter(|address| !address.is_empty()) else {
        info!("every output is drawn");
        return Ok(());
    };
    NotifySocket::open(&address)
        .and_then(|socket| socket.send(b"READY=1"))
        .map_err(|err| format!("cannot send READY=1: {err}"))?;
    info!("every output is drawn, READY=1 sent");
    Ok(())
}

/// wayland-backend reads nothing after a failed flush, so this reads the socket itself for the
/// `wl_display.error` that the compositor sends last before it closes the connection.
fn posted_error(connection: &Connection) -> Option<String> {
    let backend = connection.backend();
    let fd = backend.poll_fd();
    let mut bytes = Vec::new();
    let mut chunk = [0; 4096];
    while bytes.len() < MAX_UNREAD {
        let mut fds = [PollFd::new(&fd, PollFlags::IN)];
        let now = Timespec { tv_sec: 0, tv_nsec: 0 };
        match rustix::event::poll(&mut fds, Some(&now)) {
            Ok(ready) if ready > 0 => {}
            _ => break,
        }
        let room = chunk
            .len()
            .min(MAX_UNREAD - bytes.len());
        match rustix::io::read(fd, &mut chunk[..room]) {
            Ok(read) if read > 0 => bytes.extend_from_slice(&chunk[..read]),
            _ => break,
        }
    }
    display_error(&bytes)
}

/// Finds a `wl_display.error` event that ends `bytes` exactly. The search starts from the end,
/// since the first bytes may be the rest of a message the backend has already read in part.
fn display_error(bytes: &[u8]) -> Option<String> {
    let word = |at: usize| -> Option<u32> {
        Some(u32::from_ne_bytes(
            bytes.get(at..at + 4)?.try_into().ok()?,
        ))
    };
    let lowest = bytes
        .len()
        .saturating_sub(usize::from(u16::MAX));
    (lowest..bytes.len().saturating_sub(19))
        .rev()
        .find_map(|start| {
            let size = bytes.len() - start;
            let length = word(start + 16)? as usize;
            if length == 0 || length > size - 20 {
                return None;
            }
            let text = &bytes[start + 20..start + 20 + length];
            let fits = word(start)? == 1
                && word(start + 4)? == (size as u32) << 16
                && 20 + length.next_multiple_of(4) == size
                && text.last() == Some(&0);
            fits.then(|| {
                format!(
                    "protocol error {} on object {}: {:?}",
                    word(start + 12).unwrap_or_default(),
                    word(start + 8).unwrap_or_default(),
                    String::from_utf8_lossy(&text[..length - 1])
                )
            })
        })
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        state: &mut Self,
        _registry: &WlRegistry,
        event: wl_registry::Event,
        _data: &GlobalListContents,
        _connection: &Connection,
        _handle: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global { name, interface, version } => {
                if interface == WlOutput::interface().name {
                    state
                        .model
                        .announced
                        .global(name, version);
                }
            }
            wl_registry::Event::GlobalRemove { name } => {
                state.model.announced.removed(name);
                state.remove_output(name, "global_remove");
            }
            _ => {}
        }
    }
}

impl Dispatch<WlOutput, u32> for State {
    fn event(
        state: &mut Self,
        _proxy: &WlOutput,
        event: wl_output::Event,
        global: &u32,
        _connection: &Connection,
        _handle: &QueueHandle<Self>,
    ) {
        let Some(output) = state.model.output_mut(*global) else {
            return;
        };
        match event {
            wl_output::Event::Mode { flags, width, height, .. } => {
                if let WEnum::Value(flags) = flags
                    && flags.contains(wl_output::Mode::Current)
                {
                    output.pending_mode.width = width;
                    output.pending_mode.height = height;
                }
            }
            wl_output::Event::Scale { factor } => output.pending_mode.scale = factor,
            wl_output::Event::Geometry { transform, .. } => {
                output.pending_mode.transform = transform.into();
            }
            wl_output::Event::Name { name } => output.name = Some(name),
            wl_output::Event::Done => {
                if output.mode.is_none() {
                    info!(name = ?output.name, global = *global, "output added");
                }
                output.mode_done();
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, u32> for State {
    fn event(
        state: &mut Self,
        _layer: &ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        global: &u32,
        _connection: &Connection,
        _handle: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_layer_surface_v1::Event::Configure { serial, width, height } => {
                let Some(output) = state.model.output_mut(*global) else {
                    return;
                };
                debug!(global = *global, width, height, "configure");
                if width > 0 && height > 0 {
                    output.serial = Some(serial);
                    output.logical = Some(Size::new(width, height));
                }
            }
            zwlr_layer_surface_v1::Event::Closed => state.remove_output(*global, "closed"),
            _ => {}
        }
    }
}

impl Dispatch<WlSurface, u32> for State {
    fn event(
        state: &mut Self,
        _surface: &WlSurface,
        event: wl_surface::Event,
        global: &u32,
        _connection: &Connection,
        _handle: &QueueHandle<Self>,
    ) {
        if let wl_surface::Event::PreferredBufferScale { factor } = event
            && let Some(output) = state.model.output_mut(*global)
        {
            debug!(global = *global, factor, "preferred buffer scale");
            output.buffer_scale = Some(u32::try_from(factor.max(1)).unwrap_or(1));
        }
    }
}

impl Dispatch<WpFractionalScaleV1, u32> for State {
    fn event(
        state: &mut Self,
        _fractional: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        global: &u32,
        _connection: &Connection,
        _handle: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event
            && let Some(output) = state.model.output_mut(*global)
        {
            debug!(
                global = *global,
                scale, "preferred fractional scale"
            );
            output.fractional_scale = Some(scale.max(1));
        }
    }
}

impl Dispatch<WlCallback, ()> for State {
    fn event(
        state: &mut Self,
        _callback: &WlCallback,
        event: wl_callback::Event,
        _data: &(),
        _connection: &Connection,
        _handle: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event
            && state.model.ready.synced()
            && let Err(err) = notify_ready()
        {
            state.fatal = Some(err);
        }
    }
}

delegate_noop!(State: WlCompositor);
delegate_noop!(State: WlRegion);
delegate_noop!(State: ignore WlShm);
delegate_noop!(State: WlShmPool);
delegate_noop!(State: ignore WlBuffer);
delegate_noop!(State: ZwlrLayerShellV1);
delegate_noop!(State: WpViewporter);
delegate_noop!(State: WpViewport);
delegate_noop!(State: WpFractionalScaleManagerV1);

#[cfg(test)]
mod tests {
    use super::*;

    fn message(sender: u32, opcode: u16, args: &[u8]) -> Vec<u8> {
        let size = 8 + args.len() as u32;
        let mut bytes = sender.to_ne_bytes().to_vec();
        bytes.extend_from_slice(&((size << 16) | u32::from(opcode)).to_ne_bytes());
        bytes.extend_from_slice(args);
        bytes
    }

    fn error(object: u32, code: u32, text: &str) -> Vec<u8> {
        let mut args = object.to_ne_bytes().to_vec();
        args.extend_from_slice(&code.to_ne_bytes());
        args.extend_from_slice(&(text.len() as u32 + 1).to_ne_bytes());
        args.extend_from_slice(text.as_bytes());
        args.resize(args.len() + 4 - text.len() % 4, 0);
        message(1, 0, &args)
    }

    #[test]
    fn a_fill_over_the_budget_gets_the_solid_fill() {
        let big = Size::new(8192, 8192);
        assert!(
            fill_fits(None, big),
            "tried before the first decode"
        );
        assert!(
            !fill_fits(Some(Size::new(6000, 6000)), big),
            "1045 MiB is over 768 MiB"
        );
        assert!(fill_fits(
            Some(Size::new(4334, 2438)),
            Size::new(3440, 1440)
        ));
        assert!(fill_fits(
            Some(Size::new(8000, 5000)),
            Size::new(3840, 2160)
        ));
        assert!(
            !fill_fits(None, Size::new(MAX_SIDE + 1, 1)),
            "over the side limit"
        );
    }

    #[test]
    fn the_posted_error_is_found_at_the_end_of_the_socket() {
        let posted = error(17, 2, "wl_surface@17: error 2: invalid buffer");
        let configure = message(9, 0, &[0; 12]);
        let expected = Some(String::from(
            "protocol error 2 on object 17: \"wl_surface@17: error 2: invalid buffer\"",
        ));
        assert_eq!(display_error(&posted), expected);
        assert_eq!(
            display_error(&[configure.as_slice(), &posted].concat()),
            expected,
            "after another event"
        );
        assert_eq!(
            display_error(&[&configure[5..], posted.as_slice()].concat()),
            expected,
            "after the rest of a message the backend read in part"
        );
        assert_eq!(
            display_error(&error(3, 1, "abc")),
            Some(String::from(
                "protocol error 1 on object 3: \"abc\""
            )),
            "a text that fills its last word"
        );
        assert_eq!(
            display_error(&error(3, 1, "red \x1b[31m\n")),
            Some(String::from(
                "protocol error 1 on object 3: \"red \\u{1b}[31m\\n\""
            )),
            "control bytes are escaped"
        );
        let mut huge = error(3, 1, "abc");
        huge[16..20].copy_from_slice(&u32::MAX.to_ne_bytes());
        assert_eq!(
            display_error(&huge),
            None,
            "a length past the end"
        );

        assert_eq!(display_error(&[]), None);
        assert_eq!(display_error(&configure), None, "no error");
        assert_eq!(
            display_error(&[posted.as_slice(), &configure].concat()),
            None,
            "the error is the last thing the compositor sends"
        );
        assert_eq!(
            display_error(&posted[..posted.len() - 4]),
            None,
            "a cut error"
        );
        let mut other = posted;
        other[..4].copy_from_slice(&2u32.to_ne_bytes());
        assert_eq!(display_error(&other), None, "not from wl_display");
    }
}
