//! The requests a layer resize sends, read back from the other end of the socket, and where a batch of input splits.
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::Mutex;

use wayland_client::protocol::wl_registry::{self, WlRegistry};

use super::*;

const SHOWN: PhysicalSize<u32> = PhysicalSize {
    width: 430,
    height: 262,
};

struct Globals;

impl Dispatch<WlRegistry, ()> for Globals {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

struct Fixture {
    unit: ExWlShellState<()>,
    connection: Connection,
    server: UnixStream,
    surface: u32,
    layer: u32,
}

impl Fixture {
    /// A layer that has drawn two frames.
    fn new() -> Self {
        let mut fixture = Self::opened();
        fixture.unit.request_refresh(RefreshRequest::NextFrame);
        assert_eq!(fixture.present(), Some(SHOWN.height));
        fixture.done();
        fixture.sent();
        fixture
    }

    /// A layer that has drawn its first frame only.
    fn opened() -> Self {
        let (client, server) = UnixStream::pair().unwrap();
        server.set_nonblocking(true).unwrap();
        let connection = Connection::from_socket(client).unwrap();
        let globals = connection.new_event_queue::<Globals>();
        let qh = connection
            .new_event_queue::<ExWlGlobalShellState<()>>()
            .handle();
        let registry = connection.display().get_registry(&globals.handle(), ());
        let compositor: WlCompositor = registry.bind(1, 6, &qh, ());
        let layer_shell: ZwlrLayerShellV1 = registry.bind(2, 4, &qh, ());
        let surface = compositor.create_surface(&qh, ());
        let layer =
            layer_shell.get_layer_surface(&surface, None, Layer::Top, String::new(), &qh, ());
        let ids = (surface.id().protocol_id(), layer.id().protocol_id());
        let unit = ExWlShellStateBuilder::new(
            id::Id::unique(),
            qh,
            connection.display(),
            surface,
            compositor,
            Shell::LayerShell(layer),
        )
        .layout(Anchor::Top, px(SHOWN.height))
        .build();
        let mut fixture = Self {
            unit,
            connection,
            server,
            surface: ids.0,
            layer: ids.1,
        };
        fixture.configure(SHOWN.height);
        assert_eq!(fixture.present(), Some(SHOWN.height));
        fixture.done();
        fixture.sent();
        fixture
    }

    fn configure(&mut self, height: u32) {
        self.unit.configure_layer(PhysicalSize { height, ..SHOWN });
    }

    /// Draws and commits like the renderer. Returns the height drawn.
    fn present(&mut self) -> Option<u32> {
        self.unit.take_present_slot()?;
        self.unit.request_next_present();
        self.unit.window.wl_surface.commit();
        Some(self.unit.physical_size().height)
    }

    /// The empty frame that goes before the first buffer of a shrink.
    fn settle(&mut self) {
        assert_eq!(self.present(), None);
        assert_eq!(self.sent(), ["frame", "commit"]);
        self.done();
    }

    fn done(&mut self) {
        self.unit.frame_done(PresentAvailableState::Available);
    }

    /// The renderer takes the slot and presents nothing.
    fn miss(&mut self) {
        assert!(self.unit.take_present_slot().is_some());
        assert!(self.unit.reset_present_slot());
    }

    /// The length of what a close sends.
    fn close(mut self) -> usize {
        self.sent();
        drop(self.unit);
        self.connection.flush().unwrap();
        let mut bytes = Vec::new();
        let _ = self.server.read_to_end(&mut bytes);
        bytes.len()
    }

