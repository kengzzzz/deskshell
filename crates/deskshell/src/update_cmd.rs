//! `deskshell update-run` and `deskshell update-askpass`: the update runner and sudo's askpass.

use std::env;
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use deskshell_system::install::askpass;
use deskshell_system::install::aur::Places;
use deskshell_system::install::fake::{self, Scenario};
use deskshell_system::install::launch::{Launch, parse_base};
use deskshell_system::install::runner::{self, Bus, ChildScript, LINGER, PIN_TIMEOUT, SOCKET_ENV};
use tracing_subscriber::EnvFilter;

use crate::{EXIT_FAILED, fail, usage_error};

/// Both subcommands turn core dumps off before anything else, so no crash writes a PIN to disk.
pub(crate) fn main(args: &[OsString]) -> ExitCode {
    if let Err(err) = runner::no_core_dumps() {
        return fail(
            EXIT_FAILED,
            &format!("deskshell: cannot turn core dumps off: {err}"),
        );
    }
    match args.split_first() {
        Some((name, rest)) if name == "update-run" => match rest {
            [flag, scenario, args @ ..] if flag == fake::CHILD_ARG => fake_child(scenario, args),
            _ => run(rest),
        },
        Some((_, rest)) => ask(rest),
        None => usage_error(None),
    }
}

fn fake_child(scenario: &OsString, args: &[OsString]) -> ExitCode {
    match scenario
        .to_str()
        .and_then(Scenario::parse)
    {
        Some(scenario) => ExitCode::from(fake::child(scenario, args)),
        None => usage_error(Some(&"not a fake scenario")),
    }
}

#[derive(Debug, PartialEq, Eq)]
struct RunArgs {
    id: String,
    launch: Launch,
    child: ChildScript,
    pin_timeout: Option<Duration>,
    linger: Option<Duration>,
}

fn millis(value: Option<&OsString>, option: &str) -> Result<Duration, String> {
    value
        .and_then(|value| value.to_str())
        .and_then(|value| value.parse().ok())
        .map(Duration::from_millis)
        .ok_or_else(|| format!("{option} needs a number of milliseconds"))
}

fn text<'a>(value: Option<&'a OsString>, needs: &str) -> Result<&'a str, String> {
    value
        .and_then(|value| value.to_str())
        .ok_or_else(|| needs.to_owned())
}

/// `--tools` and `--aur-build` take the rest of the line.
fn parse_run(args: &[OsString]) -> Result<RunArgs, String> {
    let (mut id, mut total, mut child) = (None, None, ChildScript::Real);
    let (mut tools, mut bases, mut ready) = (None, None, None);
    let (mut pin_timeout, mut linger) = (None, None);
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--id") => {
                const NEEDS: &str = "--id needs a run id of digits";
                let value = text(args.next(), NEEDS)?;
                if !runner::valid_run_id(value) {
                    return Err(NEEDS.to_owned());
                }
                id = Some(value.to_owned());
            }
            Some("--total") => {
                const NEEDS: &str = "--total needs a count";
                let value = text(args.next(), NEEDS)?;
                total = Some(
                    value
                        .parse::<u32>()
                        .map_err(|_| NEEDS)?,
                );
            }
            Some("--tools") => {
                let names: Result<Vec<_>, _> = args
                    .by_ref()
                    .map(|name| text(Some(name), "--tools needs package names").map(str::to_owned))
                    .collect();
                tools = Some(names?);
            }
            Some("--aur-build") => {
                let named: Option<Vec<_>> = args
                    .by_ref()
                    .map(|arg| arg.to_str().and_then(parse_base))
                    .collect();
                bases = Some(
                    named
                        .filter(|bases| !bases.is_empty())
                        .ok_or("--aur-build needs BASE=DIGEST")?,
                );
            }
            Some("--aur-install") => {
                const NEEDS: &str = "--aur-install needs the id of ready.json";
                ready = Some(
                    text(args.next(), NEEDS)?
                        .parse()
                        .map_err(|_| NEEDS)?,
                );
            }
            Some("--test-fake") => {
                child = ChildScript::Fake(
                    args.next()
                        .and_then(|name| name.to_str())
                        .and_then(Scenario::parse)
                        .ok_or(
                            "--test-fake needs a scenario: ok, late-auth, pkg-fail, flatpak-fail, tools-fail or long-lines",
                        )?,
                );
            }
            Some("--test-pin-timeout-ms") => {
                pin_timeout = Some(millis(args.next(), "--test-pin-timeout-ms")?);
            }
            Some("--test-linger-ms") => linger = Some(millis(args.next(), "--test-linger-ms")?),
            _ => {
                return Err(format!(
                    "unknown argument: {}",
                    arg.to_string_lossy()
                ));
            }
        }
    }
    let launch = match (total, tools, bases, ready) {
        (Some(total), tools, None, None) => {
            Launch::Install { total, tools: tools.unwrap_or_default() }
        }
        (None, None, Some(bases), None) => Launch::AurBuild { bases },
        (Some(total), None, None, Some(id)) => Launch::AurInstall { id, total },
        _ => return Err(String::from("update-run needs one kind of run")),
    };
    let id = id.ok_or("update-run needs --id")?;
    Ok(RunArgs { id, launch, child, pin_timeout, linger })
}

