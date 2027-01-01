//! Offscreen renders of the Hub with made-up service states, plus clicks through its view.

mod hub_common;
#[path = "common/one_test.rs"]
mod one_test;

use std::assert_matches;
use std::borrow::Cow;
use std::env;
use std::fs;
use std::path::Path;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use deskshell::notification::Message as EntryMessage;
use deskshell::panel::hub::{
    CONTENT, ConnectionsMessage, ControlsMessage, Hub, Inputs, Message, NotificationsMessage,
    Secret, Sources, Tab,
};
use deskshell::panel::{Effect, Env};
use deskshell_net::{BtState, ConnState};
use deskshell_system::Isolation;
use deskshell_ui::{Theme, fonts};
use iced::advanced::graphics::text::font_system;
use iced::advanced::renderer::Headless;
use iced::widget::container;
use iced::{Background, Element, Length, Padding, Point, Rectangle, Settings, Size, Vector};
use iced_test::Simulator;
use iced_test::futures::futures::executor::block_on;
use iced_test::runtime::user_interface::{self, UserInterface};
use iced_test::selector::Candidate;

const MARGIN: f32 = 20.0;

fn main() -> ExitCode {
    // SAFETY: this test has no harness, so no other thread exists yet.
    unsafe {
        for key in ["WAYLAND_DISPLAY", "WAYLAND_SOCKET", "DISPLAY"] {
            env::remove_var(key);
        }
        env::set_var("ICED_TEST_BACKEND", "tiny-skia");
    }
    one_test::run(renders)
}