    fn sent(&mut self) -> Vec<String> {
        self.connection.flush().unwrap();
        let mut bytes = Vec::new();
        let _ = self.server.read_to_end(&mut bytes);
        let mut words = bytes
            .chunks_exact(4)
            .map(|word| u32::from_ne_bytes(word.try_into().unwrap()));
        let mut sent = Vec::new();
        while let (Some(object), Some(head)) = (words.next(), words.next()) {
            let args: Vec<u32> = words.by_ref().take((head >> 16) as usize / 4 - 2).collect();
            sent.push(match (object, head & 0xffff) {
                (object, 0) if object == self.layer => format!("size {}", args[1]),
                (object, 1) if object == self.layer => continue,
                (object, 3) if object == self.layer => String::from("margin"),
                (object, 3) if object == self.surface => String::from("frame"),
                (object, 6) if object == self.surface => String::from("commit"),
                _ => continue,
            });
        }
        sent
    }
}

fn px(height: u32) -> LayerSize {
    LayerSize::px(SHOWN.width, height)
}

#[test]
fn a_surface_without_a_size_does_not_keep_the_loop_awake() {
    let mut fixture = Fixture::new();
    fixture.unit.request_refresh(RefreshRequest::NextFrame);
    assert_eq!(fixture.unit.refresh_timeout(), Some(Duration::ZERO));
    fixture.unit.physical_size = PhysicalSize {
        width: 0,
        height: 0,
    };
    assert_eq!(fixture.unit.refresh_timeout(), None);
    fixture.unit.physical_size = SHOWN;
    assert_eq!(fixture.unit.refresh_timeout(), Some(Duration::ZERO));
}

#[test]
fn a_shrink_waits_until_the_last_frame_was_presented() {
    let mut f = Fixture::new();
    f.unit.set_size(px(179));
    assert_eq!(f.present(), None);
    assert_eq!(f.sent(), ["frame", "commit"], "a frame without a buffer");
    assert_eq!(f.unit.refresh_timeout(), None, "sleeps until the callback");
    f.unit.set_size(px(95));
    assert_eq!(f.present(), None);
    f.done();
    assert!(f.sent().is_empty());
    assert_eq!(f.present(), Some(95));
    assert_eq!(f.sent(), ["frame", "commit"]);

    f.unit.set_size(px(60));
    f.done();
    assert_eq!(
        f.present(),
        None,
        "the frame at 95 may not be presented yet"
    );
}

#[test]
fn a_shrink_after_the_first_frame_waits_for_two_callbacks() {
    let mut f = Fixture::opened();
    f.unit.set_size(px(179));
    f.settle();
    f.unit.set_size(px(95));
    f.settle();
    assert_eq!(f.present(), Some(95));
    f.done();
    assert_eq!(f.sent(), ["frame", "commit", "size 95", "commit"]);

    f.unit.set_size(px(60));
    f.settle();
    assert_eq!(f.present(), Some(60), "one is enough later");
}

#[test]
fn a_smaller_buffer_goes_before_its_size() {
    let mut f = Fixture::new();
    f.unit.set_size(px(179));
    f.settle();
    assert!(f.sent().is_empty());
    assert_eq!(f.present(), Some(179));
    assert_eq!(f.sent(), ["frame", "commit"]);
    f.done();
    assert_eq!(f.sent(), ["size 179", "commit"]);

    f.configure(179);
    assert_eq!(f.present(), Some(179));
    f.done();
    assert_eq!(f.sent(), ["frame", "commit"], "sent once");
}

#[test]
fn a_smaller_size_that_moves_the_corner_comes_with_its_buffer() {
    let mut f = Fixture::new();
    f.unit.set_size(LayerSize::px(400, 179));
    f.settle();
    assert_eq!(f.present(), Some(179));
    assert_eq!(f.sent(), ["size 179", "frame", "commit"]);
    f.done();
    assert!(f.sent().is_empty());
}

#[test]
fn a_smaller_size_before_the_first_buffer_comes_with_it() {
    let mut f = Fixture::new();
    f.unit.presented = 0;
    f.unit.set_size(px(179));
    assert_eq!(f.present(), Some(179));
    assert_eq!(f.sent(), ["size 179", "frame", "commit"]);
}

#[test]
fn a_larger_size_goes_out_at_once() {
    let mut f = Fixture::new();
    f.unit.set_size(px(366));
    assert_eq!(f.sent(), ["size 366", "commit"]);
    assert_eq!(f.unit.physical_size(), SHOWN, "drawn after the configure");
    f.configure(366);
    assert_eq!(f.present(), Some(366));
}

#[test]
fn a_size_before_the_first_configure_or_with_a_new_anchor_goes_out_at_once() {
    let mut f = Fixture::new();
    f.unit.set_layout(Anchor::Bottom, px(179));
    assert_eq!(f.sent(), ["size 179", "commit"]);
    assert_eq!(f.unit.physical_size(), SHOWN);

    f.unit.configured = false;
    f.unit.set_size(px(100));
    assert_eq!(f.sent(), ["size 100", "commit"]);
}

#[test]
fn a_new_anchor_keeps_a_smaller_buffer_that_is_drawn() {
    let mut f = Fixture::new();
    f.unit.set_size(px(179));
    f.settle();
    assert_eq!(f.present(), Some(179));
    f.sent();
    f.unit.set_anchor(Anchor::Bottom);
    assert_eq!(f.sent(), ["size 179", "commit"]);
    f.done();
    assert!(f.sent().is_empty());
    // The box already fits the smaller buffer, so no configure comes.
    f.unit.request_refresh(RefreshRequest::NextFrame);
    assert_eq!(f.present(), Some(179));
}

#[test]
fn a_new_anchor_before_the_smaller_buffer_waits_for_the_configure() {
    let mut f = Fixture::new();
    f.unit.set_size(px(179));
    f.unit.set_anchor(Anchor::Bottom);
    assert_eq!(f.sent(), ["size 179", "commit"]);
    assert_eq!(f.unit.physical_size(), SHOWN);
    f.configure(179);
    assert_eq!(f.present(), Some(179));
}

#[test]
fn a_covered_surface_keeps_the_last_smaller_size() {
    let mut f = Fixture::new();
    f.unit.present_available_state = PresentAvailableState::Requested;
    f.unit.set_size(px(179));
    f.unit.set_size(px(95));
    assert_eq!(f.present(), None);
    f.unit.set_margin(Margin::default());
    assert_eq!(f.sent(), ["margin", "commit"]);

    f.done();
    assert!(f.sent().is_empty(), "the callback of an older frame");
    f.settle();
    assert_eq!(f.present(), Some(95));
    f.done();
    assert_eq!(f.sent(), ["frame", "commit", "size 95", "commit"]);
}

#[test]
fn a_missed_present_draws_a_smaller_size_again() {
    let mut f = Fixture::new();
    f.unit.set_size(px(179));
    f.settle();
    f.miss();
    let wait = f.unit.refresh_timeout().expect("a redraw is due");
    assert!(!wait.is_zero(), "a held surface misses every present");
    std::thread::sleep(wait);
    assert_eq!(f.present(), Some(179));
    f.done();
    assert_eq!(f.sent(), ["frame", "commit", "size 179", "commit"]);

    f.unit.request_refresh(RefreshRequest::NextFrame);
    f.miss();
    assert_eq!(f.unit.refresh_timeout(), None, "nothing waits");
}

#[test]
fn a_smaller_size_stops_drawing_again_after_many_missed_presents() {
    let mut f = Fixture::new();
    f.unit.set_size(px(179));
    f.settle();
    f.miss();
    for _ in 0..2 {
        std::thread::sleep(f.unit.refresh_timeout().expect("a redraw is due"));
        f.miss();
    }
    assert_eq!(f.unit.refresh_timeout(), None, "gave up");
    f.unit.request_refresh(RefreshRequest::NextFrame);
    f.miss();
    assert_eq!(f.unit.refresh_timeout(), None, "still no retry of its own");

    f.unit.request_refresh(RefreshRequest::NextFrame);
    assert_eq!(f.present(), Some(179), "the next redraw still shrinks");
    f.done();
    assert_eq!(f.sent(), ["frame", "commit", "size 179", "commit"]);

    f.unit.set_size(px(95));
    f.settle();
    f.miss();
    assert!(f.unit.refresh_timeout().is_some(), "a new size tries again");
}

#[test]
fn a_margin_after_the_smaller_buffer_takes_the_size_along() {
    let mut f = Fixture::new();
    f.unit.set_size(px(179));
    f.settle();
    assert_eq!(f.present(), Some(179));
    f.sent();
    f.unit.set_margin(Margin::default());
    let mut sent = f.sent();
    sent.sort();
    assert_eq!(sent, ["commit", "margin", "size 179"]);
    f.done();
    assert!(f.sent().is_empty(), "sent once");
}

#[test]
fn other_layer_state_takes_the_size_along_too() {
    let setters: [fn(&mut ExWlShellState<()>); 3] = [
        |unit| unit.set_layer(Layer::Overlay),
        |unit| unit.set_exclusive_zone(-1),
        |unit| unit.set_keyboard_interactivity(KeyboardInteractivity::OnDemand),
    ];
    for set in setters {
        let mut f = Fixture::new();
        f.unit.set_size(px(179));
        f.settle();
        assert_eq!(f.present(), Some(179));
        f.sent();
        set(&mut f.unit);
        assert_eq!(f.sent(), ["size 179", "commit"]);
        f.done();
        assert!(f.sent().is_empty(), "sent once");
    }
}

#[test]
fn a_size_after_the_margin_starts_from_the_size_it_took_along() {
    let mut f = Fixture::new();
    f.unit.set_size(px(179));
    f.settle();
    assert_eq!(f.present(), Some(179));
    f.unit.set_margin(Margin::default());
    f.sent();
    f.unit.set_size(px(200));
    assert_eq!(f.sent(), ["size 200", "commit"], "a grow goes out at once");
    assert_eq!(f.unit.physical_size().height, 179);
}

#[test]
fn the_old_size_comes_back_while_a_smaller_one_waits() {
    for drawn in [false, true] {
        let mut f = Fixture::new();
        f.unit.set_size(px(179));
        f.settle();
        if drawn {
            assert_eq!(f.present(), Some(179));
        } else {
            f.miss();
        }
        f.sent();
        f.unit.set_size(px(262));
        assert_eq!(f.sent(), ["size 262", "commit"]);
        f.done();
        assert!(f.sent().is_empty());
        // A configure may never come, because the compositor's size did not change.
        assert_eq!(f.present(), Some(262));
    }
}

#[test]
fn a_second_smaller_size_replaces_a_drawn_one() {
    let mut f = Fixture::new();
    f.unit.set_size(px(179));
    f.settle();
    assert_eq!(f.present(), Some(179));
    f.unit.set_size(px(95));
    f.done();
    assert_eq!(f.sent(), ["frame", "commit"]);
    f.settle();
    assert_eq!(f.present(), Some(95));
    f.done();
    assert_eq!(f.sent(), ["frame", "commit", "size 95", "commit"]);
}

#[test]
fn an_older_configure_does_not_undo_a_waiting_size() {
    let mut f = Fixture::new();
    f.unit.set_size(px(366));
    f.unit.set_size(px(179));
    f.sent();
    f.configure(366);
    f.settle();
    assert_eq!(f.present(), Some(179));
    f.done();
    assert_eq!(f.sent(), ["frame", "commit", "size 179", "commit"]);
}

#[test]
fn a_configure_of_the_old_size_does_not_undo_a_drawn_one() {
    let mut f = Fixture::new();
    f.unit.set_size(px(179));
    f.settle();
    assert_eq!(f.present(), Some(179));
    // Another layer makes the compositor arrange this one at the size it still asks for.
    f.configure(262);
    assert_eq!(f.present(), None, "the callback is out");
    f.done();
    assert_eq!(f.sent(), ["frame", "commit", "size 179", "commit"]);
    assert_eq!(f.present(), Some(179));
}

#[test]
fn a_filled_axis_shrinks_on_the_other_one() {
    let mut f = Fixture::new();
    f.unit.set_size(LayerSize::fill_width(262));
    f.sent();
    f.configure(262);
    assert_eq!(f.present(), Some(262));
    f.done();
    f.sent();
    f.unit.set_size(LayerSize::fill_width(179));
    f.settle();
    assert_eq!(f.present(), Some(179));
    assert_eq!(f.unit.physical_size().width, SHOWN.width);
    assert_eq!(f.sent(), ["frame", "commit"]);
    f.done();
    assert_eq!(f.sent(), ["size 179", "commit"]);
}

#[test]
fn a_surface_that_closes_sends_no_size() {
    for drawn in [false, true] {
        let mut f = Fixture::new();
        f.unit.set_size(px(179));
        if drawn {
            f.settle();
            assert_eq!(f.present(), Some(179));
        } else {
            assert_eq!(f.present(), None, "the callback of the empty commit is out");
        }
        assert_eq!(f.close(), 16, "only the role and the surface are destroyed");
    }
}

#[test]
fn nothing_is_drawn_while_the_empty_commit_waits() {
    let mut f = Fixture::new();
    f.unit.set_size(px(179));
    assert_eq!(f.present(), None);
    f.sent();
    f.unit.request_refresh(RefreshRequest::NextFrame);
    assert_eq!(f.present(), None);
    assert!(!f.unit.reset_present_slot(), "no present was missed");
    assert_eq!(f.unit.refresh_timeout(), None);
    f.configure(SHOWN.height);
    assert_eq!(f.present(), None);
    assert!(f.sent().is_empty());
    f.done();
    assert!(f.sent().is_empty());
    assert_eq!(f.present(), Some(179));
    f.done();
    assert_eq!(f.sent(), ["frame", "commit", "size 179", "commit"]);
}

/// A capital letter is the same event for a second window.
#[test]
fn a_batch_splits_where_iced_would_mix_its_inputs_up() {
    use crate::keyboard::{Key, KeyLocation, NativeKeyCode, PhysicalKey};
    use crate::xkb_keyboard::KeyEvent;
    use wayland_client::WEnum;
    use wayland_client::protocol::wl_pointer::ButtonState;
    use wayland_client::protocol::wl_seat::WlSeat;

    let (client, _server) = UnixStream::pair().unwrap();
    let connection = Connection::from_socket(client).unwrap();
    let globals = connection.new_event_queue::<Globals>();
    let qh = connection
        .new_event_queue::<ExWlGlobalShellState<()>>()
        .handle();
    let registry = connection.display().get_registry(&globals.handle(), ());
    let seat: WlSeat = registry.bind(1, 5, &qh, ());
    let pointer = seat.get_pointer(&qh, ());

    let at = |step: char| match step {
        'p' | 'b' => DispatchMessage::MouseButton {
            pointer: pointer.clone(),
            state: WEnum::Value(if step == 'p' {
                ButtonState::Pressed
            } else {
                ButtonState::Released
            }),
            serial: 0,
            button: 0x110,
            time: 0,
        },
        'a' => events::AxisFrame::default().into_message(),
        'e' => DispatchMessage::MouseEnter {
            pointer: pointer.clone(),
            serial: 0,
            surface_x: 0.0,
            surface_y: 0.0,
        },
        'm' => DispatchMessage::MouseMotion {
            pointer: pointer.clone(),
            time: 0,
            surface_x: 0.0,
            surface_y: 0.0,
        },
        'l' => DispatchMessage::MouseLeave(pointer.clone()),
        'd' => DispatchMessage::TouchDown {
            serial: 0,
            time: 0,
            id: 0,
            x: 0.0,
            y: 0.0,
        },
        'u' => DispatchMessage::TouchUp {
            serial: 0,
            time: 0,
            id: 0,
            x: 0.0,
            y: 0.0,
        },
        't' => DispatchMessage::TouchMotion {
            time: 0,
            id: 0,
            x: 0.0,
            y: 0.0,
        },
        'c' => DispatchMessage::TouchCancel {
            id: 0,
            x: 0.0,
            y: 0.0,
        },
        'k' => DispatchMessage::KeyboardInput {
            event: KeyEvent {
                physical_key: PhysicalKey::Unidentified(NativeKeyCode::Unidentified),
                logical_key: Key::Dead(None),
                text: None,
                location: KeyLocation::Standard,
                state: ElementState::Pressed,
                repeat: false,
                text_with_all_modifiers: None,
                key_without_modifiers: Key::Dead(None),
            },
            is_synthetic: false,
        },
        'f' => DispatchMessage::Unfocus,
        _ => unreachable!(),
    };
    let windows = [id::Id::unique(), id::Id::unique()];
    for (batch, split) in [
        ("mmbb", "mmbb"),
        ("mbmmm", "mb|mmm"),
        ("bl", "b|l"),
        ("bfm", "bf|m"),
        ("bmbm", "b|mb|m"),
        ("du", "d|u"),
        ("dudu", "d|u|d|u"),
        ("ep", "ep"),
        ("pmb", "p|mb"),
        ("ble", "b|le"),
        ("be", "b|e"),
        ("dttu", "d|ttu"),
        ("dc", "d|c"),
        ("ut", "u|t"),
        ("maa", "maa"),
        ("aamm", "aa|mm"),
        ("al", "a|l"),
        ("pam", "pa|m"),
        ("kkkk", "kkkk"),
        ("kmmk", "kmmk"),
        ("kkpb", "kk|pb"),
        ("kmpb", "km|pb"),
        ("kd", "k|d"),
        ("ka", "k|a"),
        ("pbkk", "pb|kk"),
        ("pkb", "p|k|b"),
        ("kkfFKK", "kkfF|KK"),
        ("kKk", "k|K|k"),
        ("kB", "k|B"),
        ("bB", "b|B"),
        ("bmB", "b|mB"),
        ("mlEMLem", "mlEMLem"),
        ("klEMLek", "kl|EMLek"),
        ("MMkk", "MM|kk"),
        ("kkMM", "kk|MM"),
        ("kMkM", "k|M|k|M"),
        ("mMK", "mMK"),
        ("Mmk", "Mmk"),
        ("mMk", "mM|k"),
        ("kmM", "km|M"),
        ("eMLlk", "eMLlk"),
        ("kflFEMK", "kflF|EMK"),
        ("blEM", "b|lEM"),
    ] {
        let mut split_at = events::Batch::default();
        let mut seen = String::new();
        for step in batch.chars() {
            let window = windows[usize::from(step.is_uppercase())];
            if split_at.splits(window, &at(step.to_ascii_lowercase())) {
                seen.push('|');
            }
            seen.push(step);
        }
        assert_eq!(seen, split);
    }
}

fn message(object: u32, opcode: u32, args: &[u32]) -> Vec<u8> {
    let head = [object, (8 + args.len() as u32 * 4) << 16 | opcode];
    head.iter()
        .chain(args)
        .flat_map(|word| word.to_ne_bytes())
        .collect()
}

/// The object, the opcode and the arguments of the next request.
fn request(stream: &mut UnixStream) -> std::io::Result<(u32, u32, Vec<u32>)> {
    let mut head = [0; 8];
    stream.read_exact(&mut head)?;
    let [object, size] = [0, 4].map(|at| u32::from_ne_bytes(head[at..at + 4].try_into().unwrap()));
    let mut args = vec![0; (size >> 16) as usize - 8];
    stream.read_exact(&mut args)?;
    let args = args
        .chunks_exact(4)
        .map(|word| u32::from_ne_bytes(word.try_into().unwrap()))
        .collect();
    Ok((object, size & 0xffff, args))
}

/// The ids the client gave its objects.
#[derive(Default)]
struct Objects {
    pointer: Option<u32>,
    keyboard: Option<u32>,
    surfaces: Vec<u32>,
}

/// Plays the compositor until the client has two layers, a pointer and a keyboard.
fn answer_requests(stream: &mut UnixStream) -> std::io::Result<Objects> {
    const GLOBALS: [(&str, u32); 5] = [
        ("wl_compositor", 5),
        ("wl_shm", 1),
        ("wl_seat", 5),
        ("xdg_wm_base", 2),
        ("zwlr_layer_shell_v1", 4),
    ];
    let mut bound = HashMap::new();
    let mut registry = 0;
    let mut objects = Objects::default();
    loop {
        let (object, opcode, args) = request(stream)?;
        match (object, opcode) {
            (1, 0) => stream.write_all(&message(args[0], 0, &[0]))?,
            (1, 1) => {
                registry = args[0];
                for (name, (interface, version)) in GLOBALS.iter().enumerate() {
                    let mut text = interface.as_bytes().to_vec();
                    text.resize((text.len() / 4 + 1) * 4, 0);
                    let mut event = vec![name as u32, interface.len() as u32 + 1];
                    event.extend(
                        text.chunks_exact(4)
                            .map(|word| u32::from_ne_bytes(word.try_into().unwrap())),
                    );
                    event.push(*version);
                    stream.write_all(&message(registry, 0, &event))?;
                }
            }
            (object, 0) if object == registry => {
                let id = args[args.len() - 1];
                let interface = GLOBALS[args[0] as usize].0;
                bound.insert(id, interface);
                if interface == "wl_seat" {
                    stream.write_all(&message(id, 0, &[3]))?;
                }
            }
            (object, opcode) => match (bound.get(&object), opcode) {
                (Some(&"wl_seat"), 0) => objects.pointer = Some(args[0]),
                (Some(&"wl_seat"), 1) => objects.keyboard = Some(args[0]),
                (Some(&"zwlr_layer_shell_v1"), 0) => objects.surfaces.push(args[1]),
                _ => {}
            },
        }
        if objects.pointer.is_some() && objects.keyboard.is_some() && objects.surfaces.len() == 2 {
            return Ok(objects);
        }
    }
}

/// The input events the loop hands out, and a `|` for each dispatch that follows one.
/// A key press shows as its text, with an `r` when it is a repeat.
struct Log {
    seen: String,
    /// Gets the log after each dispatch with input. The loop ends with true.
    play: Box<dyn FnMut(&str) -> bool>,
}

impl ExWlShellHandler for Log {
    type Ret = String;

