//! One gain over a bright blurred wallpaper, so the white text on it stays readable.

const CEILING: f32 = 0.48;
const SHARE: u64 = 90;

pub fn tone_down(rgba: &mut [u8]) {
    let gain = gain(rgba);
    if gain >= 1.0 {
        return;
    }
    let table: [u8; 256] = std::array::from_fn(|value| (value as f32 * gain).round() as u8);
    for pixel in rgba.as_chunks_mut::<4>().0 {
        for channel in &mut pixel[..3] {
            *channel = table[usize::from(*channel)];
        }
    }
}

fn gain(rgba: &[u8]) -> f32 {
    let p90 = percentile_luma(rgba);
    if p90 <= CEILING { 1.0 } else { CEILING / p90 }
}

fn percentile_luma(rgba: &[u8]) -> f32 {
    let mut counts = [0u64; 256];
    for pixel in rgba.as_chunks::<4>().0 {
        counts[usize::from(luma(pixel))] += 1;
    }
    let total: u64 = counts.iter().sum();
    let wanted = (total * SHARE).div_ceil(100);
    let mut seen = 0;
    for (value, count) in counts.iter().enumerate() {
        seen += count;
        if seen >= wanted {
            return value as f32 / 255.0;
        }
    }
    0.0
}

fn luma(pixel: &[u8; 4]) -> u8 {
    let [r, g, b, a] = pixel.map(u32::from);
    (((2126 * r + 7152 * g + 722 * b) * a + 5000 * 255) / (10_000 * 255)) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gradient(top: [u8; 3], bottom: [u8; 3]) -> Vec<u8> {
        translucent(top, bottom, 255)
    }

    fn translucent(top: [u8; 3], bottom: [u8; 3], alpha: u8) -> Vec<u8> {
        let (width, height) = (64, 36);
        let mut pixels = Vec::with_capacity(width * height * 4);
        for y in 0..height {
            let t = y as f32 / height as f32;
            for _ in 0..width {
                for (a, b) in top.iter().zip(bottom) {
                    pixels.push((f32::from(*a) * (1.0 - t) + f32::from(b) * t).round() as u8);
                }
                pixels.push(alpha);
            }
        }
        pixels
    }

    #[test]
    fn a_bright_picture_comes_down_to_the_ceiling() {
        let mut pixels = gradient([0xf4, 0xf1, 0xea], [0xc4, 0xd9, 0xec]);
        assert!(percentile_luma(&pixels) > 0.9);
        tone_down(&mut pixels);
        assert!(
            (percentile_luma(&pixels) - CEILING).abs() <= 1.0 / 255.0,
            "p90 luma {}",
            percentile_luma(&pixels)
        );
        assert!(
            pixels
                .as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| pixel[3] == 255),
            "alpha stays"
        );
    }

    #[test]
    fn a_dark_picture_stays_as_it_is() {
        let mut pixels = gradient([0x1e, 0x26, 0x38], [0x05, 0x06, 0x0a]);
        pixels[..64 * 4].fill(0xff);
        let before = pixels.clone();
        tone_down(&mut pixels);
        assert_eq!(
            pixels, before,
            "a bright row on a dark picture stays bright"
        );
    }

    #[test]
    fn invisible_pixels_count_as_the_dark_behind_them() {
        let mut pixels = translucent([0xff; 3], [0xff; 3], 0);
        let visible = gradient([0x1e, 0x26, 0x38], [0x05, 0x06, 0x0a]);
        pixels[..64 * 3 * 4].copy_from_slice(&visible[..64 * 3 * 4]);
        let before = pixels.clone();
        tone_down(&mut pixels);
        assert_eq!(
            pixels, before,
            "white nobody sees darkens nothing"
        );
    }

    #[test]
    fn a_translucent_picture_comes_down_as_it_shows() {
        let mut pixels = translucent([0xf4, 0xf1, 0xea], [0xc4, 0xd9, 0xec], 200);
        assert!(percentile_luma(&pixels) > 0.7);
        tone_down(&mut pixels);
        assert!(
            (percentile_luma(&pixels) - CEILING).abs() <= 1.0 / 255.0,
            "p90 shown luma {}",
            percentile_luma(&pixels)
        );
        assert!(
            pixels
                .as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| pixel[3] == 200),
            "alpha stays"
        );
    }

    #[test]
    fn nothing_and_black_stay() {
        let mut empty: Vec<u8> = Vec::new();
        tone_down(&mut empty);
        let mut black = vec![0, 0, 0, 255];
        tone_down(&mut black);
        assert_eq!(black, [0, 0, 0, 255]);
    }
}