fn renders() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("offscreen/hub");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    {
        let mut system = font_system().write().unwrap();
        for font in fonts::all() {
            system.load_font(Cow::Borrowed(font));
        }
    }
    let theme = Theme::default();
    let panel_sources = deskshell::panel::Sources::default();
    let env = panel_sources.env(&theme);
    let now = hub_common::now();
    let icon = dir.join("app-icon.png");
    image::RgbaImage::from_fn(80, 80, |x, y| {
        let inside = (x as i32 - 40).pow(2) + (y as i32 - 40).pow(2) < 34 * 34;
        if inside { image::Rgba([0x6e, 0xc8, 0x8a, 255]) } else { image::Rgba([0, 0, 0, 0]) }
    })
    .save(&icon)
    .unwrap();
    let mut full = hub_common::full();
    let mut mail = (*full.notify.history[3]).clone();
    mail.app_icon = icon.to_string_lossy().into_owned();
    full.notify.history[3] = Arc::new(mail);

    let mut hub = Hub::default();
    open(&mut hub, &env, full.inputs());
    render(
        &dir,
        "full",
        &hub,
        &env,
        full.inputs(),
        surface().width,
    );
    roomy(&dir, &panel_sources, &hub, full.inputs());
    connection_rows_stay_put(&env, &full);
    address_tips(&dir, &hub, &env, full.inputs());
    let messages = clicks(&hub, &env, full.inputs(), "Like");
    assert!(
        messages.iter().any(|message| matches!(
            message,
            Message::Notifications(NotificationsMessage::Entry(
                _,
                EntryMessage::Action(1)
            ))
        )),
        "{messages:?}"
    );
    assert!(
        !messages.iter().any(|message| matches!(
            message,
            Message::Notifications(NotificationsMessage::ToggleGroup(_))
        )),
        "an action on a stacked card does not toggle the group: {messages:?}"
    );
    let forget = text_bounds(&hub, &env, full.inputs(), "close").center();
    let messages = clicks_at(&hub, &env, full.inputs(), forget);
    assert_matches!(
        messages.as_slice(),
        [Message::Connections(ConnectionsMessage::ForgetNetwork { interface, ssid })]
            if interface == "wlan0" && ssid == "Studio"
    );
    let messages = clicks_at(
        &hub,
        &env,
        full.inputs(),
        forget - Vector::new(150.0, 0.0),
    );
    assert!(
        messages.iter().any(|message| matches!(
            message,
            Message::Connections(ConnectionsMessage::Network { interface, ssid })
                if interface == "wlan0" && ssid == "Studio"
        )),
        "{messages:?}"
    );
    cancel_buttons(&dir, &env, &full);
    aur_only(&dir, &env, &full);
    let messages = clicks(&hub, &env, full.inputs(), "Fullscreen");
    assert_matches!(
        messages.as_slice(),
        [Message::Controls(ControlsMessage::Vrr)],
        "{messages:?}"
    );
    assert_eq!(
        hub.notifications().label("20-2"),
        Some("3h"),
        "the badge image hides the app name"
    );

    let mut empty = Hub::default();
    open(&mut empty, &env, Inputs::idle());
    render(
        &dir,
        "empty",
        &empty,
        &env,
        Inputs::idle(),
        surface().width,
    );

    let mut effects = Vec::new();
    let mut send = |hub: &mut Hub, inputs: Inputs<'_>, message: Message| {
        let _ = hub.update(message, &env, inputs, &mut effects);
    };
    send(
        &mut hub,
        full.inputs(),
        Message::Connections(ConnectionsMessage::Network {
            interface: "wlan0".into(),
            ssid: "Library".into(),
        }),
    );
    send(
        &mut hub,
        full.inputs(),
        Message::Connections(ConnectionsMessage::Password(Secret::new(
            "letmein",
        ))),
    );
    assert_eq!(hub.pending_network(), Some(("wlan0", "Library")));
    render(
        &dir,
        "password",
        &hub,
        &env,
        full.inputs(),
        surface().width,
    );

    send(
        &mut hub,
        full.inputs(),
        Message::Connections(ConnectionsMessage::Tab(Tab::Bluetooth)),
    );
    render(
        &dir,
        "bluetooth",
        &hub,
        &env,
        full.inputs(),
        surface().width,
    );
    let mut refused = full.clone();
    refused.net.bluetooth.error = Some(deskshell_net::BtError {
        path: "/org/bluez/hci0/dev_2".into(),
        call: deskshell_net::BtCall::Connect,
        message: "br-connection-page-timeout".into(),
    });
    let _ = hub.refresh(
        &theme,
        &panel_sources.apps,
        refused.inputs(),
        &now,
    );
    render(
        &dir,
        "bluetooth-error",
        &hub,
        &env,
        refused.inputs(),
        surface().width,
    );
    let _ = hub.refresh(&theme, &panel_sources.apps, full.inputs(), &now);
    let messages = clicks(&hub, &env, full.inputs(), "close");
    assert!(
        messages.iter().any(|message| matches!(
            message,
            Message::Connections(ConnectionsMessage::Forget(path)) if path.ends_with("dev_2")
        )),
        "{messages:?}"
    );
    assert!(
        !messages.iter().any(|message| matches!(
            message,
            Message::Connections(ConnectionsMessage::Device(_))
        )),
        "the forget icon does not click its row: {messages:?}"
    );
    send(
        &mut hub,
        full.inputs(),
        Message::Connections(ConnectionsMessage::Tab(Tab::Audio)),
    );
    render(
        &dir,
        "audio",
        &hub,
        &env,
        full.inputs(),
        surface().width,
    );

    let mut devices: Sources = full.clone();
    devices.system.peripherals = hub_common::peripherals();
    send(
        &mut hub,
        devices.inputs(),
        Message::Connections(ConnectionsMessage::Tab(Tab::Bluetooth)),
    );
    render(
        &dir,
        "devices-bluetooth",
        &hub,
        &env,
        devices.inputs(),
        surface().width,
    );
    send(
        &mut hub,
        devices.inputs(),
        Message::Connections(ConnectionsMessage::Tab(Tab::Devices)),
    );
    render(
        &dir,
        "devices",
        &hub,
        &env,
        devices.inputs(),
        surface().width,
    );
    let mut ups = devices.clone();
    ups.system.ups = Some(hub_common::ups(false));
    let _ = hub.refresh(&theme, &panel_sources.apps, ups.inputs(), &now);
    render(
        &dir,
        "devices-ups",
        &hub,
        &env,
        ups.inputs(),
        surface().width,
    );
    let mut fault = devices.clone();
    if let deskshell_system::Ups::Ready(mut status) = hub_common::ups(false) {
        status.failed = true;
        fault.system.ups = Some(deskshell_system::Ups::Ready(status));
    }
    let _ = hub.refresh(&theme, &panel_sources.apps, fault.inputs(), &now);
    render(
        &dir,
        "devices-ups-fault",
        &hub,
        &env,
        fault.inputs(),
        surface().width,
    );
    let mut battery = full.clone();
    battery.system.ups = Some(hub_common::ups(true));
    let _ = hub.refresh(
        &theme,
        &panel_sources.apps,
        battery.inputs(),
        &now,
    );
    assert_eq!(
        hub.tab(),
        Tab::Devices,
        "a UPS alone keeps the tab"
    );
    render(
        &dir,
        "devices-ups-battery",
        &hub,
        &env,
        battery.inputs(),
        surface().width,
    );
    let _ = hub.refresh(&theme, &panel_sources.apps, full.inputs(), &now);
    assert_eq!(hub.tab(), Tab::Network, "the fallback is kept");
    render(
        &dir,
        "devices-gone",
        &hub,
        &env,
        full.inputs(),
        surface().width,
    );
    send(
        &mut hub,
        full.inputs(),
        Message::Connections(ConnectionsMessage::Tab(Tab::Audio)),
    );

    let mut muted: Sources = full.clone();
    if let Some(sink) = &mut muted.audio.sink {
        sink.muted = true;
    }
    muted.system.cpu_power.mode = None;
    muted.system.updates.total = 0;
    muted.system.updates.error = Some(String::from("no server of core answered"));
    muted.system.display.brightness = None;
    muted.hdr = true;
    muted.notify.dnd = true;
    let _ = hub.sync(&env, muted.inputs(), &now);
    let chat = hub
        .notifications()
        .group_key("Chat")
        .unwrap();
    send(
        &mut hub,
        muted.inputs(),
        Message::Notifications(NotificationsMessage::ToggleGroup(chat)),
    );
    let photo = hub
        .notifications()
        .entry_key("50-5")
        .unwrap();
    send(
        &mut hub,
        muted.inputs(),
        Message::Notifications(NotificationsMessage::Entry(
            photo,
            deskshell::notification::Message::ToggleExpand,
        )),
    );
    send(
        &mut hub,
        muted.inputs(),
        Message::Connections(ConnectionsMessage::Tab(Tab::Network)),
    );
    render(
        &dir,
        "expanded",
        &hub,
        &env,
        muted.inputs(),
        surface().width,
    );

    let mut tight = full.clone();
    if let (Some(sink), Some(source)) = (&mut tight.audio.sink, &mut tight.audio.source) {
        sink.volume = 0.95;
        source.volume = 0.1;
    }
    if let Some(brightness) = &mut tight.system.display.brightness {
        brightness.value = 50;
    }
    let mut narrow = Hub::default();
    open(&mut narrow, &env, tight.inputs());
    render(
        &dir,
        "narrow",
        &narrow,
        &env,
        tight.inputs(),
        1240.0,
    );
    assert!(
        effects
            .iter()
            .all(|effect| !matches!(effect, Effect::Close)),
        "{effects:?}"
    );
    let mut boost = full.clone();
    boost.system.cpu_power.mode = Some(deskshell_system::PowerMode::Performance);
    boost.system.cpu_power.boosted = true;
    let mut boosted = Hub::default();
    open(&mut boosted, &env, boost.inputs());
    render(
        &dir,
        "boost",
        &boosted,
        &env,
        boost.inputs(),
        surface().width,
    );
    for (name, isolation) in [
        ("isolation-off", Isolation::Off),
        ("isolation-on", Isolation::On),
        ("isolation-failed", Isolation::Failed),
    ] {
        boost.system.isolation = Some(isolation);
        assert_matches!(
            clicks(&boosted, &env, boost.inputs(), "Isolation").as_slice(),
            [Message::Controls(ControlsMessage::Isolation)],
            "{name}"
        );
        render(
            &dir,
            name,
            &boosted,
            &env,
            boost.inputs(),
            surface().width,
        );
    }
    boost.system.isolation = None;
    assert!(
        Simulator::with_size(
            settings(),
            surface(),
            boosted.view(&env, boost.inputs())
        )
        .find("Isolation")
        .is_err(),
        "no button without two caches"
    );
    slide(&dir, &env, &full);
    println!("offscreen renders in {}", dir.display());
}