    fn return_value(&self) -> Option<String> {
        Some(self.seen.clone())
    }

    fn on_window_event(&mut self, _: HaveIdEventContext<Self>, event: ExWlShellEvent) {
        match event {
            ExWlShellEvent::MouseEnter { .. } => self.seen.push('e'),
            ExWlShellEvent::MouseButton { .. } => self.seen.push('b'),
            ExWlShellEvent::MouseMotion { .. } => self.seen.push('m'),
            ExWlShellEvent::KeyboardInput { event, .. } if event.state.is_pressed() => {
                self.seen.push_str(event.text.as_deref().unwrap());
                if event.repeat {
                    self.seen.push('r');
                }
            }
            _ => {}
        }
    }

    fn on_broadcast(&mut self, _: NoIdEventContext<Self>, _: ExWlShellBroadcast) {}

    fn on_refresh(&mut self, _: RefreshEventContext<Self>) {}

    fn on_normal_dispatch(&mut self, mut context: NoIdEventContext<Self>) {
        if self.seen.is_empty() || self.seen.ends_with('|') {
            return;
        }
        if (self.play)(&self.seen) {
            context.global_state_mut().exit();
        }
        self.seen.push('|');
    }
}

const KEYMAP: &str = r#"xkb_keymap {
    xkb_keycodes { minimum = 8; maximum = 255; <1> = 10; <2> = 11; <3> = 12; <4> = 13; };
    xkb_types { type "ONE_LEVEL" { modifiers = none; level_name[1] = "Any"; }; };
    xkb_compat { };
    xkb_symbols { key <1> { [1] }; key <2> { [2] }; key <3> { [3] }; key <4> { [4] }; };
};"#;

