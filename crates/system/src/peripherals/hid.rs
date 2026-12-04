//! HID IDs from sysfs and the numbered reports a report descriptor declares.

pub const BUS_USB: u16 = 0x03;
#[cfg(test)]
pub const BUS_BLUETOOTH: u16 = 0x05;

const LONG_ITEM: u8 = 0xfe;
const INPUT: u8 = 0x80;
const OUTPUT: u8 = 0x90;
const REPORT_SIZE: u8 = 0x74;
const REPORT_ID: u8 = 0x84;
const REPORT_COUNT: u8 = 0x94;
const PUSH: u8 = 0xa4;
const POP: u8 = 0xb4;

/// The vendor interface of a Keychron TurboLink 8K receiver.
#[cfg(test)]
pub const TURBOLINK: [u8; 47] = [
    0x06, 0xc1, 0xff, 0x09, 0x01, 0xa1, 0x01, 0x15, 0x00, 0x26, 0xff, 0x00, 0x75, 0x08, 0x85, 0xb4,
    0x09, 0x02, 0x95, 0x3f, 0x81, 0x02, 0x85, 0xb3, 0x09, 0x03, 0x95, 0x3f, 0x91, 0x02, 0x85, 0xb5,
    0x09, 0x04, 0x95, 0x14, 0x91, 0x02, 0x85, 0xb6, 0x09, 0x07, 0x95, 0x14, 0x81, 0x02, 0xc0,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HidId {
    pub bus: u16,
    pub vendor: u16,
    pub product: u16,
}

/// `HID_ID=0003:00003434:0000D05A` from a HID device's `uevent`.
pub fn uevent_id(uevent: &str) -> Option<HidId> {
    uevent
        .lines()
        .find_map(|line| line.strip_prefix("HID_ID="))
        .and_then(parse_id)
}

/// A field such as `HID_UNIQ` from a HID device's `uevent`, when it is not empty.
pub fn uevent_field<'a>(uevent: &'a str, key: &str) -> Option<&'a str> {
    uevent
        .lines()
        .find_map(|line| {
            line.strip_prefix(key)?
                .strip_prefix('=')
        })
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

/// A HID device's directory name, `0003:3434:D05A.0001`.
pub fn dir_id(name: &str) -> Option<HidId> {
    let (id, instance) = name.rsplit_once('.')?;
    u16::from_str_radix(instance, 16).ok()?;
    parse_id(id)
}

fn parse_id(id: &str) -> Option<HidId> {
    let mut parts = id.split(':');
    let mut next = || {
        parts
            .next()
            .and_then(|part| u32::from_str_radix(part, 16).ok())
            .and_then(|value| u16::try_from(value).ok())
    };
    let id = HidId { bus: next()?, vendor: next()?, product: next()? };
    parts.next().is_none().then_some(id)
}