/// Frames go through `UserInterface` with their own times, because the Simulator's
/// snapshot draws at the wall clock.
fn slide(dir: &Path, env: &Env<'_>, sources: &Sources) {
    let mut renderer = block_on(iced::Renderer::new(
        fonts::PLEX,
        iced::Pixels(16.0),
        Some("tiny-skia"),
    ))
    .expect("a tiny-skia renderer");
    let mut hub = Hub::default();
    open(&mut hub, env, sources.inputs());
    let mut quieter = sources.clone();
    if let Some(sink) = &mut quieter.audio.sink {
        sink.volume = 0.2;
    }
    let size = surface().expand(Size::new(2.0 * MARGIN, 2.0 * MARGIN));
    let start = Instant::now();
    let change = start + Duration::from_millis(500);
    let frames = [
        (sources, start, None),
        (&quieter, change, Some("slide-0ms")),
        (
            &quieter,
            change + Duration::from_millis(33),
            Some("slide-33ms"),
        ),
        (
            &quieter,
            change + Duration::from_millis(100),
            Some("slide-end"),
        ),
    ];
    let mut cache = user_interface::Cache::new();
    let mut redraws = Vec::new();
    for (sources, now, name) in frames {
        let view = on_wallpaper(
            hub.view(env, sources.inputs())
                .map(|_| ()),
            surface(),
        );
        let mut ui = UserInterface::build(view, size, cache, &mut renderer);
        let (state, _) = ui.update(
            &[iced::Event::Window(iced::window::Event::RedrawRequested(now))],
            iced::mouse::Cursor::Unavailable,
            &mut renderer,
            &mut iced::advanced::clipboard::Null,
            &mut Vec::new(),
        );
        if let user_interface::State::Updated { redraw_request, .. } = state {
            redraws.push(redraw_request);
        }
        if let Some(name) = name {
            ui.draw(
                &mut renderer,
                &iced::Theme::Dark,
                &iced::advanced::renderer::Style { text_color: iced::Color::WHITE },
                iced::mouse::Cursor::Unavailable,
            );
            let scale = 2.0;
            let (width, height) = (
                (size.width * scale) as u32,
                (size.height * scale) as u32,
            );
            let rgba = renderer.screenshot(
                Size::new(width, height),
                scale,
                iced::Color::BLACK,
            );
            let image = image::RgbaImage::from_raw(width, height, rgba).expect("a full frame");
            image
                .save(dir.join(format!("{name}.png")))
                .expect("write PNG");
            let (x, y) = ((500.0 * scale) as u32, (350.0 * scale) as u32);
            image::imageops::crop_imm(&image, x, y, 700 * 2, 180 * 2)
                .to_image()
                .save(dir.join(format!("{name}-sliders.png")))
                .expect("write a crop");
        }
        cache = ui.into_cache();
    }
    use iced::window::RedrawRequest::{NextFrame, Wait};
    assert_eq!(redraws, [Wait, NextFrame, NextFrame, Wait]);
    let pixels = |name: &str| {
        image::open(dir.join(format!("{name}.png")))
            .expect("read PNG")
            .into_rgba8()
    };
    assert!(pixels("slide-0ms") != pixels("slide-33ms"));
    assert!(pixels("slide-33ms") != pixels("slide-end"));
}