/// A loop with two layers, a pointer and a keyboard, and the compositor's end of its socket.
fn attach() -> (ExWlEventLoop<(), Log>, UnixStream, Objects) {
    let (client, server) = UnixStream::pair().unwrap();
    // A loop that gets no input ends with the socket.
    server
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut answers = server.try_clone().unwrap();
    let compositor = std::thread::spawn(move || answer_requests(&mut answers).unwrap());
    let mut event_loop = ExWlEventLoopBuilder::new("test")
        .with_connection(WithConnection::from(
            Connection::from_socket(client).unwrap(),
        ))
        .attach::<(), Log>(Log {
            seen: String::new(),
            play: Box::new(|_| true),
        })
        .unwrap();
    let state = &mut event_loop.state;
    let mut queue = state.event_queue.take().unwrap();
    while state
        .seats
        .values()
        .all(|seat| seat.keyboard_state.is_none())
    {
        queue.blocking_dispatch(state).unwrap();
    }
    // The socket of std cannot send the keymap's file descriptor.
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(KEYMAP.as_bytes()).unwrap();
    file.write_all(&[0]).unwrap();
    for seat in state.seats.values_mut() {
        let context = &mut seat.keyboard_state.as_mut().unwrap().xkb_context;
        context.set_keymap_from_fd(file.try_clone().unwrap().into(), KEYMAP.len() + 1);
    }
    state
        .create_layershell(NewLayerShellSettings::default(), None)
        .unwrap();
    state.connection.flush().unwrap();
    let objects = compositor.join().unwrap();
    // Nothing older than a test's own events may wait in the socket.
    if let Some(guard) = queue.prepare_read() {
        let _ = guard.read();
    }
    queue.dispatch_pending(state).unwrap();
    state.event_queue = Some(queue);
    (event_loop, server, objects)
}

