//! deskshell-idle: locks, turns the display off and suspends when the session is idle.

pub mod actions;
pub mod config;
pub mod daemon;
pub mod logind;
pub mod machine;
pub mod media;
pub mod screensaver;
pub mod sd_notify;
pub mod wayland;
