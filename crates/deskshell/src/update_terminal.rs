//! `deskshell update-terminal`: runs the system update in a terminal, then waits for Enter.

use std::ffi::OsString;
use std::io::{self, BufRead, Write};
use std::process::{Command, ExitCode, ExitStatus};
use std::time::Duration;

use deskshell_system::install::clean_line;

use crate::{EXIT_FAILED, usage_error};

const REFRESH_TIMEOUT: Duration = Duration::from_secs(2);

/// `sudo -k COMMAND` asks every time and stores no login for what runs after it.
const PACMAN: [&str; 3] = ["-k", "pacman", "-Syu"];

pub fn main(args: &[OsString]) -> ExitCode {
    if !args.is_empty() {
        return usage_error(Some(&"update-terminal takes no arguments"));
    }
    let stdin = io::stdin();
    let mut input = stdin.lock();
    let mut out = io::stdout();
    let _ = writeln!(out, "System updates");
    let pending = pending(&crate::services::pacman_config());
    let _ = match &pending {
        Ok(pending) => writeln!(out, "{}", pending.line),
        Err(error) => writeln!(
            out,
            "The update check failed: {}.",
            clean_line(&error.to_string())
        ),
    };
    let _ = write!(out, "Start the update now? [y/N] ");
    let _ = out.flush();
    let mut answer = String::new();
    let _ = input.read_line(&mut answer);
    if !matches!(answer.trim(), "y" | "Y") {
        return ExitCode::SUCCESS;
    }

    // With no official update pending, pacman would ask for the PIN and do nothing.
    let mut done = match &pending {
        Ok(Pending { official: 0, .. }) => true,
        _ => part(&mut out, "pacman", run("sudo", &PACMAN)),
    };
    if let Ok(status) = run("flatpak", &["update", "-y"]) {
        done &= part(&mut out, "Flatpak", Ok(status));
    }
    refresh();
    let end = if done { "Update complete" } else { "The update did not finish" };
    let _ = writeln!(out, "\n{end}. Press Enter to close.");
    let _ = out.flush();
    answer.clear();
    let _ = input.read_line(&mut answer);
    if done { ExitCode::SUCCESS } else { ExitCode::from(EXIT_FAILED) }
}

struct Pending {
    line: String,
    official: usize,
}

fn pending(config: &deskshell_pacman::Config) -> Result<Pending, deskshell_pacman::Error> {
    let report = deskshell_pacman::check(config)?;
    let total = report.updates.len();
    let aur = report
        .updates
        .iter()
        .filter(|update| update.aur)
        .count();
    let official = total - aur;
    let line = line(total, aur, report.aur_error.as_deref());
    Ok(Pending { line, official })
}

fn line(total: usize, aur: usize, aur_error: Option<&str>) -> String {
    let mut line = format!(
        "{total} pending update{}: {} official, {aur} AUR.",
        if total == 1 { "" } else { "s" },
        total - aur,
    );
    if let Some(error) = aur_error {
        line.push_str(&format!(
            " The AUR check failed: {}.",
            clean_line(error)
        ));
    }
    if aur > 0 {
        line.push_str(" The AUR review in the shell updates the AUR packages.");
    }
    line
}

fn run(program: &str, args: &[&str]) -> io::Result<ExitStatus> {
    Command::new(program)
        .args(args)
        .status()
}

/// Says how a part ended, and is true when it ended well.
fn part(out: &mut impl Write, name: &str, result: io::Result<ExitStatus>) -> bool {
    let _ = match &result {
        Ok(status) => writeln!(out, "\n{name}: {}", describe(*status)),
        Err(err) => writeln!(out, "\n{name}: could not start: {err}"),
    };
    result.is_ok_and(|status| status.success())
}

fn describe(status: ExitStatus) -> String {
    match status.code() {
        Some(0) => String::from("done"),
        Some(code) => format!("failed with exit status {code}"),
        None => String::from("stopped by a signal"),
    }
}

fn refresh() {
    let Ok(path) = deskshell_ipc::socket_path() else {
        return;
    };
    if let Err(err) = deskshell_ipc::call(
        &path,
        "status",
        "refreshUpdates",
        &[],
        REFRESH_TIMEOUT,
    ) {
        tracing::debug!(%err, "no shell took the refresh");
    }
}

#[cfg(test)]
mod tests {
    use super::line;

    #[test]
    fn the_line_names_the_review_only_for_aur_updates() {
        assert_eq!(
            line(1, 0, None),
            "1 pending update: 1 official, 0 AUR."
        );
        assert_eq!(
            line(5, 2, None),
            "5 pending updates: 3 official, 2 AUR. The AUR review in the shell updates the AUR packages."
        );
        assert_eq!(
            line(3, 0, Some("no answer")),
            "3 pending updates: 3 official, 0 AUR. The AUR check failed: no answer."
        );
        assert_eq!(
            line(3, 0, Some("no\u{1b}[2J answer")),
            "3 pending updates: 3 official, 0 AUR. The AUR check failed: no\u{fffd}[2J answer."
        );
    }
}
