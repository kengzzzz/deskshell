//! The bar transitions: workspace dots, window chips, the tabs pill, the OSD and media flash.

use std::borrow::Cow;
use std::collections::HashMap;
use std::time::{Duration, Instant};

use deskshell_core::bar::title_max_width;
use deskshell_ui::anim::motion::{self, ENTER, EXIT, QUICK, SHORT};
use deskshell_ui::anim::{Easing, Tween, Tweens, progress};
use deskshell_ui::theme::Fonts;
use deskshell_ui::{Leaving, Theme};
use iced::font::Weight;

use super::hypr::{Dot, Hypr, Monitor, Place};
use super::{Bars, Hover, hold, osd};

pub const FLASH_IN: Duration = Duration::from_millis(120);
pub const FLASH_OUT: Duration = Duration::from_millis(650);

pub const DOT: f32 = 8.0;
pub const DOT_FOCUSED: f32 = 22.0;
pub const CHIP: f32 = 30.0;
pub const OFF_SCREEN: f32 = 0.45;
pub const PILL_PAD: f32 = 4.0;
pub const OSD_PAD: f32 = 15.0;
pub const SPACING: f32 = 3.0;
pub const SEPARATOR: f32 = 11.0;
pub const FOCUSED_LEFT: f32 = 8.0;
pub const FOCUSED_RIGHT: f32 = 12.0;
pub const ROW_GAP: f32 = 7.0;
pub const ICON: f32 = 18.0;
pub const IDLE_PAD: f32 = 9.0;
pub const STACK_GAP: f32 = 5.0;
pub const LABEL_SIZE: f32 = 13.0;
pub const FLAG_SIZE: f32 = 14.0;
pub const DESKTOP: &str = "Desktop";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChipKey {
    pub address: u64,
    pub float: bool,
}

/// A piece of the tabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Idle,
    Chip(ChipKey),
    Separator,
    Stack,
}

impl Part {
    // The other chip of the same window. A window that floats or tiles swaps them at once.
    fn twin(self) -> Option<Self> {
        match self {
            Self::Chip(key) => Some(Self::Chip(ChipKey { float: !key.float, ..key })),
            _ => None,
        }
    }
}

fn parts(monitor: Option<&Monitor>) -> impl Iterator<Item = Part> {
    let tabs = monitor.map(|monitor| &monitor.tabs);
    let chip = move |index: usize, float: bool| {
        monitor.map(|monitor| Part::Chip(ChipKey { address: monitor.chips[index].address, float }))
    };
    let idle = tabs.is_none_or(|tabs| tabs.focused.is_none());
    let separator = tabs.is_some_and(|tabs| tabs.show_separator());
    let stack = tabs.is_some_and(|tabs| tabs.show_stack());
    idle.then_some(Part::Idle)
        .into_iter()
        .chain(
            tabs.map_or(&[][..], |tabs| &tabs.tiled)
                .iter()
                .filter_map(move |&index| chip(index, false)),
        )
        .chain(separator.then_some(Part::Separator))
        .chain(
            tabs.and_then(|tabs| tabs.focused_float)
                .and_then(|index| chip(index, true)),
        )
        .chain(stack.then_some(Part::Stack))
}

/// What a part showed last, for the time after its window is gone.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Look {
    pub icon: String,
    pub label: String,
    pub thai: bool,
    pub focused: bool,
    pub desktop: bool,
    pub count: String,
}

impl Look {
    fn read(&mut self, part: Part, monitor: Option<&Monitor>) {
        match part {
            Part::Idle => {
                self.desktop = monitor.is_none_or(|monitor| monitor.tabs.desktop_idle());
            }
            Part::Chip(key) => {
                if let Some(monitor) = monitor
                    && let Some((index, chip)) = monitor.chip(key.address)
                {
                    keep(&mut self.icon, &chip.icon);
                    keep(&mut self.label, &chip.label);
                    self.thai = chip.label_thai;
                    self.focused = monitor.tabs.focused == Some(index);
                }
            }
            Part::Separator => {}
            Part::Stack => {
                if let Some(monitor) = monitor {
                    keep(&mut self.count, &monitor.stack_count);
                }
            }
        }
    }
}

