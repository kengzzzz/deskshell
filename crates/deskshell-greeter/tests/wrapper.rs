//! The greetd wrapper's shell functions, run by `/bin/sh` against fake helpers.

mod support;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use support::TestDir;

fn function(name: &str) -> String {
    let script =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packaging/greetd/deskshell-greeter.sh");
    let text = fs::read_to_string(script).unwrap();
    let start = text
        .find(&format!("\n{name}() {{"))
        .expect("the function")
        + 1;
    let end = start
        + text[start..]
            .find("\n}\n")
            .expect("its end")
        + 3;
    text[start..end].to_owned()
}

fn helper(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn run(script: &str) -> String {
    let output = Command::new("/bin/sh")
        .arg("-c")
        .arg(script)
        .env_clear()
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn statuses(greeter: &Path, times: usize) -> Vec<i32> {
    let script = format!(
        "greeter='{}'\n{}\ni=0\nwhile [ $i -lt {times} ]; do cancel_stale; echo $?; i=$((i + 1)); done\n",
        greeter.display(),
        function("cancel_stale")
    );
    run(&script)
        .lines()
        .map(|line| line.parse().unwrap())
        .collect()
}

#[test]
fn cancel_stale_keeps_the_helpers_status() {
    let dir = TestDir::new();
    // Written before anything runs them, so no fork can hold them open for writing.
    let done = helper(dir.path(), "done", "exit 0");
    let failed = helper(dir.path(), "failed", "exit 3");
    let slow = helper(dir.path(), "slow", "sleep 0.2; exit 0");
    let killed = helper(dir.path(), "killed", "kill -KILL $$");
    // A helper that is done and reaped before the loop looks must still count as done.
    assert_eq!(statuses(&done, 200), vec![0; 200]);
    assert_eq!(statuses(&failed, 20), vec![3; 20]);
    assert_eq!(statuses(&slow, 3), vec![0; 3]);
    assert_eq!(
        statuses(&killed, 3),
        vec![137; 3],
        "a status over 128 from a dead helper ends the wait"
    );
}

/// A fake `/sys/class/drm` with one GPU and two connectors, all disconnected.
fn fake_drm(dir: &Path) -> PathBuf {
    let drm = dir.join("drm");
    for connector in ["card1-DP-3", "card1-HDMI-A-1"] {
        fs::create_dir_all(drm.join(connector)).unwrap();
        fs::write(
            drm.join(connector).join("status"),
            "disconnected\n",
        )
        .unwrap();
    }
    fs::create_dir_all(drm.join("card1")).unwrap();
    fs::create_dir_all(drm.join("renderD128")).unwrap();
    fs::write(drm.join("version"), "drm 1.1.0 20060810\n").unwrap();
    drm
}

/// What `hang_guard` did to the compositor, and how many seconds it slept. `sleep` and
/// `kill` are stubs. DP-3 connects and the greeter gets ready after the given seconds.
fn guard(drm: &Path, connect_at: Option<u32>, ready_at: Option<u32>) -> (Vec<String>, u32) {
    let at = |seconds: Option<u32>| seconds.map_or_else(|| "never".to_owned(), |s| s.to_string());
    let script = format!(
        "drm='{drm}'\nready='{drm}/../ready'\n{connected}\n{guard}\n\
         slept=0\n\
         sleep() {{\n\
             slept=$((slept + $1))\n\
             [ \"$slept\" = {connect} ] && echo connected >\"$drm/card1-DP-3/status\"\n\
             [ \"$slept\" = {ready} ] && : >\"$ready\"\n\
             [ \"$slept\" -ge 1000 ] && {{ echo \"slept $slept\"; exit 0; }}\n\
             return 0\n\
         }}\n\
         kill() {{ echo \"kill $*\"; }}\n\
         hang_guard 42\n\
         echo \"slept $slept\"\n",
        drm = drm.display(),
        connected = function("monitor_connected"),
        guard = function("hang_guard"),
        connect = at(connect_at),
        ready = at(ready_at),
    );
    let output = run(&script);
    let mut kills = Vec::new();
    let mut slept = None;
    for line in output.lines() {
        match line.strip_prefix("slept ") {
            Some(seconds) => slept = Some(seconds.parse().unwrap()),
            None => kills.push(line.to_owned()),
        }
    }
    (kills, slept.expect("the guard ends"))
}

#[test]
fn hang_guard_stops_a_greeter_that_never_shows_on_a_monitor() {
    let dir = TestDir::new();
    let drm = fake_drm(dir.path());
    fs::write(drm.join("card1-DP-3/status"), "connected\n").unwrap();
    assert_eq!(
        guard(&drm, None, None),
        (
            vec!["kill -TERM 42".to_owned(), "kill -KILL 42".to_owned()],
            33
        )
    );
}

#[test]
fn hang_guard_leaves_a_ready_greeter_alone() {
    let dir = TestDir::new();
    let drm = fake_drm(dir.path());
    fs::write(drm.join("card1-DP-3/status"), "connected\n").unwrap();
    assert_eq!(guard(&drm, None, Some(5)), (vec![], 5));
}

#[test]
fn hang_guard_waits_for_a_monitor_that_is_off_at_boot() {
    let dir = TestDir::new();
    let drm = fake_drm(dir.path());
    assert_eq!(
        guard(&drm, None, None),
        (vec![], 1000),
        "no monitor never trips the guard"
    );
    assert_eq!(
        guard(&drm, Some(100), Some(110)),
        (vec![], 110),
        "a monitor that comes on late gets the greeter"
    );
    let dir = TestDir::new();
    let drm = fake_drm(dir.path());
    assert_eq!(
        guard(&drm, Some(100), None),
        (
            vec!["kill -TERM 42".to_owned(), "kill -KILL 42".to_owned()],
            132
        ),
        "the 30 s count only once the monitor connects"
    );
}

#[test]
fn hang_guard_without_connectors_waits() {
    let dir = TestDir::new();
    let drm = dir.path().join("drm");
    fs::create_dir_all(&drm).unwrap();
    assert_eq!(guard(&drm, None, None), (vec![], 1000));
}
