//! CPU, memory, temperatures, power mode, updates, display controls, device batteries and the UPS, no UI.

mod brightness;
pub mod camera;
pub mod ddc;
pub mod display;
pub mod gpu;
mod helpers;
pub mod hwmon;
pub mod install;
mod model;
pub mod nvml;
mod peripherals;
mod service;
pub mod stats;
pub mod systemd;
mod updates;
pub mod ups;

pub use camera::{Camera, CameraConfig, CameraService, CameraUser};
pub use gpu::{GpuSensor, NoGpu};
pub use helpers::{
    FLAG_OTHER, FLAG_THAI, FLAG_US, UpdateCounts, hdr_enabled, install_updates_argv,
    is_reboot_package, keyboard_flag, reboot_packages, split_updates, update_counts,
};
pub use model::{
    Brightness, Charge, Command, CpuPower, Display, Effect, NightLight, Package, Peripheral,
    PeripheralKind, PowerMode, State, Stats, Updates, Ups, UpsStatus,
};
pub use nvml::Nvml;
pub use peripherals::{PeripheralSource, SysPeripherals};
pub use service::{Backends, Config, Service};
pub use updates::{Checked, UpdateRun, UpdateSource};

pub mod boost;
pub mod cpufreq;
