//! The service's state, commands and effects.

use std::time::{Instant, SystemTime};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct State {
    pub stats: Stats,
    pub cpu_power: CpuPower,
    pub updates: Updates,
    pub display: Display,
    /// Mice, keyboards and other devices that report a battery, sorted by name.
    pub peripherals: Vec<Peripheral>,
    /// `None` when no UPS is configured.
    pub ups: Option<Ups>,
    /// `None` until the first game scan, and on a CPU that cannot be split.
    pub isolation: Option<Isolation>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Isolation {
    Off,
    /// The kernel keeps apps off the CPUs with the large cache.
    On,
    /// The machine setup is missing or the last change failed. Nothing is limited.
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ups {
    /// The config cannot be used, so nothing polls.
    BadConfig,
    /// Before the first poll ends.
    Starting,
    Ready(UpsStatus),
    /// The port is missing, which also covers an unplugged adapter.
    NoPort,
    /// The port refused to open. It needs a uaccess udev rule.
    NoAccess,
    /// The port opened, but the UPS gave no valid reply.
    NoReply,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UpsStatus {
    pub on_battery: bool,
    pub battery_low: bool,
    /// Bypass on an online UPS, boost on a line-interactive one.
    pub bypass: bool,
    pub failed: bool,
    /// A rough percent from the battery voltage, only on battery.
    pub charge: Option<u8>,
    pub input_volts: Option<u16>,
    /// Degrees Celsius.
    pub temperature: Option<i16>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peripheral {
    /// The same on every scan, so a reading can be matched to the last one.
    pub id: String,
    pub name: String,
    pub kind: PeripheralKind,
    pub connected: bool,
    pub charge: Option<Charge>,
    pub charging: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeripheralKind {
    Mouse,
    Keyboard,
    Other,
}

/// A percent, or the coarse level a supply reports when it has no percent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Charge {
    Percent(u8),
    Full,
    High,
    Normal,
    Low,
    Critical,
}

impl Charge {
    pub const LOW: u8 = 20;
    /// A low battery warns again only after it charged or climbed to this.
    pub const RECOVERED: u8 = 25;

    pub fn is_low(self) -> bool {
        match self {
            Self::Percent(percent) => percent < Self::LOW,
            Self::Low | Self::Critical => true,
            Self::Full | Self::High | Self::Normal => false,
        }
    }

    pub fn is_recovered(self) -> bool {
        match self {
            Self::Percent(percent) => percent >= Self::RECOVERED,
            Self::Full | Self::High | Self::Normal => true,
            Self::Low | Self::Critical => false,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Stats {
    pub cpu: u8,
    pub memory: u8,
    pub cpu_temp: Option<i32>,
    /// Read only while polling, so it stays `None` until the first poll.
    pub gpu_temp: Option<i32>,
    pub gpu_name: String,
    /// Busy percent over NVML's last sample period, not since the last poll.
    pub gpu_load: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CpuPower {
    pub text: String,
    pub mode: Option<PowerMode>,
    pub tooltip: String,
    pub boosted: bool,
}

impl CpuPower {
    pub const DEFAULT_TEXT: &str = "○";
    pub const DEFAULT_TOOLTIP: &str = "CPU power state is unavailable.";
}

impl Default for CpuPower {
    fn default() -> Self {
        Self {
            text: Self::DEFAULT_TEXT.to_owned(),
            mode: None,
            tooltip: Self::DEFAULT_TOOLTIP.to_owned(),
            boosted: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PowerMode {
    Eco,
    Balanced,
    Performance,
}

impl PowerMode {
    pub const ALL: [Self; 3] = [Self::Eco, Self::Balanced, Self::Performance];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Eco => "eco",
            Self::Balanced => "balanced",
            Self::Performance => "performance",
        }
    }

    pub fn from_class(class: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|mode| mode.as_str() == class)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Updates {
    pub ready: bool,
    pub checking: bool,
    pub total: u32,
    pub official: u32,
    pub aur: u32,
    pub packages: Vec<Package>,
    pub checked_at: Option<SystemTime>,
    /// When the last check that ended was started, also one that failed.
    pub answered: Option<Instant>,
    /// When the check that gave the count was started.
    pub counted: Option<Instant>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Package {
    pub name: String,
    pub old: String,
    pub new: String,
    pub aur: bool,
    pub reboot: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Display {
    pub night_light: NightLight,
    /// Hyprland's `misc:vrr`, or -1 when unknown.
    pub vrr: i32,
    pub brightness: Option<Brightness>,
}

impl Default for Display {
    fn default() -> Self {
        Self { night_light: NightLight::default(), vrr: -1, brightness: None }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NightLight {
    pub available: bool,
    pub enabled: bool,
    pub scheduled: bool,
    /// Kelvin, 0 when unknown.
    pub temperature: u32,
}

impl Default for NightLight {
    fn default() -> Self {
        Self { available: false, enabled: false, scheduled: true, temperature: 0 }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Brightness {
    pub value: u16,
    pub max: u16,
    pub monitor: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Poll(bool),
    RefreshSystem,
    SetCpuMode(PowerMode),
    CycleCpuMode,
    ShowCpuDetails,
    ToggleIsolation,
    SetIsolation(bool),
    RefreshUpdates,
    RefreshDisplay,
    ToggleNightLight,
    ResumeNightLightSchedule,
    ToggleVrr,
    ToggleHdr,
    SetBrightness(i32),
    /// Reads the brightness even when known. A read stalls a compositor frame, so the Hub
    /// never sends it.
    ReadBrightness,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    RefreshMonitors,
    Notify {
        summary: String,
        body: String,
        critical: bool,
    },
    /// A critical toast that do not disturb does not hide. Of the alarms of one UPS reading only
    /// the last has `sound`.
    Alarm {
        summary: String,
        body: String,
        sound: bool,
    },
    /// An alarm with no sound that waits for the unlock, because a toast behind the lock is gone
    /// before anyone sees it.
    AlarmAtUnlock {
        summary: String,
        body: String,
    },
    /// One line over a fullscreen window. Stock Hyprland draws no toast there.
    Popup {
        icon: &'static str,
        text: &'static str,
    },
}