fn surface() -> Size {
    Theme::default().frame_size(CONTENT)
}

fn roomy(dir: &Path, panel_sources: &deskshell::panel::Sources, hub: &Hub, inputs: Inputs<'_>) {
    let tight = Theme::default();
    let mut theme = Theme::default();
    theme.sizes.panel_padding = 24.0;
    let env = panel_sources.env(&theme);
    let mut roomy = Hub::default();
    open(&mut roomy, &env, inputs);
    let size = theme.frame_size(CONTENT);
    let shift = theme.sizes.panel_padding - tight.sizes.panel_padding;
    assert_eq!(
        size,
        surface().expand(Size::new(2.0 * shift, 2.0 * shift))
    );
    let expected = text_bounds(hub, &panel_sources.env(&tight), inputs, "Install");
    assert_eq!(
        text_bounds(&roomy, &env, inputs, "Install"),
        Rectangle { x: expected.x + shift, y: expected.y + shift, ..expected },
        "a roomier padding grows the surface, so the content keeps its layout"
    );
    render(dir, "roomy", &roomy, &env, inputs, size.width);
}

/// With only AUR updates pending, the review takes the place of the install.
fn aur_only(dir: &Path, env: &Env<'_>, full: &Sources) {
    let mut sources = full.clone();
    let updates = &mut sources.system.updates;
    (updates.total, updates.official, updates.aur) = (3, 0, 3);
    let mut hub = Hub::default();
    open(&mut hub, env, sources.inputs());
    render(
        dir,
        "aur-only",
        &hub,
        env,
        sources.inputs(),
        env.theme.frame_size(CONTENT).width,
    );
}