fn keep(slot: &mut String, value: &str) {
    if slot != value {
        slot.clear();
        slot.push_str(value);
    }
}

#[derive(Debug, Clone)]
struct Cell {
    part: Part,
    look: Look,
    /// The full width of a part that is no chip.
    width: f32,
    /// The part of the width that shows, 0 to 1.
    shown: Tween<f32>,
}

impl Cell {
    fn new(part: Part, shown: f32) -> Self {
        Self {
            part,
            look: Look::default(),
            width: 0.0,
            shown: Tween::new(shown, ENTER, Easing::OutCubic),
        }
    }

    fn show(&mut self, shown: bool, animate: bool, now: Instant) -> bool {
        let (target, duration, easing) =
            if shown { (1.0, ENTER, Easing::OutCubic) } else { (0.0, EXIT, Easing::In) };
        if !animate {
            return put_one(&mut self.shown, target, false, now);
        }
        if self.shown.target() == target {
            return false;
        }
        self.shown = Tween::new(self.shown.value(), duration, easing);
        self.shown.set(target, now)
    }
}

/// A part with its place in the row. The gap is the one in front of it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Piece {
    pub part: Part,
    pub leaving: bool,
    pub gap: f32,
    pub shown: f32,
    pub width: f32,
}

#[derive(Debug, Default)]
pub struct Widths {
    fonts: Option<Fonts>,
    flag: Option<(&'static str, f32)>,
    desktop: f32,
    labels: HashMap<String, f32>,
    counts: HashMap<String, f32>,
}

impl Widths {
    pub fn stale(&self, theme: &Theme) -> bool {
        self.fonts != Some(theme.fonts)
    }

    pub fn measure(&mut self, hypr: &Hypr, theme: &Theme) {
        if self.stale(theme) {
            self.fonts = Some(theme.fonts);
            self.flag = None;
            self.labels.clear();
            self.counts.clear();
            self.desktop = super::label_width(theme, DESKTOP, LABEL_SIZE, Weight::Normal, false);
        }
        if self
            .flag
            .is_none_or(|(flag, _)| flag != hypr.flag)
        {
            self.flag = Some((hypr.flag, super::flag_width(hypr.flag, FLAG_SIZE)));
        }
        for monitor in &hypr.monitors {
            if let Some(index) = monitor.tabs.focused {
                let chip = &monitor.chips[index];
                if !self.labels.contains_key(&chip.label) {
                    let width = super::label_width(
                        theme,
                        &chip.label,
                        LABEL_SIZE,
                        Weight::Medium,
                        chip.label_thai,
                    );
                    self.labels
                        .insert(chip.label.clone(), width);
                }
            }
            if monitor.tabs.show_stack()
                && !self
                    .counts
                    .contains_key(&monitor.stack_count)
            {
                let width = super::label_width(
                    theme,
                    &monitor.stack_count,
                    LABEL_SIZE,
                    Weight::Semibold,
                    false,
                );
                self.counts
                    .insert(monitor.stack_count.clone(), width);
            }
        }
        self.labels.retain(|label, _| {
            hypr.monitors.iter().any(|monitor| {
                monitor
                    .tabs
                    .focused
                    .is_some_and(|index| monitor.chips[index].label == *label)
            })
        });
        self.counts.retain(|count, _| {
            hypr.monitors
                .iter()
                .any(|monitor| monitor.stack_count == *count)
        });
    }

    fn flag(&self) -> f32 {
        self.flag
            .map_or(0.0, |(_, width)| width)
    }

    pub fn focused_chip(&self, label: &str, title: f32) -> f32 {
        let label = self
            .labels
            .get(label)
            .copied()
            .unwrap_or(title);
        FOCUSED_LEFT + self.flag() + ROW_GAP + ICON + ROW_GAP + label.min(title) + FOCUSED_RIGHT
    }

    pub fn idle(&self, desktop: bool) -> f32 {
        let content = if desktop { ICON + ROW_GAP + self.desktop } else { self.flag() };
        IDLE_PAD + content + IDLE_PAD
    }

