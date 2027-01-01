//! The notifications of the AUR runs. None of them offers a terminal.

use std::path::Path;

use deskshell_notify::{Post, Urgency};
use deskshell_system::install::{Job, sentence};

use super::desk::Desk;
use crate::updates::{APP_NAME, OWNER};

pub const REVIEW: &str = "review";
pub const BUILD: &str = "aur-build";
/// Before the ID of the result, so an old notification never installs a newer one.
pub const INSTALL: &str = "aur-install:";
/// Before the path of a log, so an old notification still opens the log of its own run.
pub const LOG: &str = "log:";

type Actions = Vec<(String, &'static str)>;

fn post(summary: String, body: String, actions: Actions) -> Post {
    Post {
        owner: OWNER.to_owned(),
        app_name: APP_NAME.to_owned(),
        app_icon: String::from("system-software-update"),
        summary,
        body,
        actions: actions
            .into_iter()
            .map(|(key, label)| (key, label.to_owned()))
            .collect(),
        urgency: Urgency::Normal,
    }
}

fn packages(count: usize) -> &'static str {
    if count == 1 { "package" } else { "packages" }
}

pub fn log_key(log: &Path) -> String {
    format!("{LOG}{}", log.display())
}

fn log_action(job: &Job) -> Option<(String, &'static str)> {
    Some((log_key(job.log.as_deref()?), "Open log"))
}

pub fn not_built(builds: usize) -> Post {
    post(
        format!(
            "{builds} AUR {} not built yet",
            if builds == 1 { "package is" } else { "packages are" }
        ),
        String::from("The update has not closed yet. Start the build when it has."),
        vec![(BUILD.to_owned(), "Build")],
    )
}

// The body of a notification is markup.
fn plain(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn names<'a>(names: impl Iterator<Item = &'a str>) -> String {
    let names: Vec<_> = names.collect();
    format!("{}.", plain(&names.join(", ")))
}

/// A tool that the Install run could not install is the reason of the build that needed it.
fn missing_tools(desk: &Desk, failed: &[String]) -> String {
    let mut tools: Vec<&str> = Vec::new();
    for tool in desk
        .entries
        .iter()
        .filter(|entry| failed.contains(&entry.waiting.base))
        .flat_map(|entry| &entry.needs.tools)
    {
        if !tools.contains(&tool.name.as_str()) {
            tools.push(&tool.name);
        }
    }
    match &tools[..] {
        [] => String::new(),
        [one] => format!(" {} is not installed.", plain(one)),
        several => format!(
            " {} are not installed.",
            plain(&several.join(", "))
        ),
    }
}

fn error_or(job: &Job, other: &str) -> String {
    let error = if job.error.is_empty() { other } else { &job.error };
    plain(&sentence(error))
}

/// None when the review panel offers the install and every package was built.
pub fn built(desk: &Desk, job: &Job, offered: bool) -> Option<Post> {
    let ready = if offered { 0 } else { desk.ready_packages().count() };
    let failure = match &job.failed[..] {
        [] => None,
        [one] => Some(format!("{one} did not build")),
        several => Some(format!(
            "{} AUR packages did not build",
            several.len()
        )),
    };
    if ready > 0 {
        let mut body = names(
            desk.ready_packages()
                .map(|package| package.name.as_str()),
        );
        let mut actions: Actions = desk
            .ready
            .iter()
            .map(|ready| (format!("{INSTALL}{}", ready.id()), "Install"))
            .collect();
        if let Some(failure) = failure {
            body.push(' ');
            body.push_str(&plain(&failure));
            body.push('.');
            body.push_str(&missing_tools(desk, &job.failed));
            actions.extend(log_action(job));
        }
        let are = if ready == 1 { "is" } else { "are" };
        return Some(post(
            format!("{ready} AUR {} {are} ready", packages(ready)),
            body,
            actions,
        ));
    }
    if let Some(summary) = failure {
        let mut body = match &job.failed[..] {
            [_] => error_or(job, "makepkg stopped with an error"),
            several => names(several.iter().map(String::as_str)),
        };
        body.push_str(&missing_tools(desk, &job.failed));
        return Some(post(
            summary,
            body,
            log_action(job).into_iter().collect(),
        ));
    }
    if offered {
        return None;
    }
    let reason =
        if job.error.is_empty() { String::new() } else { format!("{} ", error_or(job, "")) };
    let mut actions = vec![(REVIEW.to_owned(), "Review")];
    actions.extend(log_action(job));
    Some(post(
        String::from("The AUR build stopped"),
        format!("{reason}The packages stay approved."),
        actions,
    ))
}

pub fn installed(job: &Job) -> Post {
    let count = usize::try_from(job.done.unwrap_or(0)).unwrap_or_default();
    let summary = format!("{count} AUR {} updated", packages(count));
    if job.reboot.is_empty() {
        return post(summary, String::new(), Vec::new());
    }
    post(
        summary,
        format!(
            "{} changed. Reboot to finish.",
            plain(&job.reboot.join(", "))
        ),
        vec![(String::from("reboot"), "Reboot")],
    )
}

/// pacman stops at a question, such as a conflict, and the maintainer goes on by hand from there.
pub fn not_installed(job: &Job) -> Post {
    let after = match &job.folder {
        Some(folder) => format!(
            "The built packages stay in {}.",
            plain(&folder.to_string_lossy())
        ),
        None => String::from("The packages stay approved."),
    };
    post(
        String::from("The AUR packages were not installed"),
        format!(
            "{} {after}",
            error_or(job, "pacman stopped with an error")
        ),
        log_action(job).into_iter().collect(),
    )
}
