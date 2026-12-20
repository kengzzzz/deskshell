//! What the steps do: start the lock unit, turn the displays off or on, and suspend.

use std::time::Duration;

use deskshell_hypr::Client;
use deskshell_system::systemd::Systemd;
use tracing::warn;

use crate::logind::Logind;

pub const LOCK_UNIT: &str = "deskshell-lock.service";
/// Past the lock unit's `TimeoutStartSec=15`.
pub const LOCK_WAIT: Duration = Duration::from_secs(20);
/// Covers the whole start, `Subscribe` and `StartUnit` included, so a stuck systemd call is a
/// failed start and the retries go on.
pub const LOCK_LIMIT: Duration = Duration::from_secs(25);
pub const LOGIND_WAIT: Duration = Duration::from_secs(10);
pub const DPMS_WAIT: Duration = Duration::from_secs(5);
// Hyprland reads the action only from a table. `hl.dsp.dpms("off")` toggles.
const DPMS_OFF: &str = r#"hl.dsp.dpms({ action = "off" })"#;
const DPMS_ON: &str = r#"hl.dsp.dpms({ action = "on" })"#;

/// The start job ends once the compositor confirmed the lock, so success proves the lock.
pub async fn lock(systemd: &Systemd, limit: Duration) -> bool {
    let start = systemd.start_unit_wait(LOCK_UNIT, "replace", LOCK_WAIT);
    match tokio::time::timeout(limit, start).await {
        Ok(Ok(())) => true,
        Ok(Err(err)) => {
            warn!(%err, "{LOCK_UNIT} did not come up");
            false
        }
        Err(_) => {
            warn!("the start of {LOCK_UNIT} did not end in time");
            false
        }
    }
}

pub async fn dpms(client: &Client, on: bool) -> bool {
    let dispatch = client.dispatch(if on { DPMS_ON } else { DPMS_OFF });
    match tokio::time::timeout(DPMS_WAIT, dispatch).await {
        Ok(Ok(())) => true,
        Ok(Err(err)) => {
            warn!(%err, on, "the dpms dispatch failed");
            false
        }
        Err(_) => {
            warn!(on, "the dpms dispatch did not answer");
            false
        }
    }
}

pub async fn suspend(logind: &Logind) {
    match tokio::time::timeout(LOGIND_WAIT, logind.suspend()).await {
        Ok(Ok(())) => {}
        Ok(Err(err)) => warn!(%err, "logind refused the suspend"),
        Err(_) => warn!("logind did not answer the suspend"),
    }
}