    pub fn stack(&self, count: &str) -> f32 {
        let count = self
            .counts
            .get(count)
            .copied()
            .unwrap_or_default();
        IDLE_PAD + ICON + STACK_GAP + count + IDLE_PAD
    }
}

#[derive(Debug, Clone, Default)]
pub struct Flash {
    start: Option<Instant>,
    value: f32,
}

impl Flash {
    pub fn restart(&mut self, now: Instant) {
        self.start = Some(now);
        self.value = 0.0;
    }

    pub fn stop(&mut self) {
        self.start = None;
        self.value = 0.0;
    }

    pub fn value(&self) -> f32 {
        self.value
    }

    pub fn moving(&self) -> bool {
        self.start.is_some()
    }

    pub fn settle(&mut self, now: Instant) -> bool {
        let Some(start) = self.start else {
            return false;
        };
        let rise = motion::length(FLASH_IN);
        let fall = motion::length(FLASH_OUT);
        let out = start + rise;
        if now < out {
            self.value = Easing::OutCubic.apply(progress(now, start, rise));
        } else if now < out + fall {
            self.value = 1.0 - Easing::OutCubic.apply(progress(now, out, fall));
        } else {
            self.stop();
        }
        self.start.is_some()
    }
}

/// The width of the tabs pill: what it holds, and a rest that eases away after a jump.
#[derive(Debug, Clone)]
struct Pill {
    holds: f32,
    rest: Tween<f32>,
    // A part opens or closes, so the pill keeps to its parts instead of trailing them.
    hugs: bool,
}

impl Pill {
    fn new(holds: f32) -> Self {
        Self { holds, rest: Tween::new(0.0, SHORT, Easing::OutCubic), hugs: false }
    }

    fn value(&self) -> f32 {
        self.holds + self.rest.value()
    }

    fn ease_to(&mut self, holds: f32, now: Instant) -> bool {
        if holds == self.holds {
            return false;
        }
        self.rest.jump(self.value() - holds);
        self.rest.set(0.0, now);
        self.holds = holds;
        true
    }

    /// Keeps to parts that move. A pill that lagged behind parts that grow would cut them, so it
    /// trails only those that shrink.
    fn follow(&mut self, holds: f32, now: Instant) {
        if self.hugs || holds > self.holds {
            self.holds = holds;
        } else {
            self.ease_to(holds, now);
        }
    }

    fn rests(&self) -> bool {
        !self.hugs && !self.rest.moving()
    }

