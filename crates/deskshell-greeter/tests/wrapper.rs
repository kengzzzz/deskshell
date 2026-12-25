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

fn run(script: &str) -> (String, String) {
    let output = Command::new("/bin/sh")
        .arg("-c")
        .arg(script)
        .env_clear()
        .output()
        .unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(output.status.success(), "{stderr}");
    (String::from_utf8(output.stdout).unwrap(), stderr)
}

fn statuses(greeter: &Path, times: usize) -> Vec<i32> {
    let script = format!(
        "greeter='{}'\n{}\ni=0\nwhile [ $i -lt {times} ]; do cancel_stale; echo $?; i=$((i + 1)); done\n",
        greeter.display(),
        function("cancel_stale")
    );
    run(&script)
        .0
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

fn fake_drm(dir: &Path) {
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
}

#[derive(Default)]
struct Events {
    connect: Option<u32>,
    ready: Option<u32>,
    gone: Option<u32>,
}

fn guard(dir: &Path, events: &Events) -> (Vec<String>, u32) {
    let at = |seconds: Option<u32>| seconds.map_or_else(|| "never".to_owned(), |s| s.to_string());
    let script = format!(
        "drm='{dir}/drm'\nready='{dir}/ready'\ngone='{dir}/gone'\n{off}\n{guard}\n\
         slept=0\n\
         sleep() {{\n\
             slept=$((slept + $1))\n\
             [ \"$slept\" = {connect} ] && echo connected >\"$drm/card1-DP-3/status\"\n\
             [ \"$slept\" = {ready} ] && : >\"$ready\"\n\
             [ \"$slept\" = {gone} ] && : >\"$gone\"\n\
             [ \"$slept\" -ge 1000 ] && {{ echo \"slept $slept\"; exit 0; }}\n\
             return 0\n\
         }}\n\
         kill() {{\n\
             if [ \"$1\" = -0 ]; then [ ! -e \"$gone\" ]; return; fi\n\
             echo \"kill $*\"\n\
         }}\n\
         hang_guard 42\n\
         echo \"slept $slept\"\n",
        dir = dir.display(),
        off = function("monitors_off"),
        guard = function("hang_guard"),
        connect = at(events.connect),
        ready = at(events.ready),
        gone = at(events.gone),
    );
    let (output, stderr) = run(&script);
    assert_eq!(stderr, "", "nothing reaches the VT");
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

fn stopped(slept: u32) -> (Vec<String>, u32) {
    (
        vec!["kill -TERM 42".to_owned(), "kill -KILL 42".to_owned()],
        slept,
    )
}

#[test]
fn hang_guard_stops_a_greeter_that_never_shows_on_a_monitor() {
    let dir = TestDir::new();
    fake_drm(dir.path());
    fs::write(
        dir.path().join("drm/card1-DP-3/status"),
        "connected\n",
    )
    .unwrap();
    assert_eq!(guard(dir.path(), &Events::default()), stopped(33));
}

#[test]
fn hang_guard_leaves_a_ready_greeter_alone() {
    let dir = TestDir::new();
    fake_drm(dir.path());
    fs::write(
        dir.path().join("drm/card1-DP-3/status"),
        "connected\n",
    )
    .unwrap();
    let events = Events { ready: Some(5), ..Events::default() };
    assert_eq!(guard(dir.path(), &events), (vec![], 5));
}

#[test]
fn hang_guard_waits_for_a_monitor_that_is_off_at_boot() {
    let dir = TestDir::new();
    fake_drm(dir.path());
    assert_eq!(
        guard(dir.path(), &Events::default()),
        (vec![], 1000),
        "no monitor never trips the guard"
    );
    let events = Events { connect: Some(100), ready: Some(110), ..Events::default() };
    assert_eq!(
        guard(dir.path(), &events),
        (vec![], 110),
        "a monitor that comes on late gets the greeter"
    );
    let dir = TestDir::new();
    fake_drm(dir.path());
    let events = Events { connect: Some(100), ..Events::default() };
    assert_eq!(
        guard(dir.path(), &events),
        stopped(132),
        "the 30 s count only once the monitor connects"
    );
}

#[test]
fn hang_guard_counts_unless_a_connector_says_disconnected() {
    let dir = TestDir::new();
    fs::create_dir_all(dir.path().join("drm")).unwrap();
    assert_eq!(
        guard(dir.path(), &Events::default()),
        stopped(33),
        "no connector at all"
    );
    let dir = TestDir::new();
    fake_drm(dir.path());
    fs::write(
        dir.path().join("drm/card1-DP-3/status"),
        "unknown\n",
    )
    .unwrap();
    assert_eq!(
        guard(dir.path(), &Events::default()),
        stopped(33),
        "a connector that cannot tell"
    );
}

#[test]
fn hang_guard_ends_with_its_compositor() {
    let dir = TestDir::new();
    fake_drm(dir.path());
    let events = Events { gone: Some(50), ..Events::default() };
    assert_eq!(guard(dir.path(), &events), (vec![], 50));
}

#[test]
fn the_vt_takes_the_greeters_colour_and_hides_its_cursor() {
    let (output, _) = run(&format!("{}\nblank_vt\n", function("blank_vt")));
    assert_eq!(output, "\x1b]P00d0e14\x1b[?25l\x1b[2J\x1b[H");
    assert!(function("run_greeter").contains("\n    blank_vt\n"));
    let script =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packaging/greetd/deskshell-greeter.sh");
    let prompt = fs::read_to_string(script).unwrap();
    assert!(
        prompt.contains(r"printf '\033[?25h\033[2J"),
        "the retry prompt shows the cursor again"
    );
}
