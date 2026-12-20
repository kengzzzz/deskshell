//! The output state keyed by registry global, the shared buffers by size, and readiness.

use std::collections::VecDeque;

use crate::geometry::{Scale, Size, pixel_size};

/// A sized buffer lives in [`Buffers`] under its pixel size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Content {
    Sized(Size),
    /// The 1 x 1 solid fill, stretched by the viewport.
    Solid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Drawn {
    pub content: Content,
    pub logical: Size,
}

/// The `wl_output` state that a `done` event completes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Mode {
    pub width: i32,
    pub height: i32,
    pub scale: i32,
    pub transform: u32,
}

/// Dropping `surface` destroys its protocol objects.
pub struct Output<S> {
    pub global: u32,
    pub name: Option<String>,
    pub surface: S,
    /// The surface size from the last nonzero configure.
    pub logical: Option<Size>,
    pub serial: Option<u32>,
    pub fractional_scale: Option<u32>,
    pub buffer_scale: Option<u32>,
    pub drawn: Option<Drawn>,
    pub pending_mode: Mode,
    pub mode: Option<Mode>,
    /// A new mode at the same logical size. Hyprland sends the new scale only after a commit.
    pub recommit: bool,
    /// The logical and pixel size whose buffer could not be built. Cleared when either changes.
    pub failed: Option<(Size, Size)>,
}

impl<S> Output<S> {
    pub fn new(global: u32, surface: S) -> Self {
        Self {
            global,
            name: None,
            surface,
            logical: None,
            serial: None,
            fractional_scale: None,
            buffer_scale: None,
            drawn: None,
            pending_mode: Mode::default(),
            mode: None,
            recommit: false,
            failed: None,
        }
    }

    pub fn wanted(&self, fractional: bool) -> Option<Size> {
        let scale = if fractional {
            Scale::Fractional(self.fractional_scale.unwrap_or(120))
        } else {
            Scale::Integer(self.buffer_scale.unwrap_or(1))
        };
        Some(pixel_size(self.logical?, scale))
    }

    /// Whether the surface needs no new commit. `solid_final` means the solid fill is the best
    /// this size can get, and `cached` that a buffer of `size` exists.
    pub fn up_to_date(
        &mut self,
        logical: Size,
        size: Size,
        solid_final: bool,
        cached: bool,
    ) -> bool {
        if self
            .failed
            .is_some_and(|failed| failed != (logical, size))
        {
            self.failed = None;
        }
        if self.failed.is_some() && !cached {
            return true;
        }
        !self.recommit
            && self.drawn.is_some_and(|drawn| {
                drawn.logical == logical
                    && match drawn.content {
                        Content::Sized(drawn) => drawn == size,
                        Content::Solid => solid_final,
                    }
            })
    }

    pub fn mode_done(&mut self) {
        if self
            .mode
            .is_some_and(|mode| mode != self.pending_mode)
            && self.drawn.is_some()
        {
            self.recommit = true;
        }
        self.mode = Some(self.pending_mode);
    }
}

/// One buffer per pixel size, shared by its outputs, plus the last two left without users. A
/// power cycle needs both, since Hyprland closes FALLBACK before the monitor's first configure.
pub struct Buffers<B> {
    live: Vec<Slot<B>>,
    spares: VecDeque<(Size, B)>,
}

const SPARES: usize = 2;

struct Slot<B> {
    size: Size,
    buffer: B,
    users: usize,
}

impl<B> Default for Buffers<B> {
    fn default() -> Self {
        Self { live: Vec::new(), spares: VecDeque::new() }
    }
}

impl<B> Buffers<B> {
    pub fn acquire(&mut self, size: Size) -> Option<&B> {
        if let Some(index) = self
            .live
            .iter()
            .position(|slot| slot.size == size)
        {
            self.live[index].users += 1;
            return Some(&self.live[index].buffer);
        }
        let index = self
            .spares
            .iter()
            .position(|(spare, _)| *spare == size)?;
        let (_, buffer) = self.spares.remove(index)?;
        self.live
            .push(Slot { size, buffer, users: 1 });
        self.live
            .last()
            .map(|slot| &slot.buffer)
    }

    pub fn contains(&self, size: Size) -> bool {
        self.live
            .iter()
            .any(|slot| slot.size == size)
            || self
                .spares
                .iter()
                .any(|(spare, _)| *spare == size)
    }

