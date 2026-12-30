//! `deskshell update-terminal` with fake `sudo` and `flatpak` on a `PATH` of their own.

#[path = "common/script.rs"]
mod script;

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command as Process, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use deskshell_ipc::{Command, Reply, SOCKET_NAME, Server, Status};
use tokio::sync::oneshot;

/// Socket paths must stay under 108 bytes.
struct TestDir {
    path: PathBuf,
}

impl TestDir {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = PathBuf::from(format!("/tmp/dsh-upt-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(path.join("bin")).unwrap();
        fs::create_dir_all(path.join("db/local")).unwrap();
        fs::write(
            path.join("pacman.conf"),
            format!("[options]\nDBPath = {}/db/\n", path.display()),
        )
        .unwrap();
        Self { path }
    }

    fn fake(&self, name: &str, code: i32) {
        let path = self.path.join("bin").join(name);
        script::write(
            &path,
            &format!(
                "#!/bin/sh\necho \"{name} $*\" >> '{}'\nexit {code}\n",
                self.log().display()
            ),
            0o755,
        );
    }

    /// What waits is then unknown, so every part runs.
    fn fail_the_check(&self) {
        fs::remove_file(self.path.join("pacman.conf")).unwrap();
    }

    fn log(&self) -> PathBuf {
        self.path.join("ran.log")
    }

    fn ran(&self) -> String {
        fs::read_to_string(self.log()).unwrap_or_default()
    }

    fn run(&self, input: &str) -> Output {
        let mut process = Process::new(env!("CARGO_BIN_EXE_deskshell"));
        process.env_clear();
        let mut child = process
            .arg("update-terminal")
            .env("PATH", self.path.join("bin"))
            .env("HOME", &self.path)
            .env("XDG_RUNTIME_DIR", &self.path)
            .env("XDG_CACHE_HOME", self.path.join("cache"))
            .env(
                "DESKSHELL_PACMAN_CONF",
                self.path.join("pacman.conf"),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("run deskshell");
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

struct Shell {
    stop: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Shell {
    fn recording(path: &Path) -> (Self, mpsc::Receiver<Command>) {
        let server = Server::bind(path).expect("bind");
        let (stop, mut stopped) = oneshot::channel();
        let (tx, rx) = mpsc::channel();
        let thread = thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async move {
                let mut requests = server.spawn(Duration::from_secs(2));
                loop {
                    tokio::select! {
                        request = requests.recv() => match request {
                            Some(request) => {
                                let _ = tx.send(request.command.clone());
                                request.reply(Reply::Unit);
                            }
                            None => break,
                        },
                        _ = &mut stopped => break,
                    }
                }
            });
        });
        (
            Self { stop: Some(stop), thread: Some(thread) },
            rx,
        )
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

const HEADER: &str =
    "System updates\n0 pending updates: 0 official, 0 AUR.\nStart the update now? [y/N] ";

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn after_the_question(output: &Output) -> String {
    let text = stdout(output);
    let (_, rest) = text
        .split_once("[y/N] ")
        .expect("the question");
    rest.to_owned()
}

#[test]
fn no_runs_nothing() {
    let dir = TestDir::new();
    dir.fake("flatpak", 0);
    let (_shell, commands) = Shell::recording(&dir.path.join(SOCKET_NAME));
    for input in ["n\n", "\n", "yes\n", ""] {
        let output = dir.run(input);
        assert_eq!(stdout(&output), HEADER, "{input:?}");
        assert_eq!(output.status.code(), Some(0));
    }
    assert_eq!(dir.ran(), "");
    assert!(commands.try_recv().is_err(), "no refresh");
}

const SUDO: &str = "sudo -k pacman -Syu\n";
const FLATPAK: &str = "flatpak update -y\n";

/// Any AUR helper that is there must stay unused.
fn with_helpers() -> TestDir {
    let dir = TestDir::new();
    for name in ["paru", "yay", "makepkg", "git"] {
        dir.fake(name, 0);
    }
    dir
}

#[test]
fn only_what_is_pending_asks_for_the_pin() {
    let dir = with_helpers();
    for name in ["sudo", "flatpak"] {
        dir.fake(name, 0);
    }
    let (_shell, commands) = Shell::recording(&dir.path.join(SOCKET_NAME));
    let output = dir.run("Y\n\n");
    assert_eq!(
        stdout(&output),
        format!("{HEADER}\nFlatpak: done\n\nUpdate complete. Press Enter to close.\n")
    );
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(dir.ran(), FLATPAK);
    assert_eq!(
        commands
            .recv_timeout(Duration::from_secs(2))
            .unwrap(),
        Command::Status(Status::RefreshUpdates)
    );
}

#[test]
fn it_is_pacman_and_flatpak_only() {
    let dir = with_helpers();
    dir.fail_the_check();
    for name in ["sudo", "flatpak"] {
        dir.fake(name, 0);
    }
    let output = dir.run("y\n\n");
    assert_eq!(
        after_the_question(&output),
        "\npacman: done\n\nFlatpak: done\n\n\
         Update complete. Press Enter to close.\n"
    );
    assert_eq!(dir.ran(), format!("{SUDO}{FLATPAK}"));
}

#[test]
fn a_failed_part_is_no_complete_update() {
    for (sudo, flatpak, texts) in [
        (0, 1, ["done", "failed with exit status 1"]),
        (1, 0, ["failed with exit status 1", "done"]),
    ] {
        let dir = TestDir::new();
        dir.fail_the_check();
        dir.fake("sudo", sudo);
        dir.fake("flatpak", flatpak);
        let output = dir.run("y\n\n");
        assert_eq!(
            after_the_question(&output),
            format!(
                "\npacman: {}\n\nFlatpak: {}\n\n\
                 The update did not finish. Press Enter to close.\n",
                texts[0], texts[1]
            )
        );
        assert_eq!(output.status.code(), Some(1));
    }
}

#[test]
fn no_flatpak_is_no_failure() {
    let dir = TestDir::new();
    let output = dir.run("y\n\n");
    assert_eq!(
        stdout(&output),
        format!("{HEADER}\nUpdate complete. Press Enter to close.\n")
    );
    assert_eq!(output.status.code(), Some(0));
}

fn sources(dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, found);
        } else if path
            .extension()
            .is_some_and(|ext| ext == "rs")
        {
            found.push(path);
        }
    }
}

#[test]
fn no_code_names_an_aur_helper() {
    let mut found = Vec::new();
    sources(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut found,
    );
    assert!(found.len() > 50);
    for path in found {
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("paru"), "{}", path.display());
    }
}

#[test]
fn a_failed_check_still_asks() {
    let dir = TestDir::new();
    fs::remove_file(dir.path.join("pacman.conf")).unwrap();
    let output = dir.run("n\n");
    let out = stdout(&output);
    assert!(
        out.starts_with("System updates\nThe update check failed: pacman.conf: cannot read "),
        "{out}"
    );
    assert!(
        out.ends_with("Start the update now? [y/N] "),
        "{out}"
    );
}

#[test]
fn arguments_are_refused() {
    let dir = TestDir::new();
    let output = Process::new(env!("CARGO_BIN_EXE_deskshell"))
        .args(["update-terminal", "now"])
        .env_clear()
        .env("PATH", dir.path.join("bin"))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&output.stderr).starts_with("update-terminal takes no arguments\n")
    );
    assert_eq!(dir.ran(), "");
}