/// Runs the loop with `inputs` events that come in one write, as a client that was busy reads
/// them.
fn run(inputs: usize, write: impl Fn(&Objects) -> Vec<Vec<u8>>) -> String {
    let (mut event_loop, mut server, objects) = attach();
    server.write_all(&write(&objects).concat()).unwrap();
    event_loop.window_context.play =
        Box::new(move |seen| seen.chars().filter(|input| *input != '|').count() >= inputs);
    event_loop.run().unwrap().unwrap()
}

fn pointer_enters(objects: &Objects) -> Vec<u8> {
    let pointer = objects.pointer.unwrap();
    [
        message(pointer, 0, &[1, objects.surfaces[0], 0, 0]),
        message(pointer, 5, &[]),
    ]
    .concat()
}

fn button(objects: &Objects, state: u32) -> Vec<u8> {
    let pointer = objects.pointer.unwrap();
    [
        message(pointer, 3, &[2, 0, 0x110, state]),
        message(pointer, 5, &[]),
    ]
    .concat()
}

fn motion(objects: &Objects) -> Vec<u8> {
    let pointer = objects.pointer.unwrap();
    [message(pointer, 2, &[0, 256, 0]), message(pointer, 5, &[])].concat()
}

fn keyboard_enters(objects: &Objects, window: usize) -> Vec<u8> {
    message(
        objects.keyboard.unwrap(),
        1,
        &[1, objects.surfaces[window], 0],
    )
}