/// The approvals, the build folders and pacman's database.
fn places(state: Option<&OsStr>, cache: Option<&OsStr>, home: &OsStr) -> Places {
    let under = |dir: Option<&OsStr>, default: &str, ours: &str| {
        dir.filter(|dir| !dir.is_empty())
            .map_or_else(|| Path::new(home).join(default), PathBuf::from)
            .join(ours)
    };
    Places {
        state: under(state, ".local/state", "deskshell/aur"),
        builds: under(cache, ".cache", "deskshell/aur-build"),
        db: PathBuf::from("/var/lib/pacman"),
        pacman: PathBuf::from("/usr/bin/pacman"),
        gpg: PathBuf::from("/usr/bin/gpg"),
    }
}

pub(crate) fn init_logging() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let subscriber = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false)
        .with_writer(io::stderr)
        .finish();
    let _ = tracing::subscriber::set_global_default(subscriber);
}

fn new_runtime() -> io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
}

fn run(args: &[OsString]) -> ExitCode {
    let args = match parse_run(args) {
        Ok(args) => args,
        Err(message) => return usage_error(Some(&message)),
    };
    let Some(dir) = crate::updates::runtime_dir(env::var_os("XDG_RUNTIME_DIR").as_deref()) else {
        return fail(
            EXIT_FAILED,
            &"deskshell update-run: XDG_RUNTIME_DIR is not set",
        );
    };
    init_logging();
    let log = crate::updates::log_path();
    let config = runner::Config {
        run_id: args.id,
        launch: args.launch,
        // The fake child runs outside the unit, where a real build must not be stopped.
        bus: if args.child == ChildScript::Real { Bus::Session } else { Bus::None },
        child: args.child,
        dir,
        logs: log.parent().unwrap_or(&log).to_owned(),
        places: places(
            env::var_os("XDG_STATE_HOME").as_deref(),
            env::var_os("XDG_CACHE_HOME").as_deref(),
            &env::var_os("HOME").unwrap_or_default(),
        ),
        pin_timeout: args.pin_timeout.unwrap_or(PIN_TIMEOUT),
        linger: args.linger.unwrap_or(LINGER),
        modules: PathBuf::from("/usr/lib/modules"),
    };
    let runtime = match new_runtime() {
        Ok(runtime) => runtime,
        Err(err) => {
            return fail(
                EXIT_FAILED,
                &format!("deskshell update-run: {err}"),
            );
        }
    };
    let code = runtime.block_on(runner::run(config));
    runtime.shutdown_background();
    ExitCode::from(code)
}

