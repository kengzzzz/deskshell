//! Device batteries from Keychron's vendor protocol over hidraw and the kernel's power_supply class.

mod hid;
mod keychron;
mod supply;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use tracing::warn;

use crate::model::{Charge, Peripheral};

pub trait PeripheralSource: Send + Sync {
    /// Blocks. A receiver that stays silent takes about three and a half seconds.
    fn scan(&self) -> Vec<Peripheral>;
}

/// Reads sysfs and writes status requests to Keychron hidraw nodes. Tests use a fake.
#[derive(Debug)]
pub struct SysPeripherals {
    sys_root: PathBuf,
    dev_root: PathBuf,
    denied: AtomicBool,
}

impl SysPeripherals {
    pub fn new(sys_root: PathBuf, dev_root: PathBuf) -> Self {
        Self { sys_root, dev_root, denied: AtomicBool::new(false) }
    }
}

impl PeripheralSource for SysPeripherals {
    fn scan(&self) -> Vec<Peripheral> {
        let keychron = keychron::scan(
            &self.sys_root.join("class/hidraw"),
            &self.dev_root,
        );
        if keychron.denied
            && !self
                .denied
                .swap(true, Ordering::Relaxed)
        {
            warn!(
                "cannot open a Keychron hidraw node, its battery needs a uaccess udev rule for vendor 3434"
            );
        }
        let supplies = supply::scan(&self.sys_root.join("class/power_supply"));
        let mut found = combine(keychron.found, supplies);
        found.sort_by(|a, b| {
            a.name
                .cmp(&b.name)
                .then_with(|| a.id.cmp(&b.id))
        });
        found
    }
}

/// A row and the USB vendor and product of the devices it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Found {
    pub peripheral: Peripheral,
    pub devices: Vec<(u16, u16)>,
}

/// Where both sources read one device, the Keychron row wins unless only the supply has a
/// charge. Devices match by model, because a receiver gives no serial for its mouse.
fn combine(keychron: Vec<Found>, supplies: Vec<Found>) -> Vec<Peripheral> {
    let shared = |a: &Found, b: &Found| {
        a.devices
            .iter()
            .any(|device| b.devices.contains(device))
    };
    let charged = |found: &Found| found.peripheral.charge.is_some();
    let keep_keychron: Vec<bool> = keychron
        .iter()
        .map(|row| {
            charged(row)
                || !row.peripheral.connected
                || !supplies
                    .iter()
                    .any(|supply| charged(supply) && shared(row, supply))
        })
        .collect();
    let keep_supply: Vec<bool> = supplies
        .iter()
        .map(|supply| {
            !keychron
                .iter()
                .zip(&keep_keychron)
                .any(|(row, &kept)| kept && shared(row, supply))
        })
        .collect();
    keychron
        .into_iter()
        .zip(keep_keychron)
        .chain(supplies.into_iter().zip(keep_supply))
        .filter_map(|(found, keep)| keep.then_some(found.peripheral))
        .collect()
}

/// The last charge of each listed device, kept while it is away.
#[derive(Debug, Default)]
pub(crate) struct Readings {
    last: HashMap<String, (Charge, bool)>,
}

impl Readings {
    /// A connected device whose reading did not come shows its last charge. One that never
    /// gave a reading gets no row, unless it is charging.
    pub(crate) fn merge(&mut self, found: Vec<Peripheral>) -> Vec<Peripheral> {
        self.last.retain(|id, _| {
            found
                .iter()
                .any(|peripheral| peripheral.id == *id)
        });
        found
            .into_iter()
            .filter_map(|mut peripheral| {
                if let Some(charge) = peripheral.charge {
                    let reading = (charge, peripheral.charging);
                    match self.last.get_mut(&peripheral.id) {
                        Some(last) => *last = reading,
                        None => {
                            self.last
                                .insert(peripheral.id.clone(), reading);
                        }
                    }
                } else if peripheral.connected {
                    match self.last.get(&peripheral.id) {
                        Some(&(charge, charging)) => {
                            peripheral.charge = Some(charge);
                            peripheral.charging |= charging;
                        }
                        None if !peripheral.charging => return None,
                        None => {}
                    }
                }
                Some(peripheral)
            })
            .collect()
    }
}