fn keyboard_leaves(objects: &Objects, window: usize) -> Vec<u8> {
    message(objects.keyboard.unwrap(), 2, &[1, objects.surfaces[window]])
}

fn key(objects: &Objects, digit: u32) -> Vec<u8> {
    message(objects.keyboard.unwrap(), 3, &[1, 0, digit + 1, 1])
}

fn key_release(objects: &Objects, digit: u32) -> Vec<u8> {
    message(objects.keyboard.unwrap(), 3, &[1, 0, digit + 1, 0])
}

/// The keyboard enters, and a held key repeats 50 times a second after `delay` ms.
fn repeating_keyboard(objects: &Objects, delay: u32) -> Vec<u8> {
    let repeat_info = message(objects.keyboard.unwrap(), 5, &[50, delay]);
    [repeat_info, keyboard_enters(objects, 0)].concat()
}

#[test]
fn the_loop_dispatches_a_release_before_the_motion_of_the_same_read() {
    let log = run(3, |on| vec![pointer_enters(on), button(on, 0), motion(on)]);
    assert_eq!(log, "eb|m|");
}

#[test]
fn the_loop_dispatches_keys_before_the_click_of_the_same_read() {
    let log = run(6, |on| {
        vec![
            pointer_enters(on),
            keyboard_enters(on, 0),
            key(on, 1),
            key(on, 2),
            motion(on),
            button(on, 1),
            button(on, 0),
        ]
    });
    assert_eq!(log, "e12m|bb|");
}

