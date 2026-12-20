//! Sizes: the pixel size for a scale, swaybg's centered crop, the box step and the fill's memory.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub width: u32,
    pub height: u32,
}

impl Size {
    pub const fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scale {
    /// `wp_fractional_scale_v1`'s preferred scale, in 120ths.
    Fractional(u32),
    /// `wl_surface.preferred_buffer_scale`.
    Integer(u32),
}

/// Each side is the logical side times the scale, rounded to the nearest pixel with halves up.
pub fn pixel_size(logical: Size, scale: Scale) -> Size {
    let side = |logical: u32| -> u32 {
        let pixels = match scale {
            Scale::Fractional(scale) => (u64::from(logical) * u64::from(scale) + 60) / 120,
            Scale::Integer(scale) => u64::from(logical) * u64::from(scale.max(1)),
        };
        u32::try_from(pixels.max(1)).unwrap_or(u32::MAX)
    };
    Size::new(side(logical.width), side(logical.height))
}

/// The centered part of `source` with the aspect ratio of `target`. Both sizes are nonzero.
pub fn crop(source: Size, target: Size) -> Rect {
    let (source_width, source_height) = (u64::from(source.width), u64::from(source.height));
    let (target_width, target_height) = (u64::from(target.width), u64::from(target.height));
    if source_width * target_height > target_width * source_height {
        let width = rounded(source_height * target_width, target_height).clamp(1, source_width);
        Rect {
            x: ((source_width - width) / 2) as u32,
            y: 0,
            width: width as u32,
            height: source.height,
        }
    } else {
        let height = rounded(source_width * target_height, target_width).clamp(1, source_height);
        Rect {
            x: 0,
            y: ((source_height - height) / 2) as u32,
            width: source.width,
            height: height as u32,
        }
    }
}

fn rounded(numerator: u64, denominator: u64) -> u64 {
    (numerator * 2 + denominator) / (denominator * 2)
}

/// Averages `factor_x` by `factor_y` blocks of `rect`, which holds a whole number of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoxStep {
    pub rect: Rect,
    pub factor_x: u32,
    pub factor_y: u32,
}

impl BoxStep {
    pub fn output(&self) -> Size {
        Size::new(
            self.rect.width / self.factor_x,
            self.rect.height / self.factor_y,
        )
    }
}

/// The box step that leaves at most twice the target on each axis, or `None` when the crop is
/// already that small. The remainder of each side is cut evenly from both ends.
pub fn box_step(crop: Rect, target: Size) -> Option<BoxStep> {
    let factor = |side: u32, target: u32| side.div_ceil(target.saturating_mul(2).max(1));
    let (factor_x, factor_y) = (
        factor(crop.width, target.width),
        factor(crop.height, target.height),
    );
    if factor_x <= 1 && factor_y <= 1 {
        return None;
    }
    let width = crop.width / factor_x * factor_x;
    let height = crop.height / factor_y * factor_y;
    Some(BoxStep {
        rect: Rect {
            x: crop.x + (crop.width - width) / 2,
            y: crop.y + (crop.height - height) / 2,
            width,
            height,
        },
        factor_x,
        factor_y,
    })
}