    /// Adds a buffer for a size that has none, with no user yet. The caller acquires it next.
    pub fn insert(&mut self, size: Size, buffer: B) {
        debug_assert!(!self.contains(size));
        self.live
            .push(Slot { size, buffer, users: 0 });
    }

    pub fn release(&mut self, size: Size) {
        let Some(index) = self
            .live
            .iter()
            .position(|slot| slot.size == size)
        else {
            return;
        };
        let slot = &mut self.live[index];
        slot.users = slot.users.saturating_sub(1);
        if slot.users == 0 {
            let slot = self.live.swap_remove(index);
            self.spares
                .push_back((slot.size, slot.buffer));
            if self.spares.len() > SPARES {
                self.spares.pop_front();
            }
        }
    }

    #[cfg(test)]
    fn users(&self, size: Size) -> usize {
        self.live
            .iter()
            .find(|slot| slot.size == size)
            .map_or(0, |slot| slot.users)
    }

    #[cfg(test)]
    fn spares(&self) -> Vec<Size> {
        self.spares
            .iter()
            .map(|(size, _)| *size)
            .collect()
    }
}

/// `READY=1` waits for the first commit on every output present at start, then for a
/// `wl_display.sync`, so the compositor has taken those commits.
#[derive(Debug)]
pub struct Ready {
    waiting: Vec<u32>,
    phase: Phase,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Waiting,
    Syncing,
    Sent,
}

impl Ready {
    pub fn new(initial: Vec<u32>) -> Self {
        Self { waiting: initial, phase: Phase::Waiting }
    }

    pub fn settled(&mut self, global: u32) {
        self.waiting
            .retain(|waiting| *waiting != global);
    }

    pub fn start_sync(&mut self) -> bool {
        let start = self.phase == Phase::Waiting && self.waiting.is_empty();
        if start {
            self.phase = Phase::Syncing;
        }
        start
    }

    pub fn synced(&mut self) -> bool {
        let ready = self.phase == Phase::Syncing;
        if ready {
            self.phase = Phase::Sent;
        }
        ready
    }
}

/// `wl_output` globals announced in one dispatch batch, bound after it. A `global_remove` in the
/// same batch cancels the bind.
#[derive(Debug, Default)]
pub struct Announced {
    names: Vec<(u32, u32)>,
}

impl Announced {
    pub fn global(&mut self, name: u32, version: u32) {
        self.names.push((name, version));
    }

    pub fn removed(&mut self, name: u32) {
        self.names
            .retain(|(announced, _)| *announced != name);
    }

    pub fn take(&mut self) -> Vec<(u32, u32)> {
        std::mem::take(&mut self.names)
    }
}

pub struct Model<S, B> {
    pub outputs: Vec<Output<S>>,
    pub buffers: Buffers<B>,
    pub ready: Ready,
    pub announced: Announced,
}

impl<S, B> Model<S, B> {
    pub fn new(initial: Vec<u32>) -> Self {
        Self {
            outputs: Vec::new(),
            buffers: Buffers::default(),
            ready: Ready::new(initial),
            announced: Announced::default(),
        }
    }

    pub fn add(&mut self, global: u32, surface: S) {
        self.remove(global);
        self.outputs
            .push(Output::new(global, surface));
    }

    pub fn output_mut(&mut self, global: u32) -> Option<&mut Output<S>> {
        self.outputs
            .iter_mut()
            .find(|output| output.global == global)
    }

    /// For `closed`, `global_remove` or both, in either order: the surface is dropped before
    /// its buffer is released, and only once.
    pub fn remove(&mut self, global: u32) -> Option<Removed> {
        let index = self
            .outputs
            .iter()
            .position(|output| output.global == global)?;
        let Output { name, surface, drawn, .. } = self.outputs.remove(index);
        drop(surface);
        if let Some(Drawn { content: Content::Sized(size), .. }) = drawn {
            self.buffers.release(size);
        }
        self.ready.settled(global);
        Some(Removed { name })
    }

    pub fn drew(&mut self, index: usize, drawn: Drawn) {
        let output = &mut self.outputs[index];
        let before = output.drawn.replace(drawn);
        output.recommit = false;
        output.failed = None;
        self.ready.settled(output.global);
        if let Some(Drawn { content: Content::Sized(size), .. }) = before {
            self.buffers.release(size);
        }
    }

