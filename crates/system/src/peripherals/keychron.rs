//! Keychron's vendor HID protocol: a mouse's battery, and which mouse a receiver pairs with.

use std::fs;
use std::io;
use std::os::fd::{AsFd, BorrowedFd};
use std::path::Path;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec};
use rustix::fs::{Mode, OFlags};
use rustix::io::Errno;
use tracing::debug;

use super::Found;
use super::hid::{self, BUS_USB, HidId, Reports};
use crate::model::{Charge, Peripheral, PeripheralKind};

pub const VENDOR: u16 = 0x3434;
pub const REPLY_TIMEOUT: Duration = Duration::from_millis(500);

const STATUS_OUT: u8 = 0xb3;
const STATUS_IN: u8 = 0xb4;
const STATUS: u8 = 0x06;
const RECEIVER_OUT: u8 = 0xb5;
const RECEIVER_IN: u8 = 0xb6;
const RECEIVER_STATE: u8 = 0x03;
const BATTERY_BYTE: usize = 20;
const CHARGING: u8 = 0x80;
const SLOTS: usize = 3;
const SLOT_START: usize = 3;
const SLOT_LEN: usize = 5;
const ATTEMPTS: u32 = 3;
const RETRY_DELAY: Duration = Duration::from_millis(100);
const MAX_REPORT: usize = 256;
/// Stale reports read before a request. The vendor interface carries no input reports.
const MAX_STALE: usize = 64;
const NODE_PREFIX: &str = "hidraw";
const GENERIC_NAME: &str = "Keychron mouse";
/// Receivers never answer for themselves, so a missing receiver state is no reading.
const RECEIVERS: [u16; 2] = [0xd028, 0xd05a];
/// A receiver gives only its mouse's product ID. These names are what the mice say over USB.
const NAMES: [(u16, &str); 3] =
    [(0xd048, "Keychron M5"), (0xd049, "Keychron M6 8K"), (0xd09d, "Keychron G6 HE 8K")];

/// The request sizes of one hidraw node, the report ID byte included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Protocol {
    status: usize,
    receiver: Option<usize>,
}

