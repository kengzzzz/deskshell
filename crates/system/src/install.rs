//! The system update: the runner in a transient user unit, its askpass, and the shell's side.

pub mod askpass;
pub mod aur;
pub mod build;
pub mod closed;
pub mod fake;
pub mod gate;
pub mod launch;
mod log;
pub mod model;
pub mod parse;
mod pin;
pub mod protocol;
pub mod runner;
mod service;

pub use launch::{Kind, Launch};
pub use model::{
    Action, AuthStage, End, Job, Model, Notice, Outcome, PamStage, Phase, Rejected, STEPS,
    STOPPED_ERROR, State, StepState, Unit, Written, format_duration, sentence,
};
pub use parse::clean_line;
pub use pin::{MAX_PIN, Pin, line_fits};
pub use protocol::{AuthView, Report};
pub use runner::{LAST_FILE, RUNTIME_SUBDIR};
pub use service::{CancelReply, Command, Config, Effect, Ended, Service};

pub const UNIT: &str = runner::UNIT;
