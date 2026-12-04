//! Device batteries from the kernel's power_supply class, such as HID++ mice and HID batteries.

use std::ffi::OsStr;
use std::fs;
use std::path::Path;

use super::{Found, hid};
use crate::model::{Charge, Peripheral, PeripheralKind};

const REL_X: u64 = 1;
const EV_REP: u64 = 1 << 0x14;

/// A connected supply without a reading comes back with no charge, for the merge to decide.
pub fn scan(class: &Path) -> Vec<Found> {
    let Ok(entries) = fs::read_dir(class) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| supply(&entry.path()))
        .collect()
}

fn supply(dir: &Path) -> Option<Found> {
    let read = |name: &str| {
        fs::read_to_string(dir.join(name))
            .ok()
            .map(|text| text.trim().to_owned())
    };
    if read("type")? != "Battery" || read("scope")? != "Device" {
        return None;
    }
    if read("present").as_deref() == Some("0") {
        return None;
    }
    let device = dir.join("device");
    let devices = fs::read_link(&device)
        .ok()
        .as_deref()
        .and_then(Path::file_name)
        .and_then(OsStr::to_str)
        .and_then(hid::dir_id)
        .map(|id| vec![(id.vendor, id.product)])
        .unwrap_or_default();
    let status = read("status");
    let charging = status.as_deref() == Some("Charging");
    // HID++ reads offline while charging, since it has no capacity then, and sets the
    // status to Unknown once the device is gone.
    let online = read("online").as_deref() != Some("0");
    // A generic HID battery that never got a report reads 0 % with an unknown status.
    let unread = status.as_deref() == Some("Unknown");
    let charge = read("capacity")
        .and_then(|text| text.parse::<u8>().ok())
        .filter(|&percent| percent <= 100 && !(unread && percent == 0))
        .map(Charge::Percent)
        .or_else(|| read("capacity_level").and_then(|text| level(&text)))
        .filter(|_| online);
    let file_name = dir.file_name()?.to_str()?;
    let name = read("model_name")
        .map(|name| hid::tidy_name(&name).to_owned())
        .filter(|name| !name.is_empty())
        .or_else(|| read("manufacturer").filter(|name| !name.is_empty()))
        .unwrap_or_else(|| file_name.to_owned());
    // HID++ numbers its supplies anew on each replug, so the serial keeps the ID.
    let id = match read("serial_number").filter(|serial| !serial.is_empty()) {
        Some(serial) => format!("power_supply:serial:{serial}"),
        None => format!("power_supply:{file_name}"),
    };
    let peripheral = Peripheral {
        id,
        name,
        kind: kind(&device),
        connected: online || charging,
        charge,
        charging,
    };
    Some(Found { peripheral, devices })
}

fn level(text: &str) -> Option<Charge> {
    match text {
        "Full" => Some(Charge::Full),
        "High" => Some(Charge::High),
        "Normal" => Some(Charge::Normal),
        "Low" => Some(Charge::Low),
        "Critical" => Some(Charge::Critical),
        _ => None,
    }
}

/// From the input devices under the battery's device: relative X makes a mouse, key repeat
/// a keyboard.
fn kind(device: &Path) -> PeripheralKind {
    let Ok(inputs) = fs::read_dir(device.join("input")) else {
        return PeripheralKind::Other;
    };
    let mut kind = PeripheralKind::Other;
    for input in inputs.flatten() {
        let capabilities = input.path().join("capabilities");
        if low_word(&capabilities.join("rel")).is_some_and(|bits| bits & REL_X != 0) {
            return PeripheralKind::Mouse;
        }
        if low_word(&capabilities.join("ev")).is_some_and(|bits| bits & EV_REP != 0) {
            kind = PeripheralKind::Keyboard;
        }
    }
    kind
}