    fn jump(&mut self, holds: f32) -> bool {
        let moved = self.value() != holds || self.rest.moving();
        self.rest.jump(0.0);
        self.holds = holds;
        moved
    }
}

#[derive(Debug, Clone)]
pub struct Anim {
    // Until set, targets apply at once, so a starting bar does not animate into place.
    ready: bool,
    max_width: Option<f32>,
    // The next width the bar reports may have changed under the cover, so the titles take it at
    // once.
    uncovered: bool,
    // Hyprland sends no frame callbacks under a fullscreen window, so values jump.
    covered: bool,
    dots: Tweens<i64, f32>,
    present_dots: Vec<Dot>,
    leaving_dots: Leaving<i64, Dot>,
    chips: Tweens<ChipKey, f32>,
    opacity: Tweens<ChipKey, f32>,
    focus: Tweens<ChipKey, f32>,
    workspace: Option<Place>,
    present: Vec<Part>,
    leaving: Leaving<Part, Part>,
    cells: Vec<Cell>,
    pill: Option<Pill>,
    osd_here: bool,
    tabs: Tween<f32>,
    osd: Tween<f32>,
    level: Tween<f32>,
    pub flash: Flash,
}

impl Default for Anim {
    fn default() -> Self {
        Self {
            ready: false,
            max_width: None,
            uncovered: false,
            covered: false,
            dots: Tweens::new(SHORT, Easing::OutCubic),
            present_dots: Vec::new(),
            leaving_dots: Leaving::new(),
            chips: Tweens::new(SHORT, Easing::OutCubic),
            opacity: Tweens::new(SHORT, Easing::OutCubic),
            focus: Tweens::new(SHORT, Easing::Linear),
            workspace: None,
            present: Vec::new(),
            leaving: Leaving::new(),
            cells: Vec::new(),
            pill: None,
            osd_here: false,
            tabs: Tween::new(1.0, SHORT, Easing::OutCubic),
            osd: Tween::new(0.0, SHORT, Easing::OutCubic),
            level: Tween::new(0.0, QUICK, Easing::OutCubic),
            flash: Flash::default(),
        }
    }
}

fn put<K: PartialEq + Copy>(
    tweens: &mut Tweens<K, f32>,
    key: K,
    target: f32,
    animate: bool,
    now: Instant,
) -> bool {
    if animate {
        let before = tweens.value(&key);
        tweens.set(key, target, now) || before.is_none()
    } else {
        let before = tweens.value(&key);
        tweens.jump(key, target);
        before != Some(target)
    }
}

fn put_one(tween: &mut Tween<f32>, target: f32, animate: bool, now: Instant) -> bool {
    if animate {
        tween.set(target, now)
    } else {
        let moved = tween.value() != target || tween.moving();
        tween.jump(target);
        moved
    }
}

impl Anim {
    pub fn sync(
        &mut self,
        bars: &Bars,
        monitor: Option<&Monitor>,
        hovered: Option<Hover>,
        max_width: Option<f32>,
        place: &osd::Place,
        now: Instant,
    ) -> bool {
        let covered = monitor.is_some_and(|monitor| monitor.tabs.fullscreen_covered);
        let mut redraw = self.covered && !covered;
        self.uncovered = !covered && (self.uncovered || redraw);
        self.covered = covered;
        let late = self.max_width != max_width && std::mem::take(&mut self.uncovered);
        self.max_width = max_width;
        let animate = self.ready && !self.covered;
        self.ready |= monitor.is_some() && max_width.is_some();

        redraw |= self.sync_dots(&bars.hypr.dots, animate, now);

        self.osd_here = matches!(
            (place, monitor),
            (osd::Place::Pill(name), Some(monitor)) if *name == monitor.name
        );
        redraw |= self.sync_parts(&bars.widths, monitor, animate, now);
        if let Some(monitor) = monitor {
            redraw |= self.sync_chips(&bars.widths, monitor, hovered, animate, late, now);
        }
        self.drop_gone();

        let holds = self.pill_holds();
        let osd_here = self.osd_here;
        let opens = !osd_here && self.parts_move();
        redraw |= match &mut self.pill {
            Some(pill) if animate && !(late && pill.rests()) => {
                let moved = pill.ease_to(holds, now);
                pill.hugs = opens || pill.hugs && !osd_here;
                moved
            }
            Some(pill) => pill.jump(holds),
            None => {
                self.pill = Some(Pill::new(holds));
                true
            }
        };

        let (tabs, osd) = if self.osd_here { (0.0, 1.0) } else { (1.0, 0.0) };
        redraw |= put_one(&mut self.tabs, tabs, animate, now);
        redraw |= put_one(&mut self.osd, osd, animate, now);
        // The level slides only where the OSD row draws. Elsewhere it jumps.
        let shown = osd > 0.0 || self.osd.value() > 0.0;
        let level = put_one(
            &mut self.level,
            bars.osd.level.clamp(0.0, 1.0),
            animate && shown,
            now,
        );
        redraw |= level && shown;

        if (self.covered || !bars.media.active) && self.flash.moving() {
            self.flash.stop();
            redraw = true;
        }
        redraw
    }

    fn sync_dots(&mut self, dots: &[Dot], animate: bool, now: Instant) -> bool {
        let mut redraw = false;
        if !animate && !self.leaving_dots.is_empty() {
            self.leaving_dots.clear();
            redraw = true;
        }
        if self.present_dots != dots {
            for (at, dot) in self.present_dots.iter().enumerate() {
                if animate
                    && !dots
                        .iter()
                        .any(|kept| kept.id == dot.id)
                {
                    self.leaving_dots.push(
                        dot.id,
                        dot.clone(),
                        at.checked_sub(1)
                            .map(|front| &self.present_dots[front].id),
                        now,
                        hold(),
                    );
                    redraw = true;
                }
            }
            for dot in dots {
                self.leaving_dots.take(&dot.id);
            }
            self.present_dots.clear();
            self.present_dots
                .extend_from_slice(dots);
        }
        for dot in dots {
            let width = if dot.focused { DOT_FOCUSED } else { DOT };
            redraw |= put(&mut self.dots, dot.id, width, animate, now);
        }
        redraw
    }

