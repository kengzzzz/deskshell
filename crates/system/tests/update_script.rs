//! The runner's real scripts with fake `sudo`, `pacman`, `paru` and `flatpak` on a `PATH` of their own.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

use deskshell_system::install::parse::{
    AUTH_FAILED, AUTH_MARKER, FLATPAK_MARKER, TOOLS_FAILED_MARKER, TOOLS_MARKER,
};
use deskshell_system::install::runner::{AUR_INSTALL_SCRIPT, CHILD_SCRIPT};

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
        // The script names `sh` alone, and this `PATH` holds nothing but the fakes.
        std::os::unix::fs::symlink("/bin/sh", dir.path.join("bin/sh")).unwrap();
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
        self.run_with(CHILD_SCRIPT, &[])
    }

    fn run_with(&self, script: &str, args: &[&str]) -> Output {
        Command::new("/bin/sh")
            .args(["-c", script, "sh"])
            .args(args)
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

/// The log has one line for each line of the text that the one sudo call carries.
fn calls(dir: &TestDir) -> Vec<String> {
    dir.ran()
        .lines()
        .filter(|line| {
            ["sudo -", "pacman ", "flatpak ", "paru "]
                .iter()
                .any(|name| line.starts_with(name))
        })
        .map(|line| {
            line.split(" -c ")
                .next()
                .unwrap_or_default()
                .to_owned()
        })
        .collect()
}

#[test]
fn build_tools_go_into_the_one_sudo_call_of_the_update() {
    let dir = TestDir::new();
    let output = dir.run_with(CHILD_SCRIPT, &["example-make", "libexample"]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        calls(&dir),
        [
            "sudo -A -v",
            "sudo -A sh",
            "pacman -Syu --noconfirm --color never",
            "pacman -S --asdeps --needed --noconfirm --color never -- example-make libexample",
            "sudo -k",
            "flatpak update -y --noninteractive",
        ]
    );
    let markers: Vec<_> = stdout(&output)
        .lines()
        .filter(|line| line.starts_with("::"))
        .map(str::to_owned)
        .collect();
    assert_eq!(
        markers,
        [AUTH_MARKER, TOOLS_MARKER, ":: Updating Flatpak apps..."]
    );
}

#[test]
fn a_tool_that_fails_is_a_marker_and_no_failure() {
    let dir = TestDir::new();
    dir.fake("pacman", "[ \"$1\" = -Syu ]");
    let output = dir.run_with(CHILD_SCRIPT, &["example-make"]);
    assert_eq!(output.status.code(), Some(0));
    assert!(stdout(&output).contains(&format!(
        "\n{TOOLS_MARKER}\n{TOOLS_FAILED_MARKER}\n"
    )));
    assert_eq!(
        calls(&dir)[4..],
        ["sudo -k", "flatpak update -y --noninteractive"]
    );
}

#[test]
fn a_failed_update_installs_no_tools() {
    let dir = TestDir::new();
    dir.fake("pacman", "exit 3");
    let output = dir.run_with(CHILD_SCRIPT, &["example-make"]);
    assert_eq!(output.status.code(), Some(3));
    assert_eq!(
        calls(&dir),
        ["sudo -A -v", "sudo -A sh", "pacman -Syu --noconfirm --color never"]
    );
    assert!(!stdout(&output).contains(TOOLS_MARKER));
}

/// The names reach pacman as arguments, so none is read as a part of the script.
#[test]
fn package_files_are_arguments_and_never_text() {
    let dir = TestDir::new();
    dir.fake(
        "pacman",
        "for file; do echo \"[$file]\"; done; exit 0",
    );
    let odd = "/tmp/a b;$(echo x)/example-tool-2.0-1-any.pkg.tar.zst";
    let plain = "/tmp/example-theme-1-1-any.pkg.tar.zst";
    let output = dir.run_with(AUR_INSTALL_SCRIPT, &[odd, plain]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        stdout(&output),
        format!(
            "{AUTH_MARKER}\n[-U]\n[--noconfirm]\n[--color]\n[never]\n[--]\n[{odd}]\n[{plain}]\n"
        )
    );
    assert_eq!(
        dir.ran(),
        format!(
            "sudo -A -v\nsudo -A pacman -U --noconfirm --color never -- {odd} {plain}\npacman -U --noconfirm --color never -- {odd} {plain}\nsudo -k\n"
        )
    );
}

#[test]
fn a_failed_aur_install_keeps_its_status_and_drops_the_login() {
    let dir = TestDir::new();
    dir.fake("pacman", "exit 1");
    let output = dir.run_with(AUR_INSTALL_SCRIPT, &["/tmp/x.pkg.tar.zst"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(dir.ran().ends_with("\nsudo -k\n"));

    let dir = TestDir::new();
    dir.fake("sudo", "exit 1");
    let output = dir.run_with(AUR_INSTALL_SCRIPT, &["/tmp/x.pkg.tar.zst"]);
    assert_eq!(output.status.code(), Some(AUTH_FAILED));
    assert_eq!(dir.ran(), "sudo -A -v\n");
}