#[test]
fn the_loop_keeps_the_order_of_keys_for_two_windows_in_one_read() {
    let log = run(4, |on| {
        vec![
            keyboard_enters(on, 1),
            key(on, 1),
            key(on, 2),
            keyboard_leaves(on, 1),
            keyboard_enters(on, 0),
            key(on, 3),
            key(on, 4),
        ]
    });
    assert_eq!(log, "12|34|");
}

/// The greeter swallows a key that wakes the screen, but not the one after a motion.
#[test]
fn the_loop_keeps_the_order_of_a_motion_and_a_key_for_two_windows_in_one_read() {
    let log = run(3, |on| {
        vec![
            pointer_enters(on),
            keyboard_enters(on, 1),
            motion(on),
            key(on, 1),
        ]
    });
    assert_eq!(log, "em|1|");
}

#[test]
fn a_key_released_while_the_loop_was_stalled_does_not_repeat() {
    let (mut event_loop, mut server, on) = attach();
    server
        .write_all(&[repeating_keyboard(&on, 200), key(&on, 1)].concat())
        .unwrap();
    event_loop.window_context.play = Box::new(move |seen| {
        match seen {
            "1" => server.write_all(&pointer_enters(&on)).unwrap(),
            "1|e" => {
                std::thread::sleep(Duration::from_millis(300));
                let mut waiting = motion(&on).repeat(3000);
                waiting.extend([key_release(&on, 1), key(&on, 2)].concat());
                server.write_all(&waiting).unwrap();
            }
            _ => {}
        }
        seen.contains('2')
    });
    let mut log = event_loop.run().unwrap().unwrap();
    log.retain(|input| !matches!(input, 'm' | '|'));
    assert_eq!(log, "1e2");
}

