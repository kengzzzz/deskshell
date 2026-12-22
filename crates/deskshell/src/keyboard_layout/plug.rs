//! Which keyboards were just plugged in. Hyprland has no event for it, and a keyboard that comes
//! back can have the same name and even the same address as before.

use std::ffi::OsString;
use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

/// From the kernel's new device to Hyprland's new keyboard.
const NEW: Duration = Duration::from_secs(3);

/// One plug-in of one keyboard, or of one part of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plugged {
    event: OsString,
    made: SystemTime,
    device: String,
}

impl Plugged {
    /// Hyprland's name is the device's in lower case with dashes, and `-1` and up for the same name
    /// again.
    pub fn is(&self, keyboard: &str) -> bool {
        let mut rest = keyboard.bytes();
        let same = self.device.bytes().all(|byte| {
            let byte = match byte {
                b' ' | b'\n' | b',' => b'-',
                byte => byte.to_ascii_lowercase(),
            };
            rest.next() == Some(byte)
        });
        same && match rest.next() {
            None => true,
            Some(b'-') => rest.len() > 0 && rest.all(|byte| byte.is_ascii_digit()),
            Some(_) => false,
        }
    }

    #[cfg(test)]
    pub fn fake(event: &str, device: &str) -> Self {
        Self { event: event.into(), made: SystemTime::now(), device: device.to_owned() }
    }
}

pub fn just_plugged() -> Vec<Plugged> {
    just_plugged_in(
        Path::new("/dev/input"),
        Path::new("/sys/class/input"),
    )
}

/// The kernel makes a new `eventN` node for each plug-in, and nothing changes its mtime later.
fn just_plugged_in(nodes: &Path, class: &Path) -> Vec<Plugged> {
    let Ok(entries) = fs::read_dir(nodes) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .as_encoded_bytes()
                .starts_with(b"event")
        })
        .filter_map(|entry| {
            let made = entry.metadata().ok()?.modified().ok()?;
            if !is_new(made) {
                return None;
            }
            let event = entry.file_name();
            let name = fs::read_to_string(class.join(&event).join("device/name")).ok()?;
            let device = name.trim_end_matches('\n').to_owned();
            Some(Plugged { event, made, device })
        })
        .collect()
}

fn is_new(made: SystemTime) -> bool {
    SystemTime::now()
        .duration_since(made)
        .is_ok_and(|age| age < NEW)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hyprlands_names() {
        let node = Plugged::fake("event1", "Example, Inc. K2 Keyboard");
        assert!(node.is("example--inc.-k2-keyboard"));
        assert!(node.is("example--inc.-k2-keyboard-12"));
        assert!(!node.is("example--inc.-k2-keyboard-mouse"));
        assert!(!node.is("example--inc.-k2-keyboard-"));
        assert!(!node.is("example--inc.-k2"));
        assert!(!node.is("another"));
    }

    #[test]
    fn only_a_new_node_with_the_name_counts() {
        let dir = std::env::temp_dir().join(format!("deskshell-plug-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let (nodes, class) = (dir.join("dev"), dir.join("class"));
        fs::create_dir_all(&nodes).unwrap();
        let add = |event: &str, name: &str, age: u64| {
            fs::create_dir_all(class.join(event).join("device")).unwrap();
            fs::write(
                class.join(event).join("device/name"),
                format!("{name}\n"),
            )
            .unwrap();
            fs::File::create(nodes.join(event))
                .unwrap()
                .set_modified(SystemTime::now() - Duration::from_secs(age))
                .unwrap();
        };
        add("event1", "First Keyboard", 600);
        add("event2", "Second Keyboard", 1);
        add("mouse0", "First Keyboard", 1);
        let new = just_plugged_in(&nodes, &class);
        assert_eq!(new.len(), 1);
        assert!(new[0].is("second-keyboard"));
        assert_eq!(
            just_plugged_in(&nodes, &class),
            new,
            "the same plug-in"
        );
        assert!(just_plugged_in(&dir.join("none"), &class).is_empty());
        fs::remove_dir_all(&dir).unwrap();
    }
}