fn ask(args: &[OsString]) -> ExitCode {
    let prompt = args
        .first()
        .map(|prompt| prompt.to_string_lossy())
        .unwrap_or_default();
    let Some(socket) = env::var_os(SOCKET_ENV).filter(|socket| !socket.is_empty()) else {
        return fail(
            EXIT_FAILED,
            &format!("deskshell update-askpass: {SOCKET_ENV} is not set"),
        );
    };
    let runtime = match new_runtime() {
        Ok(runtime) => runtime,
        Err(err) => {
            return fail(
                EXIT_FAILED,
                &format!("deskshell update-askpass: {err}"),
            );
        }
    };
    let answer = runtime.block_on(askpass::ask(
        Path::new(&socket),
        &prompt,
        askpass::LIMIT,
    ));
    runtime.shutdown_background();
    let pin = match answer {
        Ok(pin) => pin,
        Err(err) => {
            return fail(
                EXIT_FAILED,
                &format!("deskshell update-askpass: {err}"),
            );
        }
    };
    let line = askpass::output_line(&pin);
    drop(pin);
    // One write straight to the fd: std's stdout would keep a copy in its buffer.
    match rustix::io::write(io::stdout(), &line) {
        Ok(written) if written == line.len() => ExitCode::SUCCESS,
        _ => ExitCode::from(EXIT_FAILED),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter()
            .map(OsString::from)
            .collect()
    }

    #[test]
    fn run_arguments() {
        assert_eq!(
            parse_run(&args(&["--id", "1763000000000", "--total", "3"])),
            Ok(RunArgs {
                id: String::from("1763000000000"),
                launch: Launch::Install { total: 3, tools: Vec::new() },
                child: ChildScript::Real,
                pin_timeout: None,
                linger: None,
            })
        );
        assert_eq!(
            parse_run(&args(&[
                "--test-fake",
                "late-auth",
                "--test-pin-timeout-ms",
                "300",
                "--test-linger-ms",
                "50",
                "--total",
                "0",
                "--id",
                "5",
            ])),
            Ok(RunArgs {
                id: String::from("5"),
                launch: Launch::Install { total: 0, tools: Vec::new() },
                child: ChildScript::Fake(Scenario::LateAuth),
                pin_timeout: Some(Duration::from_millis(300)),
                linger: Some(Duration::from_millis(50)),
            })
        );
    }

    #[test]
    fn each_kind_of_launch_reads_back() {
        let digest = "0123456789abcdef"
            .repeat(4)
            .parse()
            .unwrap();
        for launch in [
            Launch::Install { total: 4, tools: Vec::new() },
            Launch::Install {
                total: 0,
                tools: vec![String::from("example-make"), String::from("libexample+1")],
            },
            Launch::AurBuild {
                bases: vec![
                    (String::from("example-tool"), digest),
                    (String::from("example-theme-git"), digest),
                ],
            },
            Launch::AurInstall { id: digest, total: 2 },
        ] {
            let mut line = args(&["--id", "7", "--test-fake", "ok"]);
            line.extend(
                launch
                    .args()
                    .into_iter()
                    .map(OsString::from),
            );
            assert_eq!(parse_run(&line).unwrap().launch, launch);
        }
    }

    #[test]
    fn the_places_follow_the_xdg_dirs() {
        let set = places(
            Some(OsStr::new("/s")),
            Some(OsStr::new("/c")),
            OsStr::new("/home/user"),
        );
        assert_eq!(set.state, Path::new("/s/deskshell/aur"));
        assert_eq!(set.builds, Path::new("/c/deskshell/aur-build"));
        let unset = places(
            Some(OsStr::new("")),
            None,
            OsStr::new("/home/user"),
        );
        assert_eq!(
            unset.state,
            Path::new("/home/user/.local/state/deskshell/aur")
        );
        assert_eq!(
            unset.builds,
            Path::new("/home/user/.cache/deskshell/aur-build")
        );
    }

    #[test]
    fn bad_run_arguments_run_nothing() {
        const DIGEST: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let base = format!("example-tool={DIGEST}");
        let outside = format!("../x={DIGEST}");
        for bad in [
            &["--id", "1"][..],
            &["--total", "1"],
            &["--id", "../x", "--total", "1"],
            &["--id", "1", "--total", "-1"],
            &["--id", "1", "--total", "1", "--bogus"],
            &["--id", "1", "--total", "1", "--test-child", "/tmp/x/child.sh"],
            &["--id", "1", "--total", "1", "--test-askpass", "/tmp/a"],
            &["--id", "1", "--total", "1", "--test-fake", "/usr/bin/sudo"],
            &["--id", "1", "--total", "1", "--test-fake"],
            &["--id", "1", "--total", "1", "--test-linger-ms", "x"],
            &["--id", "1", "--aur-build"],
            &["--id", "1", "--aur-build", "example-tool"],
            &["--id", "1", "--aur-build", &base, "--bogus"],
            &["--id", "1", "--aur-build", &outside],
            &["--id", "1", "--total", "1", "--aur-build", &base],
            &["--id", "1", "--aur-install", DIGEST],
            &["--id", "1", "--total", "1", "--aur-install", "12"],
            &["--id", "1", "--total", "1", "--aur-install", DIGEST, "--tools", "example-make"],
        ] {
            assert!(parse_run(&args(bad)).is_err(), "{bad:?}");
        }
    }
}
