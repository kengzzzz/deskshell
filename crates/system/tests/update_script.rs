//! The runner's real script with fake `sudo`, `pacman`, `paru` and `flatpak` on a `PATH` of their own.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

use deskshell_system::install::parse::{AUTH_FAILED, AUTH_MARKER, FLATPAK_MARKER};
use deskshell_system::install::runner::CHILD_SCRIPT;

struct TestDir {
    path: PathBuf,
}

impl TestDir {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "deskshell-update-script-{}-{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(path.join("bin")).unwrap();
        let dir = Self { path };
        for name in ["pacman", "paru", "flatpak"] {
            dir.fake(name, "exit 0");
        }
        dir.fake(
            "sudo",
            "[ \"$1\" = -A ] && [ \"$2\" != -v ] && shift && exec \"$@\"; exit 0",
        );
        dir
    }

    /// Logs its call, then runs `body`.
    fn fake(&self, name: &str, body: &str) {
        let log = self.path.join("ran.log");
        write_script(
            &self.path.join("bin").join(name),
            &format!(
                "#!/bin/sh\necho \"{name} $*\" >> '{}'\n{body}\n",
                log.display()
            ),
        );
    }

    fn run(&self) -> Output {
        Command::new("/bin/sh")
            .args(["-c", CHILD_SCRIPT])
            .env_clear()
            .env("PATH", self.path.join("bin"))
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    fn ran(&self) -> String {
        fs::read_to_string(self.path.join("ran.log")).unwrap()
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// A child `sh` writes it, so a fork of another test never holds it open for writing (ETXTBSY).
fn write_script(path: &Path, text: &str) {
    let mut child = Command::new("/bin/sh")
        .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
    assert!(child.wait().unwrap().success());
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

const PACMAN: &str = "sudo -A -v\nsudo -A pacman -Syu --noconfirm --color never\npacman -Syu --noconfirm --color never\n";

#[test]
fn the_login_is_gone_after_pacman_and_nothing_builds() {
    let dir = TestDir::new();
    let output = dir.run();
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        dir.ran(),
        format!("{PACMAN}sudo -k\nflatpak update -y --noninteractive\n")
    );
    assert!(stdout(&output).starts_with(&format!("{AUTH_MARKER}\n")));
    assert!(!stdout(&output).contains(FLATPAK_MARKER));
}

#[test]
fn a_failed_flatpak_is_a_marker_and_no_failure() {
    let dir = TestDir::new();
    dir.fake("flatpak", "exit 1");
    let output = dir.run();
    assert_eq!(output.status.code(), Some(0));
    assert!(stdout(&output).ends_with(&format!("\n{FLATPAK_MARKER}\n")));
}

#[test]
fn a_failed_pacman_ends_the_script_with_its_status() {
    let dir = TestDir::new();
    dir.fake("pacman", "exit 3");
    let output = dir.run();
    assert_eq!(output.status.code(), Some(3));
    assert_eq!(dir.ran(), PACMAN);
}

#[test]
fn a_refused_login_runs_nothing() {
    let dir = TestDir::new();
    dir.fake("sudo", "exit 1");
    let output = dir.run();
    assert_eq!(output.status.code(), Some(AUTH_FAILED));
    assert_eq!(dir.ran(), "sudo -A -v\n");
    assert_eq!(stdout(&output), "");
}