#[test]
fn a_key_pressed_again_while_the_loop_was_stalled_counts_once_more() {
    let (mut event_loop, mut server, on) = attach();
    server
        .write_all(&[repeating_keyboard(&on, 200), key(&on, 1)].concat())
        .unwrap();
    event_loop.window_context.play = Box::new(move |seen| {
        match seen {
            "1" => server.write_all(&pointer_enters(&on)).unwrap(),
            "1|e" => {
                std::thread::sleep(Duration::from_millis(300));
                server
                    .write_all(&[key_release(&on, 1), key(&on, 1)].concat())
                    .unwrap();
            }
            _ => {}
        }
        seen.contains('r') || seen.len() > 12
    });
    let log = event_loop.run().unwrap().unwrap();
    assert_eq!(log, "1|e|1|1r|", "the new press waits its own delay");
}

#[test]
fn a_held_key_repeats_and_says_so_while_the_pointer_moves() {
    let (mut event_loop, mut server, on) = attach();
    server
        .write_all(
            &[
                repeating_keyboard(&on, 20),
                pointer_enters(&on),
                key(&on, 1),
            ]
            .concat(),
        )
        .unwrap();
    event_loop.window_context.play = Box::new(move |seen| {
        // Every turn of the loop finds new input in the socket.
        server.write_all(&motion(&on)).unwrap();
        seen.matches('1').count() == 4
    });
    let mut log = event_loop.run().unwrap().unwrap();
    log.retain(|input| !matches!(input, 'm' | '|'));
    assert_eq!(log, "e11r1r1r");
}

/// Closes a window while the backend is in the middle of an event, as a second thread that reads
/// the connection lets it happen.
struct CloseMeanwhile(Mutex<Option<ExWlShellState<()>>>);

impl std::task::Wake for CloseMeanwhile {
    fn wake(self: Arc<Self>) {
        self.0.lock().unwrap().take();
    }
}

#[test]
fn a_window_can_close_while_its_frame_callback_is_read() {
    let (mut event_loop, mut server, objects) = attach();
    let state = &mut event_loop.state;
    let mut queue = state.event_queue.take().unwrap();
    let mut window = state.shells.pop().unwrap();
    let id = window.id;
    window.present_available_state = PresentAvailableState::Taken;
    window.request_next_present();
    state.connection.flush().unwrap();
    let callback = loop {
        let (object, opcode, args) = request(&mut server).unwrap();
        if (object, opcode) == (objects.surfaces[1], 3) {
            break args[0];
        }
    };
    // The queue wakes its waker from inside the backend's handler, before the handler destroys
    // the callback.
    let closing = Arc::new(CloseMeanwhile(Mutex::new(Some(window))));
    let waker = std::task::Waker::from(closing.clone());
    let mut context = std::task::Context::from_waker(&waker);
    assert!(
        queue
            .poll_dispatch_pending(&mut context, state)
            .is_pending()
    );
    server
        .write_all(&[message(callback, 0, &[0]), message(1, 1, &[callback])].concat())
        .unwrap();
    queue.prepare_read().unwrap().read().unwrap();
    assert!(closing.0.lock().unwrap().is_none(), "the window closed");
    queue.dispatch_pending(state).unwrap();
    assert!(
        !state
            .messages
            .iter()
            .any(|message| matches!(message, QueuedMessage::Targeted(to, _) if *to == id))
    );
}