    /// Keeps what the output shows and counts it as settled for `READY=1`.
    pub fn failed(&mut self, index: usize, logical: Size, size: Size) {
        let output = &mut self.outputs[index];
        output.failed = Some((logical, size));
        self.ready.settled(output.global);
    }
}

pub struct Removed {
    pub name: Option<String>,
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;

    type Log = Rc<RefCell<Vec<String>>>;

    struct Fake {
        what: String,
        log: Log,
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            self.log
                .borrow_mut()
                .push(self.what.clone());
        }
    }

    fn surface(log: &Log, global: u32) -> Fake {
        Fake { what: format!("surface {global}"), log: Rc::clone(log) }
    }

    const BIG: Size = Size::new(3440, 1440);
    const FALLBACK: Size = Size::new(1920, 1080);
    const SMALL: Size = Size::new(1280, 720);

    /// What the client does for one output: build the size if it is missing, then attach it.
    /// Returns whether a buffer was built.
    fn draw(model: &mut Model<Fake, Fake>, log: &Log, global: u32, size: Size) -> bool {
        let built = !model.buffers.contains(size);
        if built {
            let buffer = Fake {
                what: format!("buffer {}x{}", size.width, size.height),
                log: Rc::clone(log),
            };
            model.buffers.insert(size, buffer);
        }
        assert!(model.buffers.acquire(size).is_some());
        let index = model
            .outputs
            .iter()
            .position(|output| output.global == global)
            .unwrap();
        model.drew(
            index,
            Drawn { content: Content::Sized(size), logical: size },
        );
        built
    }

    fn dropped(log: &Log) -> Vec<String> {
        log.borrow_mut().drain(..).collect()
    }

    #[test]
    fn ready_waits_for_the_outputs_present_at_start() {
        let log = Log::default();
        let mut model = Model::new(vec![10, 11]);
        model.add(10, surface(&log, 10));
        model.add(11, surface(&log, 11));
        assert!(!model.ready.start_sync());
        draw(&mut model, &log, 10, BIG);
        assert!(
            !model.ready.start_sync(),
            "one of two outputs is drawn"
        );

        model.add(12, surface(&log, 12));
        draw(&mut model, &log, 11, FALLBACK);
        assert!(
            model.ready.start_sync(),
            "an output added later is not waited for"
        );
        assert!(!model.ready.start_sync(), "one sync");
        assert!(model.ready.synced());
        assert!(!model.ready.synced(), "one READY=1");
    }

    #[test]
    fn ready_does_not_wait_for_a_removed_output_or_none() {
        let log = Log::default();
        let mut model: Model<Fake, Fake> = Model::new(vec![10, 11]);
        model.add(10, surface(&log, 10));
        model.add(11, surface(&log, 11));
        draw(&mut model, &log, 10, BIG);
        assert!(model.remove(11).is_some());
        assert!(
            model.ready.start_sync(),
            "the removed output settled"
        );

        let mut empty: Model<Fake, Fake> = Model::new(Vec::new());
        assert!(!empty.ready.synced(), "no sync before the start");
        assert!(empty.ready.start_sync(), "no outputs at start");
    }

    #[test]
    fn closed_and_global_remove_remove_once_in_either_order() {
        let log = Log::default();
        let mut model = Model::new(vec![10, 11]);
        model.add(10, surface(&log, 10));
        model.add(11, surface(&log, 11));
        draw(&mut model, &log, 10, BIG);
        draw(&mut model, &log, 11, FALLBACK);

        assert!(model.remove(10).is_some(), "closed");
        assert!(
            model.remove(10).is_none(),
            "global_remove after closed"
        );
        assert!(
            model.output_mut(10).is_none(),
            "its events are dropped"
        );
        assert!(model.remove(11).is_some(), "global_remove");
        assert!(
            model.remove(11).is_none(),
            "closed after global_remove"
        );
        assert_eq!(
            dropped(&log),
            ["surface 10", "surface 11"],
            "each surface is destroyed once"
        );
        assert_eq!(model.buffers.spares(), [BIG, FALLBACK]);
        assert!(
            model.outputs.is_empty(),
            "connected with no outputs"
        );
    }

    fn spare(model: &mut Model<Fake, Fake>, log: &Log, size: Size) {
        model.buffers.insert(
            size,
            Fake { what: format!("buffer {}x{}", size.width, size.height), log: Rc::clone(log) },
        );
        assert!(model.buffers.acquire(size).is_some());
        model.buffers.release(size);
    }

    #[test]
    fn the_surface_goes_before_its_buffer() {
        let log = Log::default();
        let mut model = Model::new(vec![10]);
        model.add(10, surface(&log, 10));
        draw(&mut model, &log, 10, BIG);
        spare(&mut model, &log, FALLBACK);
        spare(&mut model, &log, SMALL);
        assert_eq!(model.buffers.spares(), [FALLBACK, SMALL]);
        model.remove(10);
        assert_eq!(
            dropped(&log),
            ["surface 10", "buffer 1920x1080"],
            "the surface first, then the oldest spare as a third one arrives"
        );
        assert_eq!(model.buffers.spares(), [SMALL, BIG]);
    }

    #[test]
    fn a_revived_spare_leaves_room_for_the_next() {
        let log = Log::default();
        let mut model: Model<Fake, Fake> = Model::new(Vec::new());
        spare(&mut model, &log, FALLBACK);
        spare(&mut model, &log, SMALL);
        assert!(
            model
                .buffers
                .acquire(FALLBACK)
                .is_some(),
            "the older spare"
        );
        assert_eq!(model.buffers.spares(), [SMALL]);
        spare(&mut model, &log, BIG);
        assert!(dropped(&log).is_empty(), "two spares fit");
        model.buffers.release(FALLBACK);
        assert_eq!(dropped(&log), ["buffer 1280x720"]);
        assert_eq!(model.buffers.spares(), [BIG, FALLBACK]);
    }

    #[test]
    fn the_last_output_removed_then_a_new_one_reuses_the_buffer() {
        let log = Log::default();
        let mut model = Model::new(vec![10]);
        model.add(10, surface(&log, 10));
        assert!(draw(&mut model, &log, 10, BIG));
        model.remove(10);
        assert_eq!(
            dropped(&log),
            ["surface 10"],
            "the buffer is kept"
        );

        model.add(20, surface(&log, 20));
        assert!(
            !draw(&mut model, &log, 20, BIG),
            "no decode for a size that comes back"
        );
        assert_eq!(model.buffers.users(BIG), 1);
        assert!(model.buffers.spares().is_empty());
        assert!(dropped(&log).is_empty());
    }

    /// Hyprland's order: the monitor goes before FALLBACK draws, and FALLBACK goes before the
    /// returning monitor draws.
    #[test]
    fn monitor_power_cycles_decode_only_for_the_first_fallback() {
        let log = Log::default();
        let mut model = Model::new(vec![10]);
        model.add(10, surface(&log, 10));
        draw(&mut model, &log, 10, BIG);

        let mut monitor = 10;
        for (cycle, fallback, back) in [(1, 30, 40), (2, 50, 60), (3, 70, 80)] {
            model.remove(monitor);
            model.add(fallback, surface(&log, fallback));
            assert_eq!(
                draw(&mut model, &log, fallback, FALLBACK),
                cycle == 1,
                "cycle {cycle}: only the first FALLBACK builds its buffer"
            );
            model.add(back, surface(&log, back));
            model.remove(fallback);
            assert!(
                !draw(&mut model, &log, back, BIG),
                "cycle {cycle}: the monitor comes back without a decode"
            );
            assert_eq!(model.buffers.spares(), [FALLBACK]);
            monitor = back;
        }
        assert_eq!(
            dropped(&log),
            ["surface 10", "surface 30", "surface 40", "surface 50", "surface 60", "surface 70"],
            "no buffer is ever destroyed"
        );
    }

    #[test]
    fn fallback_closes_before_the_monitors_first_configure() {
        let log = Log::default();
        let mut model = Model::new(vec![10]);
        model.add(10, surface(&log, 10));
        draw(&mut model, &log, 10, BIG);
        model.remove(10);
        model.add(30, surface(&log, 30));
        draw(&mut model, &log, 30, FALLBACK);

        model.add(40, surface(&log, 40));
        assert_eq!(
            model
                .output_mut(40)
                .unwrap()
                .wanted(true),
            None,
            "no configure yet"
        );
        model.remove(30);
        assert_eq!(
            model.buffers.spares(),
            [BIG, FALLBACK],
            "the monitor's buffer outlives FALLBACK's release"
        );
        let output = model.output_mut(40).unwrap();
        output.logical = Some(Size::new(2293, 960));
        output.fractional_scale = Some(180);
        assert_eq!(
            output.wanted(true),
            Some(BIG),
            "the first configure"
        );
        assert!(!draw(&mut model, &log, 40, BIG));
        assert_eq!(dropped(&log), ["surface 10", "surface 30"]);
    }

    #[test]
    fn a_failed_buffer_settles_ready_and_waits_for_a_new_size() {
        let log = Log::default();
        let mut model: Model<Fake, Fake> = Model::new(vec![10]);
        model.add(10, surface(&log, 10));
        model.failed(0, BIG, BIG);
        assert!(
            model.ready.start_sync(),
            "READY=1 does not wait for it"
        );
        let output = &mut model.outputs[0];
        assert!(
            output.up_to_date(BIG, BIG, false, false),
            "not retried"
        );
        assert!(
            !output.up_to_date(Size::new(1720, 720), BIG, false, false),
            "a new logical size is tried"
        );
        assert_eq!(output.failed, None, "and clears the record");

        model.failed(0, BIG, BIG);
        draw(&mut model, &log, 10, FALLBACK);
        assert_eq!(
            model.outputs[0].failed, None,
            "a commit clears it"
        );
    }

    #[test]
    fn a_failed_size_is_tried_again_after_another_size() {
        let log = Log::default();
        let mut model: Model<Fake, Fake> = Model::new(vec![10]);
        model.add(10, surface(&log, 10));
        draw(&mut model, &log, 10, FALLBACK);
        model.failed(0, BIG, BIG);
        let output = &mut model.outputs[0];
        assert!(output.up_to_date(BIG, BIG, false, false));
        assert!(
            output.up_to_date(FALLBACK, FALLBACK, false, false),
            "back to the drawn size, which needs no commit"
        );
        assert!(
            !output.up_to_date(BIG, BIG, false, false),
            "the failed size again is tried again"
        );
    }

    #[test]
    fn a_mode_event_does_not_retry_a_failed_size() {
        let log = Log::default();
        let mut model: Model<Fake, Fake> = Model::new(vec![10]);
        model.add(10, surface(&log, 10));
        draw(&mut model, &log, 10, FALLBACK);
        model.failed(0, BIG, BIG);
        let output = model.output_mut(10).unwrap();
        output.mode = Some(Mode::default());
        output.pending_mode.scale = 2;
        output.mode_done();
        assert!(output.recommit);
        assert!(output.up_to_date(BIG, BIG, false, false));
    }

    #[test]
    fn a_failed_size_built_by_another_output_is_used() {
        let log = Log::default();
        let mut model: Model<Fake, Fake> = Model::new(vec![10, 11]);
        model.add(10, surface(&log, 10));
        model.add(11, surface(&log, 11));
        model.failed(0, BIG, BIG);
        assert!(
            draw(&mut model, &log, 11, BIG),
            "the other output builds it"
        );
        let cached = model.buffers.contains(BIG);
        assert!(
            !model.outputs[0].up_to_date(BIG, BIG, false, cached),
            "the record is ignored once the buffer exists"
        );
        assert!(!draw(&mut model, &log, 10, BIG));
        assert_eq!(model.buffers.users(BIG), 2);
        assert_eq!(model.outputs[0].failed, None);
    }

    #[test]
    fn a_global_removed_in_its_batch_is_never_bound() {
        let mut announced = Announced::default();
        announced.global(40, 4);
        announced.removed(40);
        announced.global(41, 4);
        assert_eq!(
            announced.take(),
            [(41, 4)],
            "global, global_remove and a new global in one batch"
        );
        assert!(
            announced.take().is_empty(),
            "the next batch starts empty"
        );

        announced.global(42, 3);
        announced.global(43, 4);
        announced.removed(42);
        announced.removed(99);
        assert_eq!(
            announced.take(),
            [(43, 4)],
            "the order of the rest is kept"
        );

        announced.global(44, 4);
        assert_eq!(
            announced.take(),
            [(44, 4)],
            "bound at the end of its batch"
        );
        announced.removed(44);
        announced.global(45, 4);
        assert_eq!(
            announced.take(),
            [(45, 4)],
            "a removal in a later batch leaves the next global alone"
        );
    }

    #[test]
    fn outputs_of_one_size_share_one_buffer() {
        let log = Log::default();
        let mut model = Model::new(vec![10, 11]);
        model.add(10, surface(&log, 10));
        model.add(11, surface(&log, 11));
        assert!(draw(&mut model, &log, 10, BIG));
        assert!(
            !draw(&mut model, &log, 11, BIG),
            "the second output shares it"
        );
        assert_eq!(model.buffers.users(BIG), 2);

        assert!(
            draw(&mut model, &log, 11, FALLBACK),
            "a new size for one of them"
        );
        assert_eq!(model.buffers.users(BIG), 1);
        assert_eq!(model.buffers.users(FALLBACK), 1);
        assert!(
            !draw(&mut model, &log, 11, FALLBACK),
            "a redraw at the same size"
        );
        assert_eq!(model.buffers.users(FALLBACK), 1, "keeps one user");
        model.remove(10);
        assert_eq!(model.buffers.spares(), [BIG]);
        assert_eq!(dropped(&log), ["surface 10"]);
    }

    #[test]
    fn a_reused_connector_name_is_a_new_output() {
        let log = Log::default();
        let mut model: Model<Fake, Fake> = Model::new(vec![10]);
        model.add(10, surface(&log, 10));
        model.output_mut(10).unwrap().name = Some(String::from("DP-1"));
        draw(&mut model, &log, 10, BIG);

        assert!(model.remove(10).is_some(), "closed");
        model.add(50, surface(&log, 50));
        model.output_mut(50).unwrap().name = Some(String::from("DP-1"));
        let removed = model.remove(10);
        assert!(
            removed.is_none(),
            "the late global_remove of the old global"
        );
        assert_eq!(model.outputs.len(), 1);
        assert_eq!(model.outputs[0].global, 50);
        assert!(!draw(&mut model, &log, 50, BIG));
        assert_eq!(dropped(&log), ["surface 10"]);

        model.add(60, surface(&log, 60));
        model.output_mut(60).unwrap().name = Some(String::from("DP-1"));
        let removed = model.remove(50).unwrap();
        assert_eq!(removed.name.as_deref(), Some("DP-1"));
        assert!(
            model.output_mut(60).is_some(),
            "the new global under the same name stays"
        );
    }

    #[test]
    fn a_changed_mode_asks_for_a_commit_once_drawn() {
        let log = Log::default();
        let mut model = Model::new(vec![10]);
        model.add(10, surface(&log, 10));
        let mode = Mode { width: 1280, height: 720, scale: 1, transform: 0 };
        let output = model.output_mut(10).unwrap();
        output.pending_mode = mode;
        output.mode_done();
        assert!(!output.recommit, "the first done");
        output.pending_mode = Mode { width: 2560, height: 1440, scale: 2, ..mode };
        output.mode_done();
        assert!(!output.recommit, "nothing is drawn yet");

        draw(&mut model, &log, 10, Size::new(1280, 720));
        let output = model.output_mut(10).unwrap();
        output.mode_done();
        assert!(!output.recommit, "the same mode again");
        output.pending_mode = mode;
        output.mode_done();
        assert!(output.recommit, "back to 1280 x 720 at scale 1");
        draw(&mut model, &log, 10, Size::new(1280, 720));
        assert!(!model.outputs[0].recommit, "a commit clears it");
    }

    #[test]
    fn the_wanted_size_follows_the_scale() {
        let log = Log::default();
        let mut output = Output::new(10, surface(&log, 10));
        assert_eq!(output.wanted(true), None, "no configure yet");
        output.logical = Some(Size::new(1280, 720));
        assert_eq!(
            output.wanted(true),
            Some(Size::new(1280, 720)),
            "120 until told"
        );
        assert_eq!(
            output.wanted(false),
            Some(Size::new(1280, 720)),
            "1 until told"
        );
        output.fractional_scale = Some(180);
        output.buffer_scale = Some(2);
        assert_eq!(output.wanted(true), Some(Size::new(1920, 1080)));
        assert_eq!(output.wanted(false), Some(Size::new(2560, 1440)));
    }
}