/// A connecting row has a button that stops it.
fn cancel_buttons(dir: &Path, env: &Env<'_>, full: &Sources) {
    let mut joining = full.clone();
    let networks = &mut joining.net.network.wifi[0].networks;
    for network in networks.iter_mut() {
        network.connected = false;
        network.state = match network.ssid.as_str() {
            "Studio" => ConnState::Connecting,
            _ => ConnState::Disconnected,
        };
    }
    joining.net.network.wifi[0].addresses = None;
    joining.net.bluetooth.devices[1].state = BtState::Connecting;
    let mut hub = Hub::default();
    open(&mut hub, env, joining.inputs());
    render(
        dir,
        "connecting",
        &hub,
        env,
        joining.inputs(),
        surface().width,
    );
    assert_matches!(
        clicks(&hub, env, joining.inputs(), "Cancel").as_slice(),
        [Message::Connections(ConnectionsMessage::Disconnect(interface))] if interface == "wlan0"
    );
    let _ = hub.update(
        Message::Connections(ConnectionsMessage::Tab(Tab::Bluetooth)),
        env,
        joining.inputs(),
        &mut Vec::new(),
    );
    render(
        dir,
        "bluetooth-connecting",
        &hub,
        env,
        joining.inputs(),
        surface().width,
    );
    assert_matches!(
        clicks(&hub, env, joining.inputs(), "Cancel").as_slice(),
        [Message::Connections(ConnectionsMessage::DisconnectDevice(path))]
            if *path == joining.net.bluetooth.devices[1].path
    );
}