    // The chips of another workspace swap at once. Only a part that comes to or goes from the
    // workspace on show opens or closes.
    fn sync_parts(
        &mut self,
        widths: &Widths,
        monitor: Option<&Monitor>,
        animate: bool,
        now: Instant,
    ) -> bool {
        let workspace = monitor.and_then(|monitor| monitor.workspace.as_ref());
        let animate = animate && self.workspace.as_ref() == workspace;
        if self.workspace.as_ref() != workspace {
            self.workspace = workspace.cloned();
        }
        let mut redraw = false;
        if !animate && !self.leaving.is_empty() {
            self.leaving.clear();
            redraw = true;
        }
        let before = if parts(monitor).eq(self.present.iter().copied()) {
            None
        } else {
            redraw = true;
            Some(std::mem::replace(
                &mut self.present,
                parts(monitor).collect(),
            ))
        };
        if let Some(before) = &before {
            for (at, &part) in before.iter().enumerate() {
                if animate && !self.present.contains(&part) {
                    let swapped = part
                        .twin()
                        .is_some_and(|twin| self.present.contains(&twin));
                    self.leaving.push(
                        part,
                        part,
                        at.checked_sub(1)
                            .map(|front| &before[front]),
                        now,
                        if swapped { Duration::ZERO } else { hold() },
                    );
                }
            }
        }
        for &part in &self.present {
            self.leaving.take(&part);
            let twin = part.twin();
            if let Some(twin) = &twin {
                self.leaving.end(twin);
            }
            let at = match self
                .cells
                .iter()
                .position(|cell| cell.part == part)
            {
                Some(at) => at,
                None => {
                    let shown = if animate && before.is_some() {
                        twin.and_then(|twin| self.cell(twin))
                            .map_or(0.0, |cell| cell.shown.value())
                    } else {
                        1.0
                    };
                    self.cells.push(Cell::new(part, shown));
                    self.cells.len() - 1
                }
            };
            let cell = &mut self.cells[at];
            cell.look.read(part, monitor);
            cell.width = match part {
                Part::Idle => widths.idle(cell.look.desktop),
                Part::Chip(_) => 0.0,
                Part::Separator => SEPARATOR,
                Part::Stack => widths.stack(&cell.look.count),
            };
            redraw |= cell.show(true, animate, now);
        }
        for cell in &mut self.cells {
            if self.leaving.get(&cell.part).is_some() {
                redraw |= cell.show(false, true, now);
            }
        }
        redraw
    }

    fn sync_chips(
        &mut self,
        widths: &Widths,
        monitor: &Monitor,
        hovered: Option<Hover>,
        animate: bool,
        late: bool,
        now: Instant,
    ) -> bool {
        let tabs = &monitor.tabs;
        let title = title_max_width(
            self.max_width.unwrap_or(f32::INFINITY),
            tabs.tiled.len(),
            tabs.floating.len(),
        );
        let mut redraw = false;
        for &part in &self.present {
            let Part::Chip(key) = part else {
                continue;
            };
            let Some((index, chip)) = monitor.chip(key.address) else {
                continue;
            };
            let focused = tabs.focused == Some(index);
            let width = if focused { widths.focused_chip(&chip.label, title) } else { CHIP };
            let opacity =
                if tabs.visible_on_screen(index) || hovered == Some(Hover::Chip(key.address)) {
                    1.0
                } else {
                    OFF_SCREEN
                };
            let focus = if focused { 1.0 } else { 0.0 };
            redraw |= put(&mut self.chips, key, width, animate && !late, now);
            redraw |= put(&mut self.opacity, key, opacity, animate, now);
            redraw |= put(&mut self.focus, key, focus, animate, now);
        }
        redraw
    }

