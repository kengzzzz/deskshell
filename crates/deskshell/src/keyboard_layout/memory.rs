//! The layout of each window and panel, and what one look at the keyboards changes.

use std::collections::BTreeMap;

use deskshell_hypr::{Address, Keyboard};

use super::{Holder, Prompt};
use crate::panels::Panel;

/// Parts of the names of keyboards that nobody types text on, and of virtual ones, whose own
/// program decides what they type.
const SKIPPED: [&str; 7] = [
    "hl-virtual-keyboard",
    "yubikey",
    "power-button",
    "sleep-button",
    "video-bus",
    "consumer-control",
    "system-control",
];

/// Windows and panels in a layout other than 0.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Saved {
    pub windows: BTreeMap<Address, u32>,
    pub panels: Vec<(Panel, u32)>,
}

impl Saved {
    fn window(&self, address: Address) -> u32 {
        self.windows
            .get(&address)
            .copied()
            .unwrap_or(0)
    }

    fn panel(&self, panel: Panel) -> u32 {
        self.panels
            .iter()
            .find(|(known, _)| *known == panel)
            .map_or(0, |&(_, layout)| layout)
    }

    fn set_window(&mut self, address: Address, layout: u32) {
        if layout == 0 {
            self.windows.remove(&address);
        } else {
            self.windows.insert(address, layout);
        }
    }