/// Copying, connecting, disconnecting and forgetting change what a row shows and never where the
/// rows and their names are.
fn connection_rows_stay_put(env: &Env<'_>, full: &Sources) {
    let places = |hub: &Hub, sources: &Sources| boxes(hub, env, sources.inputs());
    let words = |hub: &Hub, sources: &Sources| texts(hub, env, sources.inputs());
    let mut hub = Hub::default();
    open(&mut hub, env, full.inputs());
    let sync = |hub: &mut Hub, sources: &Sources| {
        let _ = hub.sync(env, sources.inputs(), &hub_common::now());
    };

    let rest = places(&hub, full);
    let said = words(&hub, full);
    for interface in ["eth0", "wlan0"] {
        let copy = ConnectionsMessage::CopyIp(interface.into());
        let _ = hub.update(
            Message::Connections(copy),
            env,
            full.inputs(),
            &mut Vec::new(),
        );
        text_bounds(&hub, env, full.inputs(), "IP copied");
        assert_eq!(places(&hub, full), rest, "{interface} copied");
        assert_kept(&said, &words(&hub, full), interface);
    }
    let mut changed = full.clone();
    let row = |sources: &mut Sources, ssid: &str, state: ConnState, known: bool| {
        let row = sources.net.network.wifi[0]
            .networks
            .iter_mut()
            .find(|row| row.ssid == ssid)
            .unwrap();
        row.state = state;
        row.connected = state == ConnState::Connected;
        row.known = known;
    };
    for (ssid, state, known) in [
        ("Home", ConnState::Disconnecting, true),
        ("Home", ConnState::Disconnected, true),
        ("Studio", ConnState::Connecting, true),
        ("Studio", ConnState::Disconnected, true),
        ("Home", ConnState::Connected, true),
    ] {
        row(&mut changed, ssid, state, known);
        sync(&mut hub, &changed);
        assert_eq!(places(&hub, &changed), rest, "{ssid} {state:?}");
        assert_kept(&said, &words(&hub, &changed), ssid);
    }
    changed.net.network.wired[0].addresses = None;
    changed.net.network.wifi[0].addresses = None;
    sync(&mut hub, &changed);
    assert_eq!(places(&hub, &changed), rest, "without an address");
    row(
        &mut changed,
        "Studio",
        ConnState::Disconnected,
        false,
    );
    sync(&mut hub, &changed);
    assert_eq!(
        places(&hub, &changed),
        rest,
        "a forgotten network only takes its place among the others"
    );

    let _ = hub.update(
        Message::Connections(ConnectionsMessage::Tab(Tab::Bluetooth)),
        env,
        full.inputs(),
        &mut Vec::new(),
    );
    let mut changed = full.clone();
    sync(&mut hub, &changed);
    let rest = places(&hub, &changed);
    let said = words(&hub, &changed);
    assert!(
        said.iter()
            .any(|(text, _)| text == "80%"),
        "{said:?}"
    );
    for (state, connected) in [
        (BtState::Disconnecting, true),
        (BtState::Disconnected, false),
        (BtState::Connecting, false),
        (BtState::Connected, true),
    ] {
        let device = &mut changed.net.bluetooth.devices[0];
        device.state = state;
        device.connected = connected;
        sync(&mut hub, &changed);
        assert_eq!(
            places(&hub, &changed),
            rest,
            "Headphones {state:?}"
        );
        assert_kept(&said, &words(&hub, &changed), "Headphones");
    }
}

/// The texts and icons of the connections column.
fn texts(hub: &Hub, env: &Env<'_>, inputs: Inputs<'_>) -> Vec<(String, Rectangle)> {
    let size = env.theme.frame_size(CONTENT);
    let mut simulator = Simulator::with_size(settings(), size, hub.view(env, inputs));
    let left = size.width - env.theme.sizes.panel_padding - 400.0;
    let found = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&found);
    let _ = simulator.find(
        move |candidate: Candidate<'_>| -> Option<Rectangle> {
            if let Candidate::Text { content, bounds, .. } = candidate
                && bounds.x > left
            {
                seen.lock()
                    .unwrap()
                    .push((content.to_owned(), bounds));
            }
            None
        },
    );
    found.lock().unwrap().clone()
}

/// What a line says before and after a change stays at its place in the line.
fn assert_kept(before: &[(String, Rectangle)], after: &[(String, Rectangle)], name: &str) {
    let mut kept = 0;
    for (text, place) in before {
        let mut same = after
            .iter()
            .filter(|(other, at)| other == text && (at.center_y() - place.center_y()).abs() < 1.0)
            .peekable();
        if same.peek().is_some() {
            kept += 1;
            assert!(
                same.any(|(_, at)| (at.x - place.x).abs() < 0.5),
                "{name}: {text:?} left {place:?}"
            );
        }
    }
    assert!(kept > 8, "{name}: {after:?}");
}