    fn drop_gone(&mut self) {
        let Self {
            dots,
            present_dots,
            leaving_dots,
            chips,
            opacity,
            focus,
            present,
            leaving,
            cells,
            ..
        } = self;
        dots.retain(|id| {
            present_dots
                .iter()
                .any(|dot| dot.id == *id)
                || leaving_dots.get(id).is_some()
        });
        let keeps = |part: &Part| present.contains(part) || leaving.get(part).is_some();
        cells.retain(|cell| keeps(&cell.part));
        chips.retain(|key| keeps(&Part::Chip(*key)));
        opacity.retain(|key| keeps(&Part::Chip(*key)));
        focus.retain(|key| keeps(&Part::Chip(*key)));
    }

    /// The deadline of the next dot or part that leaves.
    pub fn next_exit(&self) -> Option<Instant> {
        self.leaving_dots
            .next_deadline()
            .into_iter()
            .chain(self.leaving.next_deadline())
            .min()
    }

    pub fn expire(&mut self, now: Instant) -> bool {
        let dropped = self.leaving_dots.expire(now) | self.leaving.expire(now);
        if dropped {
            self.drop_gone();
        }
        dropped
    }

    /// Drops every dot and part that leaves and says whether there was one.
    pub fn end_exits(&mut self) -> bool {
        let any = self.next_exit().is_some();
        self.leaving_dots.clear();
        self.leaving.clear();
        self.drop_gone();
        any
    }

    /// The dots with those that leave at their old places.
    pub fn dots<'a>(&'a self, dots: &'a [Dot]) -> impl Iterator<Item = (&'a Dot, bool)> {
        self.leaving_dots
            .merge(dots, |dot| &dot.id)
    }

