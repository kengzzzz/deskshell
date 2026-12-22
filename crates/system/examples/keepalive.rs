//! Runs the GPU keepalive helper on this GPU through the shell's supervisor, with a pause and a resume.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use deskshell_hypr::{Address, State, Window};
use deskshell_system::keepalive::{self, Config};
use tokio::sync::watch;

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let Some(binary) = args.next().map(PathBuf::from) else {
        eprintln!(
            "usage: cargo run -p deskshell-system --example keepalive -- <deskshell binary> [seconds]"
        );
        return ExitCode::FAILURE;
    };
    let seconds: u64 = args
        .next()
        .and_then(|seconds| seconds.to_str()?.parse().ok())
        .unwrap_or(10)
        .min(30);
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(err) => {
            eprintln!("cannot start the runtime: {err}");
            return ExitCode::FAILURE;
        }
    };
    if runtime.block_on(run(binary, Duration::from_secs(seconds))) {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// Returns whether the helper started and stopped as it should.
async fn run(binary: PathBuf, length: Duration) -> bool {
    let started = Instant::now();
    let say = |what: &str| {
        println!(
            "[{:7.1} ms] {what}",
            started.elapsed().as_secs_f64() * 1000.0
        )
    };
    let game = Window {
        address: Address(1),
        class: String::from("steam_app_1"),
        initial_class: String::from("steam_app_1"),
        ..Window::default()
    };
    // This process stands in for a window of this user outside every game.
    let other = Window {
        address: Address(2),
        pid: i64::from(std::process::id()),
        class: String::from("terminal"),
        initial_class: String::from("terminal"),
        ..Window::default()
    };
    let (focus, focus_rx) = watch::channel(State {
        connected: true,
        active_window: Some(game.address),
        windows: vec![game, other],
        ..State::default()
    });
    let mut config = Config::subcommand(Some(focus_rx));
    config.program = binary;
    let grace = config.grace;
    let (running, game_rx) = watch::channel(false);
    let task = tokio::spawn(keepalive::supervise(
        config,
        game_rx,
        PathBuf::from("/proc"),
    ));

    say("the game starts");
    running.send_replace(true);
    let Some(helper) = until(START_WAIT, child).await else {
        say("no helper started");
        return false;
    };
    say(&format!("helper {helper} runs"));
    let third = length / 3;
    tokio::time::sleep(third).await;
    let mut ran = alive(helper);
    say("the game loses the focus");
    focus.send_modify(|state| state.active_window = Some(Address(2)));
    tokio::time::sleep(third).await;
    ran &= alive(helper);
    say("the game has the focus again");
    focus.send_modify(|state| state.active_window = Some(Address(1)));
    tokio::time::sleep(third).await;
    ran &= alive(helper);
    if !ran {
        say("the helper ended before the game");
    }

    say("the game ends");
    let stop = Instant::now();
    running.send_replace(false);
    let gone = until(grace, || (!alive(helper)).then_some(())).await;
    drop(running);
    let ended = matches!(
        tokio::time::timeout(STOP_WAIT, task).await,
        Ok(Ok(()))
    );
    if !ended {
        say("the supervisor did not end as it should");
    }
    match gone {
        Some(()) => say(&format!(
            "the helper is gone {:.1} ms after the game ended",
            stop.elapsed().as_secs_f64() * 1000.0
        )),
        None => say("the helper did not stop before its SIGKILL"),
    }
    ran && gone.is_some() && ended
}

const START_WAIT: Duration = Duration::from_secs(3);
const STOP_WAIT: Duration = Duration::from_secs(3);

async fn until<T>(within: Duration, mut found: impl FnMut() -> Option<T>) -> Option<T> {
    let deadline = Instant::now() + within;
    loop {
        if let Some(found) = found() {
            return Some(found);
        }
        if Instant::now() >= deadline {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// The runtime has one thread, which spawns the helper, so its child list holds the helper.
fn child() -> Option<u32> {
    let me = std::process::id();
    fs::read_to_string(format!("/proc/{me}/task/{me}/children"))
        .ok()?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

/// Running and still this process's child, so a reused pid counts as gone.
fn alive(pid: u32) -> bool {
    let Ok(stat) = fs::read_to_string(
        Path::new("/proc")
            .join(pid.to_string())
            .join("stat"),
    ) else {
        return false;
    };
    let mut fields = stat
        .rsplit_once(')')
        .map(|(_, rest)| rest.split_whitespace())
        .into_iter()
        .flatten();
    let state = fields.next();
    let parent = fields
        .next()
        .and_then(|parent| parent.parse::<u32>().ok());
    state != Some("Z") && parent == Some(std::process::id())
}