/// sysfs prints a capability bitmap as hex words, the highest first.
fn low_word(path: &Path) -> Option<u64> {
    let text = fs::read_to_string(path).ok()?;
    u64::from_str_radix(text.split_whitespace().last()?, 16).ok()
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    struct Tree(PathBuf);

    impl Tree {
        fn new(tag: &str) -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!(
                "deskshell-supply-{tag}-{}-{n}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(root.join("class")).unwrap();
            Self(root)
        }

        fn class(&self) -> PathBuf {
            self.0.join("class")
        }

        /// A supply under `class`, its `device` link pointing at `parent` when given.
        fn supply(&self, name: &str, parent: Option<&str>, attributes: &[(&str, &str)]) {
            let dir = self.class().join(name);
            fs::create_dir_all(&dir).unwrap();
            for (attribute, value) in attributes {
                fs::write(dir.join(attribute), format!("{value}\n")).unwrap();
            }
            if let Some(parent) = parent {
                let device = self.0.join("devices").join(parent);
                fs::create_dir_all(&device).unwrap();
                symlink(&device, dir.join("device")).unwrap();
            }
        }

        fn input(&self, parent: &str, input: &str, ev: &str, rel: &str) {
            let capabilities = self
                .0
                .join("devices")
                .join(parent)
                .join("input")
                .join(input)
                .join("capabilities");
            fs::create_dir_all(&capabilities).unwrap();
            fs::write(capabilities.join("ev"), format!("{ev}\n")).unwrap();
            fs::write(capabilities.join("rel"), format!("{rel}\n")).unwrap();
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const DEVICE_BATTERY: [(&str, &str); 2] = [("type", "Battery"), ("scope", "Device")];

    fn attributes<'a>(extra: &[(&'a str, &'a str)]) -> Vec<(&'a str, &'a str)> {
        DEVICE_BATTERY
            .iter()
            .chain(extra)
            .copied()
            .collect()
    }

    fn sorted(found: Vec<Found>) -> Vec<Peripheral> {
        let mut rows: Vec<Peripheral> = found
            .into_iter()
            .map(|found| found.peripheral)
            .collect();
        rows.sort_by(|a, b| a.id.cmp(&b.id));
        rows
    }

    #[test]
    fn reads_device_batteries() {
        let tree = Tree::new("read");
        let mouse = "0003:046D:4082.0005";
        tree.supply(
            "hidpp_battery_0",
            Some(mouse),
            &attributes(&[
                ("model_name", "MX Master 3"),
                ("manufacturer", "Logitech"),
                ("serial_number", "1A2B3C4D"),
                ("online", "1"),
                ("capacity", "55"),
                ("status", "Discharging"),
            ]),
        );
        tree.input(mouse, "input20", "17", "1c3");
        let keyboard = "0003:046D:408A.0006";
        tree.supply(
            "hidpp_battery_1",
            Some(keyboard),
            &attributes(&[
                ("model_name", "Keyboard K1"),
                ("online", "1"),
                ("capacity_level", "Low"),
                ("status", "Charging"),
            ]),
        );
        tree.input(keyboard, "input21", "120013", "0");
        tree.supply(
            "hidpp_battery_2",
            Some("0003:046D:4083.0007"),
            &attributes(&[
                ("model_name", "Away Mouse"),
                ("online", "0"),
                ("capacity", "40"),
                ("status", "Unknown"),
            ]),
        );
        tree.supply(
            "hidpp_battery_3",
            Some("0003:046D:4084.0008"),
            &attributes(&[
                ("model_name", "Charging Mouse"),
                ("online", "0"),
                ("capacity", "50"),
                ("status", "Charging"),
            ]),
        );
        assert_eq!(
            sorted(scan(&tree.class())),
            vec![
                Peripheral {
                    id: String::from("power_supply:hidpp_battery_1"),
                    name: String::from("Keyboard K1"),
                    kind: PeripheralKind::Keyboard,
                    connected: true,
                    charge: Some(Charge::Low),
                    charging: true,
                },
                Peripheral {
                    id: String::from("power_supply:hidpp_battery_2"),
                    name: String::from("Away Mouse"),
                    kind: PeripheralKind::Other,
                    connected: false,
                    charge: None,
                    charging: false,
                },
                Peripheral {
                    id: String::from("power_supply:hidpp_battery_3"),
                    name: String::from("Charging Mouse"),
                    kind: PeripheralKind::Other,
                    connected: true,
                    charge: None,
                    charging: true,
                },
                Peripheral {
                    id: String::from("power_supply:serial:1A2B3C4D"),
                    name: String::from("MX Master 3"),
                    kind: PeripheralKind::Mouse,
                    connected: true,
                    charge: Some(Charge::Percent(55)),
                    charging: false,
                },
            ]
        );
    }

    #[test]
    fn leaves_out_what_is_not_a_device_battery() {
        let tree = Tree::new("skip");
        tree.supply(
            "BAT0",
            None,
            &[("type", "Battery"), ("scope", "System"), ("capacity", "80")],
        );
        tree.supply(
            "ucsi-source-psy",
            None,
            &[("type", "USB"), ("scope", "Device")],
        );
        tree.supply("AC", None, &[("type", "Mains"), ("online", "1")]);
        tree.supply(
            "hid-00:11:22:33:44:55-battery-0",
            Some("0005:046D:B023.0008"),
            &attributes(&[("capacity", "70")]),
        );
        tree.supply(
            "hid-0003:3434:D049.0009-battery-1",
            Some("0003:3434:D049.0009"),
            &attributes(&[("capacity", "70")]),
        );
        tree.supply(
            "hid-absent-battery",
            Some("0003:1234:0001.000A"),
            &attributes(&[("present", "0"), ("capacity", "0")]),
        );
        tree.supply(
            "hid-silent-battery",
            Some("0003:1234:0002.000B"),
            &attributes(&[("online", "1"), ("status", "Unknown")]),
        );
        let mut rows: Vec<_> = scan(&tree.class())
            .into_iter()
            .map(|found| {
                (
                    found.peripheral.id,
                    found.peripheral.charge,
                    found.devices,
                )
            })
            .collect();
        rows.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            rows,
            vec![
                (
                    String::from("power_supply:hid-0003:3434:D049.0009-battery-1"),
                    Some(Charge::Percent(70)),
                    vec![(0x3434, 0xd049)]
                ),
                (
                    String::from("power_supply:hid-00:11:22:33:44:55-battery-0"),
                    Some(Charge::Percent(70)),
                    vec![(0x046d, 0xb023)]
                ),
                (
                    String::from("power_supply:hid-silent-battery"),
                    None,
                    vec![(0x1234, 0x0002)]
                ),
            ]
        );
        assert_eq!(scan(&tree.0.join("missing")), Vec::new());
    }

    #[test]
    fn a_battery_without_a_measurement_has_no_charge() {
        let tree = Tree::new("unread");
        tree.supply(
            "unread",
            None,
            &attributes(&[("online", "1"), ("capacity", "0"), ("status", "Unknown")]),
        );
        tree.supply(
            "empty",
            None,
            &attributes(&[("online", "1"), ("capacity", "0"), ("status", "Discharging")]),
        );
        let charges: Vec<_> = sorted(scan(&tree.class()))
            .into_iter()
            .map(|peripheral| (peripheral.id, peripheral.charge))
            .collect();
        assert_eq!(
            charges,
            vec![
                (
                    String::from("power_supply:empty"),
                    Some(Charge::Percent(0))
                ),
                (String::from("power_supply:unread"), None),
            ]
        );
    }

    #[test]
    fn names_fall_back_to_the_maker_then_the_supply() {
        let tree = Tree::new("names");
        tree.supply(
            "one",
            None,
            &attributes(&[("model_name", "Maker Maker Pad"), ("capacity", "5")]),
        );
        tree.supply(
            "two",
            None,
            &attributes(&[("model_name", ""), ("manufacturer", "Maker"), ("capacity", "5")]),
        );
        tree.supply("three", None, &attributes(&[("capacity", "5")]));
        let names: Vec<_> = sorted(scan(&tree.class()))
            .into_iter()
            .map(|peripheral| (peripheral.name, peripheral.kind))
            .collect();
        assert_eq!(
            names,
            vec![
                (String::from("Maker Pad"), PeripheralKind::Other),
                (String::from("three"), PeripheralKind::Other),
                (String::from("Maker"), PeripheralKind::Other),
            ]
        );
    }
}
