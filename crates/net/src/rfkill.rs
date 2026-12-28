//! The kernel's soft block on a Bluetooth adapter.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::PathBuf;

const TYPE_BLUETOOTH: u8 = 2;
const OP_CHANGE: u8 = 2;

#[derive(Debug, Clone)]
pub struct Rfkill {
    pub device: PathBuf,
    pub adapters: PathBuf,
}

impl Rfkill {
    pub fn system() -> Self {
        Self { device: "/dev/rfkill".into(), adapters: "/sys/class/bluetooth".into() }
    }

    /// Returns whether the block changed.
    pub(crate) fn set_blocked(&self, adapter: &str, blocked: bool) -> io::Result<bool> {
        let Some((index, soft)) = self.switch(adapter)? else {
            return Ok(false);
        };
        if soft == blocked {
            return Ok(false);
        }
        // struct rfkill_event: idx, type, op, soft, hard. The kernel takes it in one write.
        let mut event = [0; 8];
        event[..4].copy_from_slice(&index.to_ne_bytes());
        event[4] = TYPE_BLUETOOTH;
        event[5] = OP_CHANGE;
        event[6] = u8::from(blocked);
        OpenOptions::new()
            .write(true)
            .open(&self.device)?
            .write_all(&event)?;
        Ok(true)
    }

    fn switch(&self, adapter: &str) -> io::Result<Option<(u32, bool)>> {
        for entry in fs::read_dir(self.adapters.join(adapter))? {
            let entry = entry?;
            let index = entry
                .file_name()
                .to_str()
                .and_then(|name| {
                    name.strip_prefix("rfkill")?
                        .parse()
                        .ok()
                });
            if let Some(index) = index {
                let soft = fs::read_to_string(entry.path().join("soft"))?;
                return Ok(Some((index, soft.trim() == "1")));
            }
        }
        Ok(None)
    }
}
