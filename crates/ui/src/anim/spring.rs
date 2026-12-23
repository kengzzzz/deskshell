//! A critically damped spring, for a value that gets a new target while it moves.

use std::f64::consts::TAU;
use std::time::{Duration, Instant};

use super::motion;

const RESPONSE: Duration = Duration::from_millis(180);
/// The rest rule's frame. A fixed one, so frames that come close together cannot end a fast
/// spring early.
const FRAME: f64 = 1.0 / 60.0;

#[derive(Debug, Clone, Copy)]
pub struct Spring {
    value: f64,
    target: f64,
    /// In units a second.
    velocity: f64,
    /// The last step of a moving spring.
    run: Option<Instant>,
    response: Duration,
}

impl Spring {
    pub fn new(value: f32) -> Self {
        let value = f64::from(value);
        Self { value, target: value, velocity: 0.0, run: None, response: RESPONSE }
    }

    /// Zero jumps.
    pub fn response(mut self, response: Duration) -> Self {
        self.response = response;
        self
    }

    pub fn value(&self) -> f32 {
        self.value as f32
    }

    pub fn target(&self) -> f32 {
        self.target as f32
    }

    pub fn velocity(&self) -> f32 {
        self.velocity as f32
    }

    pub fn moving(&self) -> bool {
        self.run.is_some()
    }

    /// True when the value will change, as in [`Tween::set`](super::Tween::set). The value
    /// moves up to `now` first.
    pub fn set(&mut self, target: f32, now: Instant) -> bool {
        let target = f64::from(target);
        if target == self.target {
            return false;
        }
        self.step(now);
        self.target = target;
        if self.frequency().is_none() {
            self.value = target;
            self.velocity = 0.0;
        }
        self.run = Some(
            self.run
                .map_or(now, |last| last.max(now)),
        );
        true
    }

    pub fn jump(&mut self, target: f32) {
        self.target = f64::from(target);
        self.rest();
    }

    /// A widget calls `set` and this on `RedrawRequested`, a panel calls `set` in `update`
    /// and this on `window::frames()`. `scale_factor` is the surface's.
    pub fn settle(&mut self, now: Instant, scale_factor: f32) -> bool {
        self.step(now);
        let pixels = f64::from(scale_factor);
        let near = (self.value - self.target).abs() * pixels < 0.5;
        if near && self.velocity.abs() * pixels * FRAME < 1.0 {
            self.rest();
        }
        self.run.is_some()
    }

    fn rest(&mut self) {
        self.value = self.target;
        self.velocity = 0.0;
        self.run = None;
    }

    fn step(&mut self, now: Instant) {
        let Some(last) = self.run else {
            return;
        };
        let Some(frequency) = self.frequency() else {
            self.rest();
            return;
        };
        let time = now
            .saturating_duration_since(last)
            .as_secs_f64();
        let offset = self.value - self.target;
        let velocity = capped(offset, self.velocity, frequency);
        let (offset, velocity) = step(offset, velocity, frequency, time);
        self.value = self.target + offset;
        self.velocity = velocity;
        // A panel's `set` can be later than the frame that settles it, and that time must
        // not count twice.
        self.run = Some(last.max(now));
    }

    fn frequency(&self) -> Option<f64> {
        let response = motion::length(self.response);
        (!response.is_zero()).then(|| TAU / response.as_secs_f64())
    }
}

fn step(offset: f64, velocity: f64, frequency: f64, time: f64) -> (f64, f64) {
    let drift = velocity + frequency * offset;
    let decay = (-frequency * time).exp();
    (
        (offset + drift * time) * decay,
        (velocity - frequency * drift * time) * decay,
    )
}