/// Warns once when a battery runs low, and again only after it charged or recovered.
#[derive(Debug, Default)]
pub(crate) struct LowBattery {
    warned: HashSet<String>,
}

impl LowBattery {
    pub(crate) fn check(
        &mut self,
        peripherals: &[Peripheral],
        mut warn: impl FnMut(&Peripheral, Charge),
    ) {
        for peripheral in peripherals {
            if peripheral.charging {
                self.warned.remove(&peripheral.id);
                continue;
            }
            let Some(charge) = peripheral.charge else {
                continue;
            };
            if charge.is_recovered() {
                self.warned.remove(&peripheral.id);
            } else if peripheral.connected
                && charge.is_low()
                && !self.warned.contains(&peripheral.id)
            {
                self.warned
                    .insert(peripheral.id.clone());
                warn(peripheral, charge);
            }
        }
    }
}

pub(crate) fn low_battery_text(peripheral: &Peripheral, charge: Charge) -> (String, String) {
    let summary = format!("{} battery is low", peripheral.name);
    let body = match charge {
        Charge::Percent(percent) => format!("{percent}% left. Charge it soon."),
        Charge::Critical => String::from("Charge it now."),
        Charge::Full | Charge::High | Charge::Normal | Charge::Low => {
            String::from("Charge it soon.")
        }
    };
    (summary, body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::PeripheralKind;

    fn mouse(charge: Option<Charge>, connected: bool, charging: bool) -> Peripheral {
        Peripheral {
            id: String::from("keychron:3434:d09d"),
            name: String::from("Keychron mouse"),
            kind: PeripheralKind::Mouse,
            connected,
            charge,
            charging,
        }
    }

    #[test]
    fn a_missed_reading_keeps_the_last_charge_while_connected() {
        let mut readings = Readings::default();
        assert_eq!(
            readings.merge(vec![mouse(None, true, false)]),
            Vec::new(),
            "a device that never gave a reading gets no row"
        );
        assert_eq!(
            readings.merge(vec![mouse(None, true, true)]),
            vec![mouse(None, true, true)],
            "unless it is charging"
        );
        readings.merge(vec![mouse(
            Some(Charge::Percent(78)),
            true,
            false,
        )]);
        assert_eq!(
            readings.merge(vec![mouse(None, true, false)]),
            vec![mouse(Some(Charge::Percent(78)), true, false)]
        );
        assert_eq!(
            readings.merge(vec![mouse(None, false, false)]),
            vec![mouse(None, false, false)]
        );
        assert_eq!(
            readings.merge(vec![mouse(None, true, true)]),
            vec![mouse(Some(Charge::Percent(78)), true, true)],
            "the last charge outlives a disconnect"
        );
        assert_eq!(
            readings.merge(vec![mouse(
                Some(Charge::Percent(77)),
                true,
                false
            )]),
            vec![mouse(Some(Charge::Percent(77)), true, false)]
        );
        readings.merge(Vec::new());
        assert_eq!(
            readings.merge(vec![mouse(None, true, false)]),
            Vec::new(),
            "a device that left the list starts over"
        );
    }

    fn found(id: &str, charge: Option<Charge>, connected: bool, devices: &[(u16, u16)]) -> Found {
        Found {
            peripheral: Peripheral {
                id: id.to_owned(),
                charge,
                connected,
                ..mouse(None, true, false)
            },
            devices: devices.to_vec(),
        }
    }

    #[test]
    fn the_source_with_a_charge_wins() {
        let receiver = [(0x3434, 0xd028), (0x3434, 0xd049)];
        let ids = |keychron: Vec<Found>, supplies: Vec<Found>| -> Vec<String> {
            combine(keychron, supplies)
                .into_iter()
                .map(|peripheral| peripheral.id)
                .collect()
        };
        let read = Some(Charge::Percent(60));
        assert_eq!(
            ids(
                vec![found("keychron", read, true, &receiver)],
                vec![
                    found("supply", read, true, &[(0x3434, 0xd028)]),
                    found("other keychron", read, true, &[(0x3434, 0xd09d)]),
                ]
            ),
            ["keychron", "other keychron"]
        );
        assert_eq!(
            ids(
                vec![found("keychron", None, true, &receiver)],
                vec![found("supply", read, true, &[(0x3434, 0xd049)])]
            ),
            ["supply"],
            "a battery request that timed out yields to the supply"
        );
        assert_eq!(
            ids(
                vec![found("keychron", None, true, &receiver)],
                vec![found("supply", None, true, &[(0x3434, 0xd049)])]
            ),
            ["keychron"]
        );
        assert_eq!(
            ids(
                vec![found("keychron", None, false, &receiver)],
                vec![found("supply", read, true, &[(0x3434, 0xd049)])]
            ),
            ["keychron"],
            "the receiver knows the mouse is away"
        );
    }

    fn warnings(low: &mut LowBattery, peripheral: Peripheral) -> Vec<(String, Charge)> {
        let mut warned = Vec::new();
        low.check(&[peripheral], |peripheral, charge| {
            warned.push((peripheral.name.clone(), charge));
        });
        warned
    }

    #[test]
    fn warns_once_per_discharge() {
        let mut low = LowBattery::default();
        assert!(
            warnings(
                &mut low,
                mouse(Some(Charge::Percent(21)), true, false)
            )
            .is_empty()
        );
        assert_eq!(
            warnings(
                &mut low,
                mouse(Some(Charge::Percent(19)), true, false)
            ),
            vec![(
                String::from("Keychron mouse"),
                Charge::Percent(19)
            )]
        );
        assert!(
            warnings(
                &mut low,
                mouse(Some(Charge::Percent(18)), true, false)
            )
            .is_empty()
        );
        assert!(
            warnings(
                &mut low,
                mouse(Some(Charge::Percent(21)), true, false)
            )
            .is_empty()
        );
        assert!(
            warnings(
                &mut low,
                mouse(Some(Charge::Percent(19)), true, false)
            )
            .is_empty()
        );
        assert!(
            warnings(
                &mut low,
                mouse(Some(Charge::Percent(19)), true, true)
            )
            .is_empty()
        );
        assert_eq!(
            warnings(
                &mut low,
                mouse(Some(Charge::Percent(17)), true, false)
            )
            .len(),
            1,
            "a charge re-arms the warning"
        );
        assert!(
            warnings(
                &mut low,
                mouse(Some(Charge::Percent(30)), true, false)
            )
            .is_empty()
        );
        assert_eq!(
            warnings(
                &mut low,
                mouse(Some(Charge::Critical), true, false)
            )
            .len(),
            1,
            "climbing past the recovered mark re-arms it"
        );
    }

    #[test]
    fn no_warning_while_charging_or_away() {
        let mut low = LowBattery::default();
        assert!(
            warnings(
                &mut low,
                mouse(Some(Charge::Percent(5)), true, true)
            )
            .is_empty()
        );
        assert!(warnings(&mut low, mouse(Some(Charge::Low), false, false)).is_empty());
        assert!(warnings(&mut low, mouse(None, true, false)).is_empty());
    }

    #[test]
    fn charging_without_a_charge_re_arms() {
        let mut low = LowBattery::default();
        let low_mouse = mouse(Some(Charge::Percent(10)), true, false);
        assert_eq!(warnings(&mut low, low_mouse.clone()).len(), 1);
        assert!(warnings(&mut low, mouse(None, true, true)).is_empty());
        assert_eq!(warnings(&mut low, low_mouse).len(), 1);
    }

    #[test]
    fn warning_text() {
        let peripheral = mouse(Some(Charge::Percent(12)), true, false);
        assert_eq!(
            low_battery_text(&peripheral, Charge::Percent(12)),
            (
                String::from("Keychron mouse battery is low"),
                String::from("12% left. Charge it soon.")
            )
        );
        assert_eq!(
            low_battery_text(&peripheral, Charge::Critical).1,
            "Charge it now."
        );
    }
}