/// The distinct places and heights of the rows of the connections column and of the names in them.
/// A name starts after the 20 px icon of a row or the 40 px one of the wired and Wi-Fi rows.
fn boxes(hub: &Hub, env: &Env<'_>, inputs: Inputs<'_>) -> Vec<(f32, f32, f32)> {
    let size = env.theme.frame_size(CONTENT);
    let mut simulator = Simulator::with_size(settings(), size, hub.view(env, inputs));
    let left = size.width - env.theme.sizes.panel_padding - 400.0 + 12.0;
    let columns = [left, left + 44.0, left + 64.0];
    let found = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&found);
    let _ = simulator.find(
        move |candidate: Candidate<'_>| -> Option<Rectangle> {
            if let Candidate::Container { bounds, .. } = candidate
                && columns.contains(&bounds.x)
            {
                seen.lock()
                    .unwrap()
                    .push((bounds.x, bounds.y, bounds.height));
            }
            None
        },
    );
    let mut found = found.lock().unwrap().clone();
    found.sort_by(|a, b| {
        a.1.total_cmp(&b.1)
            .then(a.0.total_cmp(&b.0))
            .then(a.2.total_cmp(&b.2))
    });
    found.dedup();
    assert!(found.len() > 12, "{found:?}");
    found
}

fn address_tips(dir: &Path, hub: &Hub, env: &Env<'_>, inputs: Inputs<'_>) {
    let size = surface();
    let button = text_bounds(hub, env, inputs, "Disconnect").center();
    let speed = text_bounds(hub, env, inputs, "2.5 Gbps").center();
    let name = button - Vector::new(150.0, 0.0);
    let hover = |at: Point| {
        let mut simulator = Simulator::with_size(settings(), size, hub.view(env, inputs));
        simulator.point_at(at);
        let moved = iced::Event::Mouse(iced::mouse::Event::CursorMoved { position: at });
        let _ = simulator.simulate([moved.clone()]);
        (simulator, moved)
    };
    let mut hovered = [
        ("tip-wired", hover(speed)),
        ("tip-wifi", hover(name)),
        ("tip-none", hover(button)),
        ("tip-away", hover(Point::ORIGIN)),
    ];
    std::thread::sleep(Duration::from_millis(650));
    for (name, (simulator, moved)) in &mut hovered {
        let _ = simulator.simulate([moved.clone()]);
        let snapshot = simulator
            .snapshot(&iced::Theme::Dark)
            .expect("snapshot");
        assert!(
            snapshot
                .matches_image(dir.join(name))
                .expect("write PNG")
        );
    }
    let shot = |name: &str| {
        image::open(dir.join(format!("{name}-tiny-skia.png")))
            .expect("read the render")
            .to_rgba8()
    };
    let away = shot("tip-away");
    let scale = away.width() as f32 / size.width;
    // Under the row, where only a tooltip changes anything.
    let covers = |name: &str, row: f32, half: f32| {
        let shot = shot(name);
        let columns = (scale * (speed.x - 120.0)) as u32..(scale * (speed.x + 20.0)) as u32;
        let lines = (scale * (row + half + 12.0)) as u32..(scale * (row + half + 40.0)) as u32;
        lines
            .flat_map(|y| columns.clone().map(move |x| (x, y)))
            .any(|(x, y)| shot.get_pixel(x, y) != away.get_pixel(x, y))
    };
    assert!(covers("tip-wired", speed.y, 32.0));
    assert!(covers("tip-wifi", name.y, 23.0));
    assert!(
        !covers("tip-none", name.y, 23.0),
        "the button has no tooltip"
    );
    let [(_, (mut wired, _)), (_, (mut wifi, _)), (_, (mut button, _)), _] = hovered;
    for simulator in [&mut wired, &mut wifi, &mut button] {
        let _ = simulator.simulate(iced_test::simulator::click());
    }
    let sent = |simulator: Simulator<'_, Message>| -> Vec<Message> {
        simulator
            .into_messages()
            .filter(|message| matches!(message, Message::Connections(_)))
            .collect()
    };
    assert_matches!(
        sent(wired).as_slice(),
        [Message::Connections(ConnectionsMessage::CopyIp(interface))] if interface == "eth0"
    );
    assert_matches!(
        sent(wifi).as_slice(),
        [Message::Connections(ConnectionsMessage::CopyIp(interface))] if interface == "wlan0"
    );
    assert_matches!(
        sent(button).as_slice(),
        [Message::Connections(ConnectionsMessage::Disconnect(interface))] if interface == "wlan0"
    );
}