/// The spring passes its target only when it heads there faster than this.
fn capped(offset: f64, velocity: f64, frequency: f64) -> f64 {
    let toward = velocity * offset <= 0.0;
    if toward && velocity.abs() > frequency * offset.abs() { -frequency * offset } else { velocity }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anim::motion::{State, isolate};

    const MS: Duration = Duration::from_millis(1);
    const FREQUENCY: f64 = TAU / 0.18;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6
    }

    #[test]
    fn a_step_does_not_depend_on_the_frame_rate() {
        let once = step(100.0, -300.0, FREQUENCY, 0.05);
        assert!(close(once.0, 45.311_203_597_536_57));
        assert!(close(once.1, -1_024.610_302_128_722));
        for frames in [2, 3, 12, 500] {
            let mut steps = (100.0, -300.0);
            for _ in 0..frames {
                steps = step(
                    steps.0,
                    steps.1,
                    FREQUENCY,
                    0.05 / f64::from(frames),
                );
            }
            assert!(
                close(steps.0, once.0) && close(steps.1, once.1),
                "{frames}: {steps:?}"
            );
        }
    }

    #[test]
    fn the_velocity_is_the_slope_of_the_position() {
        let (offset, velocity) = step(100.0, -300.0, FREQUENCY, 0.05);
        let (next, _) = step(100.0, -300.0, FREQUENCY, 0.05 + 1e-7);
        assert!(((next - offset) / 1e-7 - velocity).abs() < 0.1);
    }

    #[test]
    fn it_runs_to_the_target_without_a_bounce() {
        let start = Instant::now();
        let mut height = Spring::new(100.0);
        assert!(height.set(0.0, start));
        assert_eq!(height.value(), 100.0);
        assert!(height.settle(start, 1.0));
        assert_eq!(height.value(), 100.0);
        let mut last = height.value;
        for ms in 1..190 {
            assert!(height.settle(start + ms * MS, 1.0));
            assert!(
                height.value > 0.0 && height.value < last,
                "{ms} ms"
            );
            last = height.value;
        }
        height.settle(start + 190 * MS, 1.0);
        assert!(close(height.value, 1.005_315_950_289_376));
        assert!(close(height.velocity, -30.494_270_411_038_023));
    }

    #[test]
    fn a_new_target_on_the_way_is_never_crossed() {
        // The launcher's box: 72 to 507, and a second key cuts the list. The numbers are the
        // preview's.
        for (gap, next, value, before, after, later) in [
            (
                45,
                327.0,
                274.529_017_685_275_16,
                4_958.248_855_649_505,
                1_831.582_806_295_328,
                [276.329_002_072_376, 300.894_954_803_910_6, 320.538_476_043_287_1],
            ),
            (
                80,
                447.0,
                405.926_120_712_714_6,
                2_597.855_491_208_34,
                1_433.748_860_259_665_2,
                [407.335_134_574_725_54, 426.565_172_446_325_5, 441.941_969_002_637_7],
            ),
        ] {
            let start = Instant::now();
            let mut height = Spring::new(72.0);
            height.set(507.0, start);
            let turn = start + gap * MS;
            height.settle(turn, 1.0);
            assert!(close(height.value, value) && close(height.velocity, before));
            let shown = height.value;
            assert!(height.set(next, turn));
            assert_eq!(height.value, shown, "the position has no break");
            height.settle(turn, 1.0);
            assert_eq!(height.value, shown);
            assert!(close(height.velocity, after), "the speed is cut");
            let mut last = shown;
            let mut frame = turn;
            while height.moving() {
                frame += MS;
                height.settle(frame, 1.0);
                assert!(height.value > last && height.value <= height.target);
                assert!(height.value - last < 2.0, "no jump");
                last = height.value;
                for (ms, value) in [1, 20, 60].into_iter().zip(later) {
                    if frame == turn + ms * MS {
                        assert!(close(height.value, value), "{ms} ms after");
                    }
                }
            }
            assert_eq!(height.value(), next);
        }
    }

    #[test]
    fn a_reversal_keeps_its_velocity_and_turns() {
        let start = Instant::now();
        let mut x = Spring::new(0.0);
        x.set(100.0, start);
        let turn = start + 60 * MS;
        x.settle(turn, 1.0);
        let (value, velocity) = (x.value, x.velocity);
        assert!(close(value, 61.894_160_917_895_49) && close(velocity, 900.288_579_517_528_4));
        x.set(-50.0, turn);
        assert_eq!((x.value, x.velocity), (value, velocity));
        let mut peak = value;
        let mut ms = 0;
        while x.moving() {
            ms += 1;
            x.settle(turn + ms * MS, 1.0);
            peak = peak.max(x.value);
            assert!(x.value >= -50.0);
            if ms == 100 {
                assert!(close(x.value, -31.939_906_434_008_09));
            }
        }
        assert!((peak - 64.156).abs() < 0.01, "{peak}");
        assert_eq!(x.value(), -50.0);
    }

    #[test]
    fn it_rests_within_half_a_physical_pixel_and_snaps() {
        let rest = |scale_factor: f32| {
            let start = Instant::now();
            let mut height = Spring::new(0.0);
            height.set(360.0, start);
            let mut ms = 0;
            let mut last = 0.0;
            while height.settle(start + ms * MS, scale_factor) {
                last = height.value;
                ms += 1;
            }
            assert_eq!(height.value(), 360.0);
            assert_eq!(height.velocity(), 0.0);
            assert!(!height.moving());
            assert!(!height.settle(start + 2 * ms * MS, scale_factor));
            assert!((360.0 - last) * f64::from(scale_factor) >= 0.5);
            assert!((360.0 - last) * f64::from(scale_factor) < 0.52);
            ms
        };
        assert_eq!(
            (rest(1.0), rest(1.25), rest(2.0)),
            (255, 262, 277)
        );
    }

    #[test]
    fn a_fast_spring_does_not_rest_as_it_passes_its_start() {
        // The new target is where it is now, but it still heads away at speed.
        let start = Instant::now();
        let mut x = Spring::new(0.0);
        x.set(100.0, start);
        let turn = start + 40 * MS;
        x.settle(turn, 1.0);
        let here = x.value() - 0.1;
        x.set(here, turn);
        assert!(
            x.settle(turn, 1.0),
            "a second settle in one frame"
        );
        assert!(x.settle(turn + MS / 10, 1.0));
        x.settle(turn + 20 * MS, 1.0);
        assert!(x.value() > here + 5.0);
    }

    #[test]
    fn a_frame_older_than_the_target_counts_no_time_twice() {
        let start = Instant::now();
        let mut late = Spring::new(0.0);
        late.set(100.0, start + 3 * MS);
        assert!(late.settle(start, 1.0));
        assert_eq!(late.value(), 0.0);
        late.settle(start + 20 * MS, 1.0);
        let mut plain = Spring::new(0.0);
        plain.set(100.0, start + 3 * MS);
        plain.settle(start + 20 * MS, 1.0);
        assert_eq!(late.value, plain.value);
    }

    #[test]
    fn the_same_target_and_a_jump_need_no_frames() {
        let start = Instant::now();
        let mut x = Spring::new(4.0);
        assert!(!x.set(4.0, start) && !x.moving());
        x.set(50.0, start);
        assert!(!x.set(50.0, start + 10 * MS) && x.moving());
        x.jump(80.0);
        assert_eq!(
            (x.value(), x.target(), x.velocity()),
            (80.0, 80.0, 0.0)
        );
        assert!(!x.settle(start + 20 * MS, 1.0));
        x.set(0.0, start + 500 * MS);
        x.settle(start + 500 * MS, 1.0);
        assert_eq!(x.value(), 80.0, "the time at rest does not count");
    }

    #[test]
    fn a_zero_response_jumps() {
        let start = Instant::now();
        let mut x = Spring::new(0.0).response(Duration::ZERO);
        assert!(x.set(10.0, start), "its surface must draw once");
        assert_eq!(x.value(), 10.0);
        assert!(!x.settle(start, 1.0));
        assert_eq!((x.value(), x.velocity()), (10.0, 0.0));
    }

    #[test]
    fn the_scale_stretches_the_response_and_off_lands() {
        let _motion = isolate(State { scale: 2.0, on: true });
        let start = Instant::now();
        let mut slow = Spring::new(100.0);
        slow.set(0.0, start);
        slow.settle(start + 380 * MS, 1.0);
        assert!(close(slow.value, 1.005_315_950_289_376));

        let mut x = Spring::new(100.0);
        x.set(0.0, start);
        assert!(x.settle(start + 50 * MS, 1.0));
        motion::set_scale(20.0);
        let shown = x.value;
        x.settle(start + 50 * MS, 1.0);
        assert_eq!(x.value, shown);
        for ms in 51..5_000 {
            x.settle(start + ms * MS, 1.0);
            assert!(
                x.value >= 0.0,
                "a slower spring still does not cross"
            );
        }
        x.set(100.0, start + 5_000 * MS);
        x.settle(start + 5_010 * MS, 1.0);
        motion::set_on(false);
        assert!(!x.settle(start + 5_020 * MS, 1.0));
        assert_eq!((x.value(), x.velocity()), (100.0, 0.0));
        assert!(x.set(7.0, start + 5_030 * MS));
        assert_eq!(x.value(), 7.0);
        assert!(!x.settle(start + 5_030 * MS, 1.0));
    }
}
