//! Which keyboards were just plugged in. Hyprland has no event for it, and a keyboard that comes
//! back can have the same name and even the same address as before.

use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

/// From the kernel's new device to Hyprland's new keyboard.
const NEW: Duration = Duration::from_secs(3);

pub fn just_plugged(keyboard: &str) -> Option<SystemTime> {
    just_plugged_in(
        Path::new("/dev/input"),
        Path::new("/sys/class/input"),
        keyboard,
    )
}

/// The kernel makes a new `eventN` node for each plug-in, and nothing changes its mtime later.
fn just_plugged_in(nodes: &Path, class: &Path, keyboard: &str) -> Option<SystemTime> {
    fs::read_dir(nodes)
        .ok()?
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .as_encoded_bytes()
                .starts_with(b"event")
        })
        .filter_map(|entry| {
            let made = entry.metadata().ok()?.modified().ok()?;
            let device = is_new(made)
                .then(|| {
                    class
                        .join(entry.file_name())
                        .join("device/name")
                })
                .and_then(|name| fs::read_to_string(name).ok())?;
            names(keyboard, device.trim_end_matches('\n')).then_some(made)
        })
        .max()
}

fn is_new(made: SystemTime) -> bool {
    SystemTime::now()
        .duration_since(made)
        .is_ok_and(|age| age < NEW)
}

/// Hyprland's name is the device's in lower case with dashes, and `-1` and up for the same name again.
fn names(keyboard: &str, device: &str) -> bool {
    let mut rest = keyboard.bytes();
    let same = device.bytes().all(|byte| {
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
mod tests {
    use super::*;

    #[test]
    fn hyprlands_names() {
        let device = "Example, Inc. K2 Keyboard";
        assert!(names("example--inc.-k2-keyboard", device));
        assert!(names("example--inc.-k2-keyboard-12", device));
        assert!(!names("example--inc.-k2-keyboard-mouse", device));
        assert!(!names("example--inc.-k2-keyboard-", device));
        assert!(!names("example--inc.-k2", device));
        assert!(!names("another", device));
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
        let new = |keyboard| just_plugged_in(&nodes, &class, keyboard).is_some();
        assert!(!new("first-keyboard"));
        assert!(new("second-keyboard"));
        assert!(new("second-keyboard-1"));
        assert!(!new("third-keyboard"));
        assert_eq!(
            just_plugged_in(&dir.join("none"), &class, "second-keyboard"),
            None
        );
        fs::remove_dir_all(&dir).unwrap();
    }
}