/// The kernel names a USB HID device "manufacturer product", so a product string that
/// starts with the maker reads "Keychron Keychron M6".
pub fn tidy_name(name: &str) -> &str {
    let name = name.trim();
    match name.split_once(' ') {
        Some((first, rest))
            if rest
                .strip_prefix(first)
                .is_some_and(|after| after.is_empty() || after.starts_with(' ')) =>
        {
            rest
        }
        _ => name,
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Globals {
    size: u32,
    count: u32,
    id: u8,
}

/// Sizes in bytes, the report ID byte included. Unnumbered reports are left out.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Reports {
    input: Vec<(u8, u32)>,
    output: Vec<(u8, u32)>,
}

impl Reports {
    pub fn parse(descriptor: &[u8]) -> Self {
        let mut reports = Self::default();
        let mut globals = Globals::default();
        let mut stack = Vec::new();
        let mut rest = descriptor;
        while let Some((&prefix, tail)) = rest.split_first() {
            if prefix == LONG_ITEM {
                let Some(skip) = tail
                    .first()
                    .map(|&len| 2 + usize::from(len))
                    .filter(|&skip| skip <= tail.len())
                else {
                    break;
                };
                rest = &tail[skip..];
                continue;
            }
            let len = match prefix & 0b11 {
                3 => 4,
                len => usize::from(len),
            };
            let Some(data) = tail.get(..len) else {
                break;
            };
            rest = &tail[len..];
            let value = data
                .iter()
                .rev()
                .fold(0u32, |value, &byte| {
                    (value << 8) | u32::from(byte)
                });
            match prefix & !0b11 {
                REPORT_SIZE => globals.size = value,
                REPORT_COUNT => globals.count = value,
                REPORT_ID => globals.id = u8::try_from(value).unwrap_or(0),
                PUSH => stack.push(globals),
                POP => globals = stack.pop().unwrap_or(globals),
                INPUT => add(&mut reports.input, globals),
                OUTPUT => add(&mut reports.output, globals),
                _ => {}
            }
        }
        reports
    }

    pub fn input(&self, id: u8) -> Option<usize> {
        bytes(&self.input, id)
    }

    pub fn output(&self, id: u8) -> Option<usize> {
        bytes(&self.output, id)
    }
}

fn add(reports: &mut Vec<(u8, u32)>, globals: Globals) {
    if globals.id == 0 {
        return;
    }
    let bits = globals
        .size
        .saturating_mul(globals.count);
    match reports
        .iter_mut()
        .find(|(id, _)| *id == globals.id)
    {
        Some((_, total)) => *total = total.saturating_add(bits),
        None => reports.push((globals.id, bits)),
    }
}

fn bytes(reports: &[(u8, u32)], id: u8) -> Option<usize> {
    reports
        .iter()
        .find(|(report, _)| *report == id)
        .and_then(|&(_, bits)| usize::try_from(bits.div_ceil(8)).ok())
        .map(|bytes| bytes + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_receiver_reports() {
        let reports = Reports::parse(&TURBOLINK);
        assert_eq!(reports.output(0xb3), Some(64));
        assert_eq!(reports.input(0xb4), Some(64));
        assert_eq!(reports.output(0xb5), Some(21));
        assert_eq!(reports.input(0xb6), Some(21));
        assert_eq!(reports.input(0xb3), None);
        assert_eq!(reports.output(0xb4), None);
    }

    #[test]
    fn a_mouse_interface_has_no_vendor_reports() {
        let mouse = [
            0x05, 0x01, 0x09, 0x02, 0xa1, 0x01, 0x85, 0x03, 0x09, 0x01, 0xa1, 0x00, 0x05, 0x09,
            0x19, 0x01, 0x29, 0x05, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x05, 0x81, 0x02,
            0x75, 0x03, 0x95, 0x01, 0x81, 0x01, 0xc0, 0xc0,
        ];
        let reports = Reports::parse(&mouse);
        assert_eq!(reports.input(0x03), Some(2));
        assert_eq!(reports.output(0xb3), None);
    }

    #[test]
    fn push_pop_and_long_items() {
        let descriptor = [
            0x85, 0x10, 0x75, 0x08, 0x95, 0x02, 0xa4, 0x95, 0x10, 0xfe, 0x02, 0x00, 0xaa, 0xbb,
            0xb4, 0x91, 0x02,
        ];
        let reports = Reports::parse(&descriptor);
        assert_eq!(reports.output(0x10), Some(3));
    }

    #[test]
    fn a_truncated_descriptor_stops_cleanly() {
        assert_eq!(Reports::parse(&[0x85]), Reports::default());
        assert_eq!(
            Reports::parse(&[0xfe, 0x09, 0x00]),
            Reports::default()
        );
        let huge =
            [0x85, 0x01, 0x77, 0xff, 0xff, 0xff, 0xff, 0x97, 0xff, 0xff, 0xff, 0xff, 0x81, 0x02];
        assert!(
            Reports::parse(&huge)
                .input(0x01)
                .is_some()
        );
    }

    #[test]
    fn ids_and_names() {
        let uevent = "DRIVER=hid-generic\nHID_ID=0003:00003434:0000D05A\nHID_NAME=Keychron Keychron TurboLink 8K\nHID_UNIQ=0123ABC\n";
        assert_eq!(
            uevent_id(uevent),
            Some(HidId { bus: BUS_USB, vendor: 0x3434, product: 0xd05a })
        );
        assert_eq!(
            uevent_field(uevent, "HID_NAME"),
            Some("Keychron Keychron TurboLink 8K")
        );
        assert_eq!(uevent_field(uevent, "HID_UNIQ"), Some("0123ABC"));
        assert_eq!(uevent_field("HID_UNIQ=\n", "HID_UNIQ"), None);
        assert_eq!(uevent_field(uevent, "HID"), None);
        assert_eq!(
            dir_id("0005:046D:B023.0007"),
            Some(HidId { bus: BUS_BLUETOOTH, vendor: 0x046d, product: 0xb023 })
        );
        assert_eq!(dir_id("hidpp_battery_0"), None);
        assert_eq!(dir_id("0003:046D:4082"), None);
        assert_eq!(
            tidy_name("Keychron Keychron M6 8K"),
            "Keychron M6 8K"
        );
        assert_eq!(tidy_name("MX Master 3"), "MX Master 3");
        assert_eq!(tidy_name(" Mouse "), "Mouse");
        assert_eq!(tidy_name("Mad Madcatz"), "Mad Madcatz");
    }
}
