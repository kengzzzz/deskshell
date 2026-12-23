//! Motion tokens.

use std::time::Duration;

pub const QUICK: Duration = Duration::from_millis(90);
pub const SHORT: Duration = Duration::from_millis(140);
pub const ENTER: Duration = Duration::from_millis(180);
pub const EXIT: Duration = Duration::from_millis(120);
pub const TRAVEL: Duration = Duration::from_millis(220);
