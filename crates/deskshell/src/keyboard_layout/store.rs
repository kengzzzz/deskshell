//! The file that carries the layouts over a restart of the shell.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;

use deskshell_hypr::Address;
use serde::{Deserialize, Serialize};
use tracing::warn;

use super::memory::Saved;
use crate::panels::Panel;

#[derive(Serialize, Deserialize)]
struct File {
    /// Window addresses mean nothing to another Hyprland.
    instance: String,
    layouts: String,
    windows: BTreeMap<String, u32>,
    panels: BTreeMap<String, u32>,
}

pub fn load(path: &Path, instance: &str) -> Option<(String, Saved)> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return None,
        Err(err) => {
            warn!(file = %path.display(), %err, "cannot read the keyboard layouts");
            return None;
        }
    };
    let file: File = match serde_json::from_str(&text) {
        Ok(file) => file,
        Err(err) => {
            warn!(file = %path.display(), %err, "bad keyboard layout file, starting empty");
            return None;
        }
    };
    if file.instance != instance {
        return None;
    }
    let windows = file
        .windows
        .iter()
        .filter_map(|(address, &layout)| Some((Address::parse(address)?, layout)))
        .collect();
    let panels = Panel::ALL
        .into_iter()
        .filter_map(|panel| Some((panel, *file.panels.get(panel.title())?)))
        .collect();
    Some((file.layouts, Saved { windows, panels }))
}

pub fn save(path: &Path, instance: &str, layouts: &str, saved: &Saved) -> io::Result<()> {
    let file = File {
        instance: instance.to_owned(),
        layouts: layouts.to_owned(),
        windows: saved
            .windows
            .iter()
            .map(|(address, &layout)| (address.to_string(), layout))
            .collect(),
        panels: saved
            .panels
            .iter()
            .map(|&(panel, layout)| (panel.title().to_owned(), layout))
            .collect(),
    };
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let new = path.with_extension("json.new");
    fs::write(&new, serde_json::to_vec(&file)?)?;
    fs::rename(&new, path)
}