fn text_bounds(hub: &Hub, env: &Env<'_>, inputs: Inputs<'_>, content: &str) -> Rectangle {
    let size = env.theme.frame_size(CONTENT);
    let mut simulator = Simulator::with_size(settings(), size, hub.view(env, inputs));
    let wanted = content.to_owned();
    simulator
        .find(move |candidate: Candidate<'_>| match candidate {
            Candidate::Text { content, bounds, .. } if content == wanted => Some(bounds),
            _ => None,
        })
        .unwrap_or_else(|err| panic!("text {content:?}: {err}"))
}

fn on_wallpaper<'a>(element: Element<'a, ()>, size: Size) -> Element<'a, ()> {
    container(
        container(element)
            .width(size.width)
            .height(size.height),
    )
    .padding(Padding::new(MARGIN))
    .width(Length::Fill)
    .height(Length::Fill)
    .style(|_| container::Style {
        background: Some(Background::Color(iced::Color::from_rgb8(
            0x3a, 0x4a, 0x6b,
        ))),
        ..container::Style::default()
    })
    .into()
}

fn open(hub: &mut Hub, env: &Env<'_>, inputs: Inputs<'_>) {
    let _ = hub.open(env, inputs, &hub_common::now());
    hub.load_now(env.theme);
    let _ = hub.drain_effects().count();
}

fn settings() -> Settings {
    Settings {
        fonts: fonts::all()
            .iter()
            .map(|font| Cow::Borrowed(*font))
            .collect(),
        default_font: fonts::PLEX,
        ..Settings::default()
    }
}

fn clicks_at(hub: &Hub, env: &Env<'_>, inputs: Inputs<'_>, at: Point) -> Vec<Message> {
    let mut simulator = Simulator::with_size(settings(), surface(), hub.view(env, inputs));
    simulator.point_at(at);
    let _ = simulator.simulate(iced_test::simulator::click());
    simulator.into_messages().collect()
}

fn clicks(hub: &Hub, env: &Env<'_>, inputs: Inputs<'_>, target: &str) -> Vec<Message> {
    let mut simulator = Simulator::with_size(settings(), surface(), hub.view(env, inputs));
    simulator
        .click(target)
        .unwrap_or_else(|err| panic!("{target}: {err}"));
    simulator.into_messages().collect()
}

fn render(dir: &Path, name: &str, hub: &Hub, env: &Env<'_>, inputs: Inputs<'_>, width: f32) {
    let height = env.theme.frame_size(CONTENT).height;
    let placed = on_wallpaper(
        hub.view(env, inputs).map(|_| ()),
        Size::new(width, height),
    );
    let size = Size::new(width + 2.0 * MARGIN, height + 2.0 * MARGIN);
    let mut simulator = Simulator::with_size(settings(), size, placed);
    let snapshot = simulator
        .snapshot(&iced::Theme::Dark)
        .expect("snapshot");
    assert!(
        snapshot
            .matches_image(dir.join(name))
            .expect("write PNG")
    );
    let path = dir.join(format!("{name}-tiny-skia.png"));
    let image = image::open(&path)
        .expect("read the render")
        .to_rgba8();
    let scale = image.width() / size.width as u32;
    let middle = width as u32 - 880;
    let right = size.width as u32 - 460;
    let crops = [("left", 0, 540), ("middle", 500, middle), ("right", right, 460)];
    for (part, x, width) in crops {
        let x = x * scale;
        let width = (width * scale).min(image.width() - x);
        image::imageops::crop_imm(&image, x, 0, width, image.height())
            .to_image()
            .save(dir.join(format!("{name}-{part}.png")))
            .expect("write a crop");
    }
}