    /// The parts `monitor` shows now, to walk with `pieces`.
    pub fn parts(&self, monitor: Option<&Monitor>) -> Cow<'_, [Part]> {
        if parts(monitor).eq(self.present.iter().copied()) {
            Cow::Borrowed(&self.present)
        } else {
            Cow::Owned(parts(monitor).collect())
        }
    }

    /// The parts with those that leave at their old places. A gap is as open as the narrower of
    /// its two sides, so a part takes its gap with it.
    pub fn pieces<'a>(&'a self, present: &'a [Part]) -> impl Iterator<Item = Piece> {
        let mut before: f32 = 0.0;
        self.leaving
            .merge(present, |part| part)
            .map(move |(&part, leaving)| {
                let cell = self.cell(part);
                let shown = cell.map_or(1.0, |cell| cell.shown.value());
                let full = match part {
                    Part::Chip(key) => self.chips.value(&key).unwrap_or(CHIP),
                    _ => cell.map_or(0.0, |cell| cell.width),
                };
                let gap = SPACING * shown.min(before);
                before = before.max(shown);
                Piece { part, leaving, gap, shown, width: full * shown }
            })
    }

    fn cell(&self, part: Part) -> Option<&Cell> {
        self.cells
            .iter()
            .find(|cell| cell.part == part)
    }

    /// What `part` showed when it was last present.
    pub fn look(&self, part: Part) -> Option<&Look> {
        self.cell(part).map(|cell| &cell.look)
    }

    /// Whether items must not move here: a covered bar gets no frames, and a bar that starts
    /// takes its place at once.
    pub fn still(&self) -> bool {
        !self.ready || self.covered
    }

    /// Whether the bar must report its width even if that is the old one.
    pub fn wants_width(&self) -> bool {
        self.uncovered
    }

    /// The bar reported the width it had.
    pub fn keep_width(&mut self) {
        self.uncovered = false;
    }

    pub fn covered(&self) -> bool {
        self.covered
    }

    /// Whether the tabs move under a pointer that rests.
    pub fn tabs_move(&self) -> bool {
        self.chips.moving()
            || self.parts_move()
            || self
                .pill
                .as_ref()
                .is_some_and(|pill| pill.rest.moving())
    }

    fn parts_move(&self) -> bool {
        self.cells
            .iter()
            .any(|cell| cell.shown.moving())
    }

    fn pill_holds(&self) -> f32 {
        if self.osd_here {
            return osd::POPUP_WIDTH;
        }
        let width: f32 = self
            .pieces(&self.present)
            .map(|piece| piece.gap + piece.width)
            .sum();
        width + 2.0 * PILL_PAD
    }

    pub fn settle(&mut self, now: Instant) -> bool {
        let mut moving = self.dots.settle(now);
        let mut parts = self.chips.settle(now);
        moving |= self.opacity.settle(now);
        moving |= self.focus.settle(now);
        for cell in &mut self.cells {
            parts |= cell.shown.settle(now);
        }
        moving |= parts;
        moving |= self.tabs.settle(now);
        moving |= self.osd.settle(now);
        moving |= self.level.settle(now);
        moving |= self.flash.settle(now);
        let holds = self.pill_holds();
        if let Some(pill) = &mut self.pill {
            pill.rest.settle(now);
            pill.follow(holds, now);
            pill.hugs &= parts;
            moving |= pill.rest.moving();
        }
        moving
    }

    pub fn restart_flash(&mut self, now: Instant) {
        if !self.covered {
            self.flash.restart(now);
        }
    }

    pub fn moving(&self) -> bool {
        self.dots.moving()
            || self.tabs_move()
            || self.opacity.moving()
            || self.focus.moving()
            || self.tabs.moving()
            || self.osd.moving()
            || self.level.moving()
            || self.flash.moving()
    }

    pub fn dot(&self, id: i64, focused: bool) -> f32 {
        self.dots
            .value(&id)
            .unwrap_or(if focused { DOT_FOCUSED } else { DOT })
    }

    pub fn chip(&self, key: ChipKey) -> Option<f32> {
        self.chips.value(&key)
    }

    pub fn chip_opacity(&self, key: ChipKey) -> Option<f32> {
        self.opacity.value(&key)
    }

    pub fn chip_focus(&self, key: ChipKey) -> Option<f32> {
        self.focus.value(&key)
    }

    pub fn pill(&self) -> Option<f32> {
        self.pill.as_ref().map(Pill::value)
    }

    pub fn layers(&self, osd_here: bool) -> (f32, f32) {
        match self.pill {
            Some(_) => (self.tabs.value(), self.osd.value()),
            None if osd_here => (0.0, 1.0),
            None => (1.0, 0.0),
        }
    }

    pub fn level(&self, level: f32) -> f32 {
        match self.pill {
            Some(_) => self.level.value(),
            None => level.clamp(0.0, 1.0),
        }
    }
}

/// The surface must stay until the card's fade-out ends.
#[derive(Debug, Clone)]
pub struct Popup {
    shown: bool,
    opacity: Tween<f32>,
    level: Tween<f32>,
}

impl Popup {
    pub fn new(level: f32, now: Instant) -> Self {
        let mut opacity = Tween::new(0.0, SHORT, Easing::OutCubic);
        opacity.set(1.0, now);
        Self {
            shown: true,
            opacity,
            level: Tween::new(level.clamp(0.0, 1.0), QUICK, Easing::OutCubic),
        }
    }

    pub fn show(&mut self, level: f32, now: Instant) -> bool {
        self.shown = true;
        let fade = self.opacity.set(1.0, now);
        fade | self
            .level
            .set(level.clamp(0.0, 1.0), now)
    }

    pub fn hide(&mut self, now: Instant) -> bool {
        self.shown = false;
        self.opacity.set(0.0, now)
    }

    pub fn shown(&self) -> bool {
        self.shown
    }

    pub fn settle(&mut self, now: Instant) -> bool {
        let fade = self.opacity.settle(now);
        fade | self.level.settle(now)
    }

    pub fn moving(&self) -> bool {
        self.opacity.moving() || self.level.moving()
    }

    pub fn gone(&self) -> bool {
        !self.shown && !self.opacity.moving() && self.opacity.value() == 0.0
    }

    pub fn opacity(&self) -> f32 {
        self.opacity.value()
    }

    pub fn level(&self) -> f32 {
        self.level.value()
    }
}

#[cfg(test)]
mod tests;