/// An upper bound of the bytes a fill holds at once: the RGB source, the box step's output,
/// `image`'s f32 RGBA intermediate (its input width times the target height) and the result.
pub fn fill_bytes(source: Size, target: Size) -> u64 {
    let area = |size: Size| u64::from(size.width) * u64::from(size.height);
    let rect = crop(source, target);
    let (boxed, input) = match box_step(rect, target) {
        Some(step) => (area(step.output()) * 3, step.output()),
        None => (0, Size::new(rect.width, rect.height)),
    };
    area(source) * 3
        + boxed
        + u64::from(input.width) * u64::from(target.height) * 16
        + area(target) * 3
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: u32, y: u32, width: u32, height: u32) -> Rect {
        Rect { x, y, width, height }
    }

    #[test]
    fn crops_the_centered_part_with_the_target_ratio() {
        let source = Size::new(4334, 2438);
        assert_eq!(
            crop(source, Size::new(3440, 1440)),
            rect(0, 312, 4334, 1814),
            "a wider target keeps the full width"
        );
        assert_eq!(
            crop(source, Size::new(1080, 1920)),
            rect(1481, 0, 1371, 2438),
            "a taller target keeps the full height"
        );
        assert_eq!(
            crop(Size::new(1920, 1080), Size::new(1280, 720)),
            rect(0, 0, 1920, 1080),
            "an equal ratio keeps everything"
        );
        assert_eq!(
            crop(Size::new(3440, 1440), Size::new(3440, 1440)),
            rect(0, 0, 3440, 1440),
            "the same size keeps everything"
        );
    }

    #[test]
    fn crops_odd_sizes_and_rounds_at_the_edges() {
        assert_eq!(
            crop(Size::new(1001, 1000), Size::new(1000, 1000)),
            rect(0, 0, 1000, 1000),
            "one spare column is cut from the right"
        );
        assert_eq!(
            crop(Size::new(1002, 1000), Size::new(1000, 1000)),
            rect(1, 0, 1000, 1000),
            "two spare columns are cut one from each side"
        );
        assert_eq!(
            crop(Size::new(7, 5), Size::new(3, 2)),
            rect(0, 0, 7, 5),
            "7 x 4.67 rounds up to the full height"
        );
        assert_eq!(
            crop(Size::new(9, 5), Size::new(4, 3)),
            rect(1, 0, 7, 5),
            "6.67 columns round up to 7"
        );
        assert_eq!(
            crop(Size::new(5, 9), Size::new(2, 1)),
            rect(0, 3, 5, 3),
            "2.5 rows round up to 3"
        );
    }

    #[test]
    fn crops_extreme_ratios_to_at_least_a_pixel() {
        let target = Size::new(3440, 1440);
        assert_eq!(
            crop(Size::new(1, 4096), target),
            rect(0, 2047, 1, 1),
            "a 1 x 4096 column keeps one pixel from its middle"
        );
        assert_eq!(
            crop(Size::new(4096, 1), target),
            rect(2047, 0, 2, 1),
            "a 4096 x 1 row keeps 2.39 columns, rounded to 2"
        );
        assert_eq!(
            crop(Size::new(16384, 16384), Size::new(16384, 1)),
            rect(0, 8191, 16384, 1)
        );
        assert_eq!(crop(Size::new(1, 1), target), rect(0, 0, 1, 1));
    }

    #[test]
    fn the_box_step_leaves_at_most_twice_the_target() {
        let target = Size::new(3440, 1440);
        let maintainer = crop(Size::new(4334, 2438), target);
        assert_eq!(
            box_step(maintainer, target),
            None,
            "4334 x 1814 is under twice the target"
        );

        let forty = crop(Size::new(8000, 5000), target);
        assert_eq!(forty, rect(0, 825, 8000, 3349));
        let step = box_step(forty, target).unwrap();
        assert_eq!(
            step,
            BoxStep { rect: rect(0, 825, 8000, 3348), factor_x: 2, factor_y: 2 },
            "the odd row is cut"
        );
        assert_eq!(step.output(), Size::new(4000, 1674));

        let step = box_step(rect(0, 0, 16384, 300), Size::new(1000, 200)).unwrap();
        assert_eq!(
            step,
            BoxStep { rect: rect(2, 0, 16380, 300), factor_x: 9, factor_y: 1 },
            "only the long axis, with the four spare columns cut two from each side"
        );
        assert_eq!(step.output(), Size::new(1820, 300));

        for (source, target) in [
            (Size::new(16384, 2441), Size::new(1, 1)),
            (Size::new(6881, 2881), Size::new(3440, 1440)),
            (Size::new(7000, 7000), Size::new(1920, 1080)),
            (Size::new(16384, 16384), Size::new(16384, 1)),
        ] {
            let crop = crop(source, target);
            let output = box_step(crop, target)
                .map_or(Size::new(crop.width, crop.height), |step| {
                    step.output()
                });
            assert!(
                output.width <= target.width * 2 && output.height <= target.height * 2,
                "{source:?} to {target:?} gives {output:?}"
            );
            assert!(
                output.width >= target.width.min(crop.width)
                    && output.height >= target.height.min(crop.height),
                "never below the target: {source:?} to {target:?} gives {output:?}"
            );
        }
    }

    #[test]
    fn the_fill_bytes_match_the_measured_peaks() {
        let mib = |bytes: u64| bytes as f64 / f64::from(1 << 20);
        let target = Size::new(3440, 1440);
        let live = fill_bytes(Size::new(4334, 2438), target);
        assert_eq!(live, 31_698_876 + 99_855_360 + 14_860_800);
        assert!(
            (139.0..140.0).contains(&mib(live)),
            "142 MiB measured in a guest, with the process's own pages"
        );
        let forty = fill_bytes(Size::new(8000, 5000), target);
        assert_eq!(
            forty,
            120_000_000 + 20_088_000 + 92_160_000 + 14_860_800
        );
        assert!(
            (235.0..236.0).contains(&mib(forty)),
            "239 MiB measured"
        );
        let review = fill_bytes(Size::new(6000, 6000), Size::new(8192, 8192));
        assert_eq!(review, 108_000_000 + 786_432_000 + 201_326_592);
        assert!(
            (1044.0..1046.0).contains(&mib(review)),
            "the review's 6000 x 6000 on 8192 x 8192"
        );
        assert_eq!(
            fill_bytes(Size::new(16384, 2441), Size::new(16384, 16384)),
            16384 * 2441 * 3 + 2441 * 16384 * 16 + 16384 * 16384 * 3,
            "no overflow at the side limits"
        );
    }

    #[test]
    fn pixel_size_rounds_halves_up() {
        let logical = Size::new(2293, 960);
        assert_eq!(
            pixel_size(logical, Scale::Fractional(120)),
            logical
        );
        assert_eq!(
            pixel_size(logical, Scale::Fractional(180)),
            Size::new(3440, 1440),
            "3439.5 rounds up"
        );
        assert_eq!(
            pixel_size(Size::new(853, 480), Scale::Fractional(150)),
            Size::new(1066, 600),
            "1066.25 rounds down"
        );
        assert_eq!(
            pixel_size(Size::new(1281, 719), Scale::Fractional(150)),
            Size::new(1601, 899),
            "1601.25 and 898.75"
        );
        assert_eq!(
            pixel_size(Size::new(1920, 1080), Scale::Fractional(240)),
            Size::new(3840, 2160)
        );
        assert_eq!(
            pixel_size(Size::new(1, 1), Scale::Fractional(1)),
            Size::new(1, 1),
            "never below one pixel"
        );
    }

    #[test]
    fn pixel_size_with_an_integer_scale() {
        let logical = Size::new(1280, 720);
        assert_eq!(pixel_size(logical, Scale::Integer(1)), logical);
        assert_eq!(
            pixel_size(logical, Scale::Integer(2)),
            Size::new(2560, 1440)
        );
        assert_eq!(
            pixel_size(logical, Scale::Integer(0)),
            logical,
            "a zero scale counts as 1"
        );
        assert_eq!(
            pixel_size(Size::new(u32::MAX, 1), Scale::Integer(2)),
            Size::new(u32::MAX, 2),
            "saturates"
        );
    }
}