    fn set_panel(&mut self, panel: Panel, layout: u32) {
        self.panels
            .retain(|(known, _)| *known != panel);
        if layout != 0 {
            self.panels.push((panel, layout));
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Owner {
    None,
    Window(Address),
    Typing(Panel),
    Pin,
    Password(Prompt),
    Other,
}

/// What Hyprland says in one batch, for an unlocked session.
#[derive(Clone, Copy)]
pub struct Look<'a> {
    pub window: Option<Address>,
    pub keyboards: &'a [Keyboard],
    /// Asked only about a keyboard that went to layout 0, where each one starts.
    pub just_plugged: &'a dyn Fn(&str) -> bool,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Cause<'a> {
    /// The keyboards may differ for reasons other than the user, such as an unlock or a reload.
    pub reapply: bool,
    /// The keyboard of the last layout event.
    pub named: Option<&'a str>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Step {
    pub layout: u32,
    /// The keyboards to move to `layout`, in this order.
    pub switch: Vec<(Address, String)>,
    pub save: bool,
}

#[derive(Debug)]
pub struct Memory {
    /// The `kb_layout` list that the saved numbers belong to.
    layouts: String,
    saved: Saved,
    /// Nothing is known about this session yet.
    fresh: bool,
    owner: Option<Owner>,
    applied: u32,
    known: Vec<Address>,
    /// Keyboards that Hyprland would not switch. Left alone, or they would look switched each time.
    refused: Vec<Address>,
}

impl Memory {
    pub fn new(stored: Option<(String, Saved)>) -> Self {
        let fresh = stored.is_none();
        let (layouts, saved) = stored.unwrap_or_default();
        Self {
            layouts,
            saved,
            fresh,
            owner: None,
            applied: 0,
            known: Vec::new(),
            refused: Vec::new(),
        }
    }

    pub fn layouts(&self) -> &str {
        &self.layouts
    }

    pub fn saved(&self) -> &Saved {
        &self.saved
    }

    /// With one layout there is nothing to switch.
    pub fn single(&self) -> bool {
        !self.layouts.is_empty() && !self.layouts.contains(',')
    }

    /// Returns whether the file needs a write.
    pub fn forget(&mut self, window: Address) -> bool {
        self.saved
            .windows
            .remove(&window)
            .is_some()
    }

    /// Returns whether the file needs a write.
    pub fn keep_windows(&mut self, open: impl Fn(Address) -> bool) -> bool {
        let before = self.saved.windows.len();
        self.saved
            .windows
            .retain(|&address, _| open(address));
        self.saved.windows.len() != before
    }

    pub fn refuse(&mut self, keyboard: Address) {
        self.refused.push(keyboard);
    }

    pub fn retry_refused(&mut self) {
        self.refused.clear();
    }

    pub fn step(&mut self, look: Look<'_>, holder: Holder, cause: Cause<'_>) -> Step {
        let mut step = Step::default();
        let mut keyboards: Vec<&Keyboard> = look
            .keyboards
            .iter()
            .filter(|keyboard| {
                !self.refused.contains(&keyboard.address)
                    && !SKIPPED
                        .iter()
                        .any(|part| keyboard.name.contains(part))
            })
            .collect();
        if !keyboards
            .iter()
            .any(|keyboard| keyboard.layout == self.layouts)
        {
            let Some(first) = main(&keyboards) else {
                self.known.clear();
                return step;
            };
            self.layouts.clone_from(&first.layout);
            self.saved = Saved::default();
            self.fresh = true;
            self.owner = None;
        }
        keyboards.retain(|keyboard| keyboard.layout == self.layouts);
        if self.single() {
            step.save = std::mem::take(&mut self.fresh);
            return step;
        }

        let owner = match holder {
            Holder::Window => look
                .window
                .map_or(Owner::None, Owner::Window),
            Holder::Typing(panel) => Owner::Typing(panel),
            Holder::Pin => Owner::Pin,
            Holder::Password(prompt) => Owner::Password(prompt),
            Holder::Other => Owner::Other,
        };
        let fresh = std::mem::take(&mut self.fresh);
        step.save = fresh;
        let same = self.owner.replace(owner) == Some(owner);
        let current = main(&keyboards).map_or(self.applied, |keyboard| {
            keyboard.active_layout_index
        });
        if owner == Owner::None {
            self.applied = current;
        } else if !same || cause.reapply {
            self.applied = match owner {
                Owner::Window(address) => {
                    if fresh {
                        self.saved.set_window(address, current);
                    }
                    self.saved.window(address)
                }
                Owner::Typing(panel) => self.saved.panel(panel),
                Owner::Password(_) | Owner::Other if same => self.applied,
                Owner::Pin | Owner::Password(_) => 0,
                Owner::Other | Owner::None => current,
            };
        } else if let Some(moved) = self.moved(&keyboards, cause.named, look.just_plugged) {
            match owner {
                Owner::Window(address) => {
                    self.saved.set_window(address, moved);
                    step.save = true;
                }
                Owner::Typing(panel) => {
                    self.saved.set_panel(panel, moved);
                    step.save = true;
                }
                Owner::Pin | Owner::Password(_) | Owner::Other | Owner::None => {}
            }
            if owner != Owner::Pin {
                self.applied = moved;
            }
        }
        self.known.clear();
        self.known.extend(
            keyboards
                .iter()
                .map(|keyboard| keyboard.address),
        );
        step.layout = self.applied;
        if owner != Owner::None {
            // Each switch makes its keyboard the seat's current one, so the main one goes last.
            keyboards.retain(|keyboard| keyboard.active_layout_index != self.applied);
            keyboards.sort_by_key(|keyboard| keyboard.main);
            step.switch = keyboards
                .iter()
                .map(|keyboard| (keyboard.address, keyboard.name.clone()))
                .collect();
        }
        step
    }

    /// The layout the user went to. A keyboard that was just plugged in starts in 0 by itself.
    fn moved(
        &self,
        keyboards: &[&Keyboard],
        named: Option<&str>,
        just_plugged: &dyn Fn(&str) -> bool,
    ) -> Option<u32> {
        let mut moved = keyboards.iter().filter(|keyboard| {
            let layout = keyboard.active_layout_index;
            layout != self.applied
                && self.known.contains(&keyboard.address)
                && !(layout == 0 && just_plugged(&keyboard.name))
        });
        let first = moved.next()?;
        let best = std::iter::once(first)
            .chain(moved)
            .find(|keyboard| named == Some(keyboard.name.as_str()))
            .unwrap_or(first);
        Some(best.active_layout_index)
    }
}

fn main<'a>(keyboards: &[&'a Keyboard]) -> Option<&'a Keyboard> {
    keyboards
        .iter()
        .find(|keyboard| keyboard.main)
        .or_else(|| keyboards.first())
        .copied()
}

#[cfg(test)]
mod tests;