impl Protocol {
    /// Only a Keychron USB device that declares the status reports, so nothing else is
    /// ever written to.
    pub fn of(id: HidId, reports: &Reports) -> Option<Self> {
        if id.bus != BUS_USB || id.vendor != VENDOR {
            return None;
        }
        reports.input(STATUS_IN)?;
        let fits = |len: &usize| (2..=MAX_REPORT).contains(len);
        let status = reports
            .output(STATUS_OUT)
            .filter(fits)?;
        let receiver = reports
            .output(RECEIVER_OUT)
            .filter(fits)
            .filter(|_| reports.input(RECEIVER_IN).is_some());
        Some(Self { status, receiver })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Status {
    pub percent: u8,
    pub charging: bool,
}

pub fn parse_status(reply: &[u8]) -> Option<Status> {
    if !reply.starts_with(&[STATUS_IN, STATUS]) {
        return None;
    }
    let byte = *reply.get(BATTERY_BYTE)?;
    let percent = byte & !CHARGING;
    (percent <= 100).then_some(Status { percent, charging: byte & CHARGING != 0 })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slot {
    pub vendor: u16,
    pub product: u16,
    pub connected: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pairing {
    Nothing,
    /// The connected mouse, else the first paired one.
    Mouse(Slot),
}

pub fn parse_receiver(reply: &[u8]) -> Option<Pairing> {
    if !reply.starts_with(&[RECEIVER_IN, RECEIVER_STATE]) {
        return None;
    }
    let slots = reply.get(SLOT_START..SLOT_START + SLOTS * SLOT_LEN)?;
    let mut paired = None;
    for &[vendor_lo, vendor_hi, product_lo, product_hi, state] in slots.as_chunks::<SLOT_LEN>().0 {
        let vendor = u16::from_le_bytes([vendor_lo, vendor_hi]);
        let product = u16::from_le_bytes([product_lo, product_hi]);
        if vendor == 0 && product == 0 {
            continue;
        }
        let slot = Slot { vendor, product, connected: state == 1 };
        if slot.connected {
            return Some(Pairing::Mouse(slot));
        }
        paired.get_or_insert(slot);
    }
    Some(paired.map_or(Pairing::Nothing, Pairing::Mouse))
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Reading {
    pub pairing: Option<Pairing>,
    pub status: Option<Status>,
}

/// Asks a receiver first, because the status of a mouse that is away only times out.
pub fn read(fd: BorrowedFd<'_>, protocol: Protocol, timeout: Duration) -> io::Result<Reading> {
    drain(fd)?;
    let pairing = match protocol.receiver {
        Some(len) => ask(
            fd,
            [RECEIVER_OUT, RECEIVER_STATE],
            len,
            timeout,
            parse_receiver,
        )?,
        None => None,
    };
    let away = match pairing {
        Some(Pairing::Nothing) => true,
        Some(Pairing::Mouse(slot)) => !slot.connected,
        None => false,
    };
    let status = if away {
        None
    } else {
        ask(
            fd,
            [STATUS_OUT, STATUS],
            protocol.status,
            timeout,
            parse_status,
        )?
    };
    Ok(Reading { pairing, status })
}

fn drain(fd: BorrowedFd<'_>) -> io::Result<()> {
    let mut buf = [0; MAX_REPORT];
    for _ in 0..MAX_STALE {
        match rustix::io::read(fd, &mut buf) {
            Ok(_) | Err(Errno::INTR) => {}
            Err(Errno::AGAIN) => return Ok(()),
            Err(err) => return Err(err.into()),
        }
    }
    Ok(())
}

fn ask<T>(
    fd: BorrowedFd<'_>,
    command: [u8; 2],
    len: usize,
    timeout: Duration,
    parse: fn(&[u8]) -> Option<T>,
) -> io::Result<Option<T>> {
    let mut request = [0; MAX_REPORT];
    let request = &mut request[..len];
    request[..2].copy_from_slice(&command);
    let mut reply = [0; MAX_REPORT];
    for attempt in 0..ATTEMPTS {
        if attempt > 0 {
            std::thread::sleep(RETRY_DELAY);
        }
        if rustix::io::write(fd, request)? != request.len() {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "short HID write",
            ));
        }
        if let Some(value) = wait(fd, &mut reply, timeout, parse)? {
            return Ok(Some(value));
        }
    }
    Ok(None)
}

fn wait<T>(
    fd: BorrowedFd<'_>,
    buf: &mut [u8],
    timeout: Duration,
    parse: fn(&[u8]) -> Option<T>,
) -> io::Result<Option<T>> {
    let deadline = Instant::now() + timeout;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let Ok(left) = Timespec::try_from(left) else {
            return Ok(None);
        };
        if left.tv_sec == 0 && left.tv_nsec == 0 {
            return Ok(None);
        }
        let mut fds = [PollFd::new(&fd, PollFlags::IN)];
        match rustix::event::poll(&mut fds, Some(&left)) {
            Ok(0) => return Ok(None),
            Ok(_) => {}
            Err(Errno::INTR) => continue,
            Err(err) => return Err(err.into()),
        }
        match rustix::io::read(fd, &mut *buf) {
            Ok(len) => {
                if let Some(value) = parse(&buf[..len]) {
                    return Ok(Some(value));
                }
            }
            Err(Errno::AGAIN | Errno::INTR) => {}
            Err(err) => return Err(err.into()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Node {
    name: String,
    id: HidId,
    hid_name: String,
    /// The USB serial, else the USB port.
    instance: String,
    protocol: Protocol,
}

#[derive(Debug, Default)]
pub struct Scan {
    pub found: Vec<Found>,
    /// Some node could not be opened for lack of permission.
    pub denied: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    peripheral: Peripheral,
    node: (u16, u16),
    model: (u16, u16),
    /// The device answered itself, not a receiver on its behalf.
    direct: bool,
}

/// Every Keychron device that answers. A wired mouse hides the receiver rows of its model,
/// since only the wired one shows charging. A receiver gives no serial for its mouse, so
/// two mice of one model, one wired, cannot be told apart.
pub fn scan(class: &Path, dev: &Path) -> Scan {
    let mut scan = Scan::default();
    let mut entries = Vec::new();
    for node in nodes(class) {
        let reading = match open_and_read(class, dev, &node) {
            Ok(reading) => reading,
            Err(err) => {
                scan.denied |= err.kind() == io::ErrorKind::PermissionDenied;
                debug!(node = node.name, %err, "no Keychron reading");
                continue;
            }
        };
        entries.extend(entry(&node, reading));
    }
    scan.found = dedupe(entries);
    scan
}

/// A wired mouse takes the ID of the receiver row it hides, so its last charge and a past
/// warning carry over both ways.
fn dedupe(entries: Vec<Entry>) -> Vec<Found> {
    let (wired, wireless): (Vec<Entry>, Vec<Entry>) = entries
        .into_iter()
        .partition(|entry| entry.direct);
    let mut found = Vec::with_capacity(wired.len() + wireless.len());
    let mut hidden = Vec::new();
    for entry in wireless {
        if wired
            .iter()
            .any(|cable| cable.model == entry.model)
        {
            hidden.push(entry);
        } else {
            found.push(entry);
        }
    }
    for mut entry in wired {
        if let Some(index) = hidden
            .iter()
            .position(|receiver| receiver.model == entry.model)
        {
            entry.peripheral.id = hidden.swap_remove(index).peripheral.id;
        }
        found.push(entry);
    }
    found
        .into_iter()
        .map(|entry| Found { peripheral: entry.peripheral, devices: vec![entry.node, entry.model] })
        .collect()
}

/// The node is read again after the open, so a number the kernel gave to another device
/// in between is never written to.
fn open_and_read(class: &Path, dev: &Path, node: &Node) -> io::Result<Reading> {
    let fd = rustix::fs::open(
        dev.join(&node.name),
        OFlags::RDWR | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    if self::node(&class.join(&node.name), &node.name).as_ref() != Some(node) {
        return Err(io::Error::other("the node changed"));
    }
    read(fd.as_fd(), node.protocol, REPLY_TIMEOUT)
}

fn nodes(class: &Path) -> Vec<Node> {
    let Ok(entries) = fs::read_dir(class) else {
        return Vec::new();
    };
    let mut nodes: Vec<Node> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            node(&entry.path(), name.to_str()?)
        })
        .collect();
    nodes.sort_by(|a, b| a.name.cmp(&b.name));
    nodes
}

fn node(dir: &Path, name: &str) -> Option<Node> {
    let number = name.strip_prefix(NODE_PREFIX)?;
    if number.is_empty()
        || !number
            .bytes()
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let device = dir.join("device");
    let uevent = fs::read_to_string(device.join("uevent")).ok()?;
    let id = hid::uevent_id(&uevent).filter(|id| id.bus == BUS_USB && id.vendor == VENDOR)?;
    let descriptor = fs::read(device.join("report_descriptor")).ok()?;
    let protocol = Protocol::of(id, &Reports::parse(&descriptor))?;
    Some(Node {
        name: name.to_owned(),
        id,
        hid_name: hid::uevent_field(&uevent, "HID_NAME")
            .map_or("", hid::tidy_name)
            .to_owned(),
        instance: hid::uevent_field(&uevent, "HID_UNIQ")
            .or_else(|| hid::uevent_field(&uevent, "HID_PHYS"))
            .unwrap_or_default()
            .to_owned(),
        protocol,
    })
}

fn entry(node: &Node, reading: Reading) -> Option<Entry> {
    let (vendor, product, connected, direct) = match reading.pairing {
        Some(Pairing::Nothing) => return None,
        Some(Pairing::Mouse(slot)) => (slot.vendor, slot.product, slot.connected, false),
        None if RECEIVERS.contains(&node.id.product) => return None,
        None => {
            reading.status?;
            (node.id.vendor, node.id.product, true, true)
        }
    };
    let known = NAMES
        .iter()
        .find(|&&(id, _)| vendor == VENDOR && id == product)
        .map(|&(_, name)| name);
    let name = match known {
        _ if direct && !node.hid_name.is_empty() => &node.hid_name,
        Some(name) => name,
        None => GENERIC_NAME,
    };
    let mut id = format!("keychron:{vendor:04x}:{product:04x}");
    if !node.instance.is_empty() {
        id.push(':');
        id.push_str(&node.instance);
    }
    let peripheral = Peripheral {
        id,
        name: name.to_owned(),
        kind: PeripheralKind::Mouse,
        connected,
        charge: reading
            .status
            .map(|status| Charge::Percent(status.percent)),
        charging: reading
            .status
            .is_some_and(|status| status.charging),
    };
    Some(Entry {
        peripheral,
        node: (node.id.vendor, node.id.product),
        model: (vendor, product),
        direct,
    })
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixDatagram;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::thread;

    use super::*;
    use crate::peripherals::hid::TURBOLINK;

    const STATUS_REPLY: [u8; 64] = [
        0xb4, 0x06, 0x00, 0x40, 0x40, 0x00, 0x90, 0x01, 0x20, 0x03, 0x40, 0x06, 0x80, 0x0c, 0x00,
        0x00, 0x01, 0x05, 0x04, 0x0a, 0x4e, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xbb, 0x00, 0x00,
        0x01, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04, 0x50, 0xc3, 0x01, 0x00,
        0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x05, 0xff, 0x00, 0x9f, 0x01, 0x00, 0x00, 0x01, 0x00,
        0x00, 0x9b, 0xb4, 0x00,
    ];
    const SHORT: Duration = Duration::from_millis(50);

    fn receiver_reply(state: u8) -> [u8; 21] {
        let mut reply = [0; 21];
        reply[..8].copy_from_slice(&[0xb6, 0x03, 0x01, 0x34, 0x34, 0x9d, 0xd0, state]);
        reply
    }

    fn turbolink() -> Protocol {
        let id = HidId { bus: BUS_USB, vendor: VENDOR, product: 0xd05a };
        Protocol::of(id, &Reports::parse(&TURBOLINK)).unwrap()
    }

    /// Queues `stale` before any request, answers each request with the script's reply for
    /// its command, then counts whatever else arrives.
    fn device(
        stale: &[u8],
        script: Vec<([u8; 2], Vec<u8>)>,
    ) -> (UnixDatagram, thread::JoinHandle<usize>) {
        let (host, device) = UnixDatagram::pair().unwrap();
        host.set_nonblocking(true).unwrap();
        if !stale.is_empty() {
            device.send(stale).unwrap();
        }
        device
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let handle = thread::spawn(move || {
            let mut buf = [0; MAX_REPORT];
            for (command, reply) in script {
                let len = device.recv(&mut buf).unwrap();
                assert_eq!(&buf[..2], command, "{:x?}", &buf[..len]);
                device.send(&reply).unwrap();
            }
            device
                .set_read_timeout(Some(Duration::from_millis(500)))
                .unwrap();
            let mut extra = 0;
            while matches!(device.recv(&mut buf), Ok(len) if len > 0) {
                extra += 1;
            }
            extra
        });
        (host, handle)
    }

    #[test]
    fn parses_a_status_reply() {
        assert_eq!(
            parse_status(&STATUS_REPLY),
            Some(Status { percent: 78, charging: false })
        );
        let mut charging = STATUS_REPLY;
        charging[BATTERY_BYTE] = 0x80 | 40;
        assert_eq!(
            parse_status(&charging),
            Some(Status { percent: 40, charging: true })
        );
        let mut wrong = STATUS_REPLY;
        wrong[BATTERY_BYTE] = 101;
        assert_eq!(parse_status(&wrong), None);
        assert_eq!(parse_status(&STATUS_REPLY[..20]), None);
        assert_eq!(parse_status(&receiver_reply(1)), None);
    }

    #[test]
    fn parses_a_receiver_reply() {
        let mouse = Slot { vendor: VENDOR, product: 0xd09d, connected: true };
        assert_eq!(
            parse_receiver(&receiver_reply(1)),
            Some(Pairing::Mouse(mouse))
        );
        assert_eq!(
            parse_receiver(&receiver_reply(0)),
            Some(Pairing::Mouse(Slot { connected: false, ..mouse }))
        );
        let mut second = [0; 21];
        second[..2].copy_from_slice(&[0xb6, 0x03]);
        second[3..8].copy_from_slice(&[0x34, 0x34, 0x01, 0xd0, 0]);
        second[8..13].copy_from_slice(&[0x34, 0x34, 0x02, 0xd0, 1]);
        assert_eq!(
            parse_receiver(&second),
            Some(Pairing::Mouse(Slot {
                vendor: VENDOR,
                product: 0xd002,
                connected: true
            }))
        );
        let mut empty = [0; 21];
        empty[..2].copy_from_slice(&[0xb6, 0x03]);
        assert_eq!(parse_receiver(&empty), Some(Pairing::Nothing));
        assert_eq!(
            parse_receiver(&receiver_reply(1)[..10]),
            None,
            "a short reply is no answer"
        );
        assert_eq!(parse_receiver(&STATUS_REPLY), None);
    }

    #[test]
    fn writes_only_to_keychron_usb_devices_with_the_reports() {
        assert_eq!(
            turbolink(),
            Protocol { status: 64, receiver: Some(21) }
        );
        let reports = Reports::parse(&TURBOLINK);
        let bluetooth = HidId { bus: hid::BUS_BLUETOOTH, vendor: VENDOR, product: 0xd05a };
        assert_eq!(Protocol::of(bluetooth, &reports), None);
        let other = HidId { bus: BUS_USB, vendor: 0x1050, product: 0x0406 };
        assert_eq!(Protocol::of(other, &reports), None);
        let keyboard = HidId { bus: BUS_USB, vendor: VENDOR, product: 0x0001 };
        assert_eq!(
            Protocol::of(
                keyboard,
                &Reports::parse(&[0x05, 0x01, 0x09, 0x06])
            ),
            None
        );
    }

    #[test]
    fn reads_a_connected_mouse_through_its_receiver() {
        let mut stale = STATUS_REPLY;
        stale[BATTERY_BYTE] = 10;
        let (host, device) = device(
            &stale,
            vec![([0xb5, 0x03], receiver_reply(1).to_vec()), ([0xb3, 0x06], STATUS_REPLY.to_vec())],
        );
        let reading = read(host.as_fd(), turbolink(), SHORT).unwrap();
        drop(host);
        assert_eq!(device.join().unwrap(), 0);
        let mouse = Slot { vendor: VENDOR, product: 0xd09d, connected: true };
        assert_eq!(
            reading,
            Reading {
                pairing: Some(Pairing::Mouse(mouse)),
                status: Some(Status { percent: 78, charging: false }),
            }
        );
    }

    #[test]
    fn a_mouse_that_is_away_gets_no_status_query() {
        let (host, device) = device(
            &[],
            vec![([0xb5, 0x03], receiver_reply(0).to_vec())],
        );
        let reading = read(host.as_fd(), turbolink(), SHORT).unwrap();
        assert_eq!(reading.status, None);
        assert_eq!(device.join().unwrap(), 0);
    }

    #[test]
    fn a_foreign_reply_is_skipped_and_retried() {
        let (host, device) = device(
            &[],
            vec![
                ([0xb5, 0x03], receiver_reply(1).to_vec()),
                ([0xb3, 0x06], vec![0xb4, 0x07, 0x00]),
            ],
        );
        let reading = read(host.as_fd(), turbolink(), SHORT).unwrap();
        assert!(reading.pairing.is_some());
        assert_eq!(reading.status, None);
        assert_eq!(device.join().unwrap(), 2, "two more attempts");
    }

    #[test]
    fn a_silent_device_times_out() {
        let protocol = Protocol { status: 64, receiver: None };
        let (host, device) = device(&[], Vec::new());
        let started = Instant::now();
        let reading = read(host.as_fd(), protocol, SHORT).unwrap();
        assert_eq!(reading, Reading::default());
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(device.join().unwrap(), 3);
    }

    fn test_node(product: u16, hid_name: &str, instance: &str) -> Node {
        Node {
            name: String::from("hidraw1"),
            id: HidId { bus: BUS_USB, vendor: VENDOR, product },
            hid_name: hid_name.to_owned(),
            instance: instance.to_owned(),
            protocol: turbolink(),
        }
    }

    #[test]
    fn readings_become_rows() {
        let receiver = test_node(0xd05a, "Keychron TurboLink 8K", "SERIAL");
        let mouse = Slot { vendor: VENDOR, product: 0xd09d, connected: false };
        let away = Reading { pairing: Some(Pairing::Mouse(mouse)), status: None };
        let row = entry(&receiver, away).unwrap();
        assert!(!row.direct);
        assert_eq!(row.node, (VENDOR, 0xd05a));
        assert_eq!(row.model, (VENDOR, 0xd09d));
        assert_eq!(row.peripheral.id, "keychron:3434:d09d:SERIAL");
        assert_eq!(row.peripheral.name, "Keychron G6 HE 8K");
        assert!(!row.peripheral.connected);
        assert_eq!(row.peripheral.charge, None);

        let unknown = Slot { vendor: VENDOR, product: 0xd0ff, connected: true };
        let reading = Reading { pairing: Some(Pairing::Mouse(unknown)), status: None };
        let row = entry(&test_node(0xd0aa, "", ""), reading).unwrap();
        assert_eq!(row.peripheral.id, "keychron:3434:d0ff");
        assert_eq!(row.peripheral.name, GENERIC_NAME);
        assert!(row.peripheral.connected);

        let nothing = Reading { pairing: Some(Pairing::Nothing), status: None };
        assert_eq!(entry(&receiver, nothing), None);
        assert_eq!(entry(&receiver, Reading::default()), None);
        let status = Some(Status { percent: 55, charging: true });
        assert_eq!(
            entry(&receiver, Reading { pairing: None, status }),
            None,
            "a receiver that skipped its state is no reading"
        );

        let wired = test_node(0xd049, "Keychron M6 8K", "MOUSE");
        let row = entry(&wired, Reading { pairing: None, status }).unwrap();
        assert!(row.direct);
        assert_eq!(row.peripheral.id, "keychron:3434:d049:MOUSE");
        assert_eq!(row.peripheral.name, "Keychron M6 8K");
        assert_eq!(row.peripheral.charge, Some(Charge::Percent(55)));
        assert!(row.peripheral.charging);
        assert_eq!(entry(&wired, Reading::default()), None);
    }

    #[test]
    fn a_wired_mouse_takes_over_the_receiver_row_of_its_model() {
        let row = |id: &str, model: u16, direct: bool| Entry {
            peripheral: Peripheral {
                id: id.to_owned(),
                name: String::from("Mouse"),
                kind: PeripheralKind::Mouse,
                connected: true,
                charge: None,
                charging: direct,
            },
            node: (VENDOR, if direct { model } else { 0xd05a }),
            model: (VENDOR, model),
            direct,
        };
        let found = dedupe(vec![
            row("receiver", 0xd049, false),
            row("other receiver", 0xd09d, false),
            row("wired", 0xd049, true),
            row("wired alone", 0xd048, true),
        ]);
        let ids: Vec<(&str, bool)> = found
            .iter()
            .map(|found| {
                (
                    found.peripheral.id.as_str(),
                    found.peripheral.charging,
                )
            })
            .collect();
        assert_eq!(
            ids,
            [("other receiver", false), ("receiver", true), ("wired alone", true)]
        );
        assert_eq!(
            found[0].devices,
            [(VENDOR, 0xd05a), (VENDOR, 0xd09d)]
        );
        assert_eq!(
            found[1].devices,
            [(VENDOR, 0xd049), (VENDOR, 0xd049)]
        );
    }

    struct Tree(std::path::PathBuf);

    impl Tree {
        fn new(tag: &str) -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!(
                "deskshell-keychron-{tag}-{}-{n}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).unwrap();
            Self(root)
        }

        fn node(&self, name: &str, uevent: &str, descriptor: &[u8]) {
            let device = self.0.join(name).join("device");
            fs::create_dir_all(&device).unwrap();
            fs::write(device.join("uevent"), uevent).unwrap();
            fs::write(device.join("report_descriptor"), descriptor).unwrap();
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn finds_only_keychron_vendor_nodes() {
        let tree = Tree::new("nodes");
        let keychron = "HID_ID=0003:00003434:0000D05A\nHID_NAME=Keychron Keychron TurboLink 8K\nHID_UNIQ=SERIAL\n";
        tree.node("hidraw1", keychron, &TURBOLINK);
        tree.node("hidraw0", keychron, &[0x05, 0x01, 0x09, 0x02]);
        tree.node(
            "hidraw2",
            "HID_ID=0003:00001050:00000406\n",
            &TURBOLINK,
        );
        tree.node(
            "hidraw3",
            "HID_ID=0005:00003434:0000D05A\n",
            &TURBOLINK,
        );
        tree.node("hidrawx", keychron, &TURBOLINK);
        tree.node(
            "hidraw4",
            "HID_ID=0003:00003434:0000D028\nHID_UNIQ=\nHID_PHYS=usb-0000:1b:00.4-3/input4\n",
            &TURBOLINK,
        );
        assert_eq!(
            nodes(&tree.0),
            vec![
                Node {
                    name: String::from("hidraw1"),
                    id: HidId { bus: BUS_USB, vendor: VENDOR, product: 0xd05a },
                    hid_name: String::from("Keychron TurboLink 8K"),
                    instance: String::from("SERIAL"),
                    protocol: turbolink(),
                },
                Node {
                    name: String::from("hidraw4"),
                    id: HidId { bus: BUS_USB, vendor: VENDOR, product: 0xd028 },
                    hid_name: String::new(),
                    instance: String::from("usb-0000:1b:00.4-3/input4"),
                    protocol: turbolink(),
                },
            ]
        );
        assert_eq!(nodes(&tree.0.join("missing")), Vec::new());
    }

    #[test]
    fn a_node_that_changed_after_the_scan_gets_no_write() {
        let tree = Tree::new("changed");
        let keychron = "HID_ID=0003:00003434:0000D05A\nHID_UNIQ=SERIAL\n";
        tree.node("hidraw1", keychron, &TURBOLINK);
        let found = nodes(&tree.0);
        let dev = tree.0.join("dev");
        fs::create_dir_all(&dev).unwrap();
        fs::write(dev.join("hidraw1"), b"").unwrap();
        tree.node(
            "hidraw1",
            "HID_ID=0003:00001050:00000406\n",
            &TURBOLINK,
        );
        let err = open_and_read(&tree.0, &dev, &found[0]).unwrap_err();
        assert_eq!(err.to_string(), "the node changed");
        assert_eq!(fs::read(dev.join("hidraw1")).unwrap(), b"");
    }
}
