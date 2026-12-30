//! The notifications of the AUR runs. None of them offers a terminal.

use std::path::Path;

use deskshell_notify::{Post, Urgency};

use super::desk::{Desk, Entry};
use crate::updates::{APP_NAME, OWNER};

pub const REVIEW: &str = "review";
pub const BUILD: &str = "aur-build";
pub const INSTALL: &str = "aur-install";
/// Before the file name of a log, so an old notification still opens the log of its own run.
pub const LOG: &str = "log:";

pub const INSTALL_LOG: &str = "aur-install.log";

fn post(summary: String, body: String, actions: Vec<(String, &'static str)>) -> Post {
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

pub fn build_log(base: &str) -> String {
    format!("aur-build-{base}.log")
}

fn log_action(file: &str) -> (String, &'static str) {
    (format!("{LOG}{file}"), "Open log")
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
fn missing_tools(failed: &[&Entry]) -> String {
    let mut tools: Vec<&str> = Vec::new();
    for tool in failed
        .iter()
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

/// None when the PIN sheet opens and every package was built.
pub fn built(desk: &Desk, failed: &[&Entry], error: &str, sheet_opens: bool) -> Option<Post> {
    let ready = if sheet_opens { 0 } else { desk.ready_packages().count() };
    let failure = match failed {
        [] => None,
        [one] => Some(format!("{} did not build", one.waiting.base)),
        several => Some(format!(
            "{} AUR packages did not build",
            several.len()
        )),
    };
    let log = failed
        .first()
        .map(|entry| log_action(&build_log(&entry.waiting.base)));
    if ready > 0 {
        let mut body = names(
            desk.ready_packages()
                .map(|package| package.name.as_str()),
        );
        if let Some(failure) = failure {
            body.push(' ');
            body.push_str(&plain(&failure));
            body.push('.');
            body.push_str(&missing_tools(failed));
        }
        let mut actions = vec![(INSTALL.to_owned(), "Install")];
        actions.extend(log);
        let are = if ready == 1 { "is" } else { "are" };
        return Some(post(
            format!("{ready} AUR {} {are} ready", packages(ready)),
            body,
            actions,
        ));
    }
    if let Some(summary) = failure {
        let mut body = match failed {
            [one] => plain(one.error.as_deref().unwrap_or_default()),
            several => names(
                several
                    .iter()
                    .map(|entry| entry.waiting.base.as_str()),
            ),
        };
        body.push_str(&missing_tools(failed));
        return Some(post(summary, body, log.into_iter().collect()));
    }
    if sheet_opens {
        return None;
    }
    let reason = if error.is_empty() { String::new() } else { format!("{}. ", plain(error)) };
    Some(post(
        String::from("The AUR build stopped"),
        format!("{reason}The packages stay approved."),
        vec![(REVIEW.to_owned(), "Review")],
    ))
}

pub fn installed(done: i64) -> Post {
    let count = usize::try_from(done).unwrap_or_default();
    post(
        format!("{count} AUR {} updated", packages(count)),
        String::new(),
        Vec::new(),
    )
}

/// The one folder that holds every built package.
fn folder(desk: &Desk) -> Option<&Path> {
    let mut files = desk
        .ready_packages()
        .map(|package| package.file.as_path());
    let first = files.next()?.parent()?;
    files.try_fold(first, |folder, file| {
        folder
            .ancestors()
            .find(|folder| file.starts_with(folder))
    })
}

/// pacman stops at a question, such as a conflict, and the maintainer goes on by hand from there.
pub fn not_installed(desk: &Desk, error: &str) -> Post {
    let error = if error.is_empty() { "pacman stopped with an error" } else { error };
    let after = match folder(desk) {
        Some(folder) => format!(
            "The built packages stay in {}.",
            plain(&folder.to_string_lossy())
        ),
        None => String::from("The packages stay approved."),
    };
    post(
        String::from("The AUR packages were not installed"),
        format!("{}. {after}", plain(error.trim_end_matches('.'))),
        vec![log_action(INSTALL_LOG)],
    )
}
