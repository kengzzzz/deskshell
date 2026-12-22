//! Hyprland 0.57 IPC: requests, the socket2 event stream and a resyncing state store.

mod animation;
mod event;
mod ipc;
mod model;
mod store;
pub mod sunset;

pub use event::{Address, Event, ParseError, parse_line};
pub use ipc::{Batch, Client, DEFAULT_TIMEOUT, Error, Paths};
pub use model::{
    ActiveWindow, Bind, Devices, HardwareDetails, Keyboard, LockState, Monitor, Window, Workspace,
    WorkspaceKind, WorkspaceRef,
};
pub use store::{Notice, State, Store};

/// In the runtime dir while `deskshell-lock` owes Hyprland's layout back. Everything else that
/// switches layouts waits for it to go.
pub const LOCK_LAYOUT_MARKER: &str = "deskshell-lock.layout";
