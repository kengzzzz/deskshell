//! The picture: where it lives, the bounded read and decode, and the fill of one buffer size.

use std::env;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{Cursor, Read};
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};

use image::imageops::{self, FilterType};
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageReader, Limits, RgbImage};

use crate::geometry::{BoxStep, Size, box_step, crop};

pub const MAX_FILE: u64 = 64 << 20;
pub const MAX_SIDE: u32 = 16_384;
/// Checked from the header, before the decoder allocates anything, since a progressive JPEG
/// needs scratch memory that `max_alloc` does not count.
const MAX_PIXELS: u64 = 40_000_000;
const MAX_ALLOC: u64 = 512 << 20;
/// Over this [`fill_bytes`](crate::geometry::fill_bytes) an output gets the solid fill.
pub const MAX_FILL: u64 = 768 << 20;
/// Hyprland's default `misc:background_color`, shown under clear pixels and as the solid fill.
pub const BACKGROUND: [u8; 3] = [0x11, 0x11, 0x11];

pub fn path() -> Option<PathBuf> {
    path_in(
        env::var_os("XDG_CONFIG_HOME").as_deref(),
        env::var_os("HOME").as_deref(),
    )
}

fn path_in(config_home: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf> {
    let config = config_home
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            home.filter(|home| !home.is_empty())
                .map(|home| Path::new(home).join(".config"))
        })?;
    Some(config.join("deskshell/wallpaper.png"))
}

pub struct Picture {
    rgb: RgbImage,
}

impl Picture {
    pub fn load(path: &Path) -> Result<Self, String> {
        let bytes = read_regular(path, MAX_FILE)?;
        Self::decode(&bytes)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        let image =
            panic::catch_unwind(AssertUnwindSafe(|| decode(bytes))).map_err(|payload| {
                let message = payload
                    .downcast_ref::<&str>()
                    .copied()
                    .or_else(|| {
                        payload
                            .downcast_ref::<String>()
                            .map(String::as_str)
                    })
                    .unwrap_or("no message");
                format!("the decoder panicked: {message}")
            })??;
        Ok(Self { rgb: image })
    }

    pub fn size(&self) -> Size {
        Size::new(self.rgb.width(), self.rgb.height())
    }

    /// swaybg's fill mode: the centered crop with the target's ratio, scaled to it. A crop over
    /// twice the target is box averaged first, so the scale's intermediate stays bounded.
    pub fn render(&self, target: Size) -> RgbImage {
        let rect = crop(self.size(), target);
        let (width, height) = (target.width, target.height);
        match box_step(rect, target) {
            Some(step) => imageops::resize(
                &self.shrink(step),
                width,
                height,
                FilterType::Triangle,
            ),
            None => {
                let view = imageops::crop_imm(&self.rgb, rect.x, rect.y, rect.width, rect.height);
                imageops::resize(&*view, width, height, FilterType::Triangle)
            }
        }
    }

    fn shrink(&self, step: BoxStep) -> RgbImage {
        let output = step.output();
        let (factor_x, factor_y) = (step.factor_x as usize, step.factor_y as usize);
        let row_bytes = output.width as usize * 3;
        let stride = self.rgb.width() as usize * 3;
        let area = (factor_x * factor_y) as u64;
        let mut shrunk = RgbImage::new(output.width, output.height);
        let mut sums = vec![0u64; row_bytes];
        for (y, row) in shrunk
            .chunks_exact_mut(row_bytes)
            .enumerate()
        {
            sums.fill(0);
            for source_y in 0..factor_y {
                let start = (step.rect.y as usize + y * factor_y + source_y) * stride
                    + step.rect.x as usize * 3;
                let source = &self.rgb.as_raw()[start..start + row_bytes * factor_x];
                for (sum, block) in sums
                    .as_chunks_mut::<3>()
                    .0
                    .iter_mut()
                    .zip(source.chunks_exact(factor_x * 3))
                {
                    for pixel in block.as_chunks::<3>().0 {
                        for (sum, channel) in sum.iter_mut().zip(pixel) {
                            *sum += u64::from(*channel);
                        }
                    }
                }
            }
            for (out, sum) in row.iter_mut().zip(&sums) {
                *out = ((sum + area / 2) / area) as u8;
            }
        }
        shrunk
    }
}

/// Refuses anything but a regular file and stops after `max + 1` bytes, so a file that grows
/// or lies about its size takes no more memory. The open does not block on a FIFO.
fn read_regular(path: &Path, max: u64) -> Result<Vec<u8>, String> {
    let flags = rustix::fs::OFlags::RDONLY
        | rustix::fs::OFlags::NONBLOCK
        | rustix::fs::OFlags::NOCTTY
        | rustix::fs::OFlags::CLOEXEC;
    let fd =
        rustix::fs::open(path, flags, rustix::fs::Mode::empty()).map_err(|err| err.to_string())?;
    let file = File::from(fd);
    let metadata = file
        .metadata()
        .map_err(|err| err.to_string())?;
    if !metadata.file_type().is_file() {
        return Err(String::from("not a regular file"));
    }
    if metadata.len() > max {
        return Err(format!("{} bytes is too large", metadata.len()));
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(max + 1)
        .read_to_end(&mut bytes)
        .map_err(|err| err.to_string())?;
    if bytes.len() as u64 > max {
        return Err(format!("more than {max} bytes"));
    }
    Ok(bytes)
}

fn decode(bytes: &[u8]) -> Result<RgbImage, String> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|err| err.to_string())?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_ALLOC);
    reader.limits(limits.clone());
    let mut decoder = reader
        .into_decoder()
        .map_err(|err| err.to_string())?;
    let (width, height) = decoder.dimensions();
    if u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(format!(
            "{width}x{height} is more than {} megapixels",
            MAX_PIXELS / 1_000_000
        ));
    }
    limits
        .reserve(decoder.total_bytes())
        .map_err(|err| err.to_string())?;
    let orientation = decoder
        .orientation()
        .unwrap_or(Orientation::NoTransforms);
    let image = DynamicImage::from_decoder(decoder).map_err(|err| err.to_string())?;
    let mut image = DynamicImage::ImageRgb8(flatten(image));
    image.apply_orientation(orientation);
    Ok(image.into_rgb8())
}

/// Composites transparent pixels over [`BACKGROUND`], since `XRGB8888` has no alpha.
fn flatten(image: DynamicImage) -> RgbImage {
    if !image.color().has_alpha() {
        return image.into_rgb8();
    }
    let rgba = image.into_rgba8();
    let (width, height) = rgba.dimensions();
    let mut raw = rgba.into_raw();
    let pixels = raw.len() / 4;
    // In place: pixel i moves from 4i to 3i, which never passes a pixel not yet read.
    for i in 0..pixels {
        let [red, green, blue, alpha] =
            [raw[4 * i], raw[4 * i + 1], raw[4 * i + 2], raw[4 * i + 3]];
        raw[3 * i..3 * i + 3].copy_from_slice(&over_background([red, green, blue], alpha));
    }
    raw.truncate(pixels * 3);
    raw.shrink_to_fit();
    RgbImage::from_raw(width, height, raw).expect("three bytes for each pixel")
}

fn over_background(color: [u8; 3], alpha: u8) -> [u8; 3] {
    let alpha = u32::from(alpha);
    let mut out = [0; 3];
    for ((out, color), background) in out
        .iter_mut()
        .zip(color)
        .zip(BACKGROUND)
    {
        let mixed = u32::from(color) * alpha + u32::from(background) * (255 - alpha);
        *out = ((mixed + 127) / 255) as u8;
    }
    out
}

/// One row of 8-bit RGB as `wl_shm` `XRGB8888`, which is little-endian B, G, R, X in memory.
pub fn pack_row(rgb: &[u8], out: &mut [u8]) {
    for (source, target) in rgb
        .as_chunks::<3>()
        .0
        .iter()
        .zip(out.as_chunks_mut::<4>().0)
    {
        *target = [source[2], source[1], source[0], 0xff];
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::Instant;

    use image::{ImageFormat, Rgb, Rgba, RgbaImage};

    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!(
            "deskshell-wallpaper-{tag}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn encode(image: &DynamicImage, format: ImageFormat) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        image
            .write_to(&mut bytes, format)
            .unwrap();
        bytes.into_inner()
    }

    fn gradient(width: u32, height: u32) -> RgbImage {
        RgbImage::from_fn(width, height, |x, y| {
            Rgb([(x * 255 / (width - 1).max(1)) as u8, (y * 255 / (height - 1).max(1)) as u8, 160])
        })
    }

    #[test]
    fn the_path_follows_the_avatar_rules() {
        let os = |text: &'static str| Some(OsStr::new(text));
        assert_eq!(
            path_in(os("/cfg"), os("/home/user")),
            Some(PathBuf::from("/cfg/deskshell/wallpaper.png"))
        );
        assert_eq!(
            path_in(os(""), os("/home/user")),
            Some(PathBuf::from(
                "/home/user/.config/deskshell/wallpaper.png"
            )),
            "an empty XDG_CONFIG_HOME counts as unset"
        );
        assert_eq!(
            path_in(None, os("/home/user")),
            Some(PathBuf::from(
                "/home/user/.config/deskshell/wallpaper.png"
            ))
        );
        assert_eq!(
            path_in(None, os("")),
            None,
            "an empty HOME counts as unset"
        );
        assert_eq!(path_in(None, None), None);
        assert_eq!(
            path_in(os("/cfg"), None),
            Some(PathBuf::from("/cfg/deskshell/wallpaper.png"))
        );
    }

    #[test]
    fn reads_png_and_jpeg_by_content() {
        let dir = scratch("formats");
        let image = DynamicImage::ImageRgb8(gradient(64, 32));
        let png = dir.join("wallpaper.png");
        fs::write(&png, encode(&image, ImageFormat::Png)).unwrap();
        let picture = Picture::load(&png).unwrap();
        assert_eq!(picture.size(), Size::new(64, 32));
        assert_eq!(picture.rgb, gradient(64, 32), "PNG is lossless");

        let jpeg = dir.join("named-like-a.png");
        fs::write(&jpeg, encode(&image, ImageFormat::Jpeg)).unwrap();
        let picture = Picture::load(&jpeg).unwrap();
        assert_eq!(
            picture.size(),
            Size::new(64, 32),
            "a JPEG behind a .png name"
        );

        let link = dir.join("link.png");
        std::os::unix::fs::symlink(&png, &link).unwrap();
        assert!(
            Picture::load(&link).is_ok(),
            "a symlink is followed"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn bad_files_give_an_error_for_the_solid_fill() {
        let dir = scratch("bad");
        assert!(
            Picture::load(&dir.join("missing.png")).is_err(),
            "a missing file"
        );
        assert!(Picture::load(&dir).is_err(), "a directory");

        let fifo = dir.join("fifo.png");
        rustix::fs::mknodat(
            rustix::fs::CWD,
            &fifo,
            rustix::fs::FileType::Fifo,
            rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
            0,
        )
        .unwrap();
        let start = Instant::now();
        assert!(
            Picture::load(&fifo).is_err(),
            "a FIFO, refused without blocking"
        );
        assert!(start.elapsed().as_secs() < 5);

        let sparse = dir.join("sparse.png");
        File::create(&sparse)
            .unwrap()
            .set_len(MAX_FILE + 1)
            .unwrap();
        let error = Picture::load(&sparse).err().unwrap();
        assert!(
            error.contains("too large"),
            "over the size limit: {error}"
        );
        assert!(
            read_regular(&sparse, MAX_FILE + 1).is_ok(),
            "at the limit"
        );

        let broken = dir.join("broken.png");
        let mut bytes = encode(
            &DynamicImage::ImageRgb8(gradient(64, 64)),
            ImageFormat::Png,
        );
        bytes.truncate(bytes.len() / 2);
        fs::write(&broken, &bytes).unwrap();
        assert!(Picture::load(&broken).is_err(), "a truncated PNG");
        fs::write(&broken, b"not a picture at all").unwrap();
        assert!(
            Picture::load(&broken).is_err(),
            "an unknown format"
        );

        let wide = dir.join("wide.png");
        let image = DynamicImage::ImageLuma8(image::GrayImage::new(MAX_SIDE + 1, 1));
        fs::write(&wide, encode(&image, ImageFormat::Png)).unwrap();
        let error = Picture::load(&wide).err().unwrap();
        assert!(
            error.contains("limit"),
            "over the decoder's side limit: {error}"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = !0u32;
        for byte in bytes {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                crc = if crc & 1 == 1 { (crc >> 1) ^ 0xedb8_8320 } else { crc >> 1 };
            }
        }
        !crc
    }

    /// A PNG whose header claims a size, with a stub image data chunk.
    fn png_header(width: u32, height: u32) -> Vec<u8> {
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut chunk = |kind: &[u8], data: &[u8]| {
            png.extend_from_slice(&(data.len() as u32).to_be_bytes());
            let start = png.len();
            png.extend_from_slice(kind);
            png.extend_from_slice(data);
            let crc = crc32(&png[start..]);
            png.extend_from_slice(&crc.to_be_bytes());
        };
        let mut header = Vec::new();
        header.extend_from_slice(&width.to_be_bytes());
        header.extend_from_slice(&height.to_be_bytes());
        header.extend_from_slice(&[8, 6, 0, 0, 0]);
        chunk(b"IHDR", &header);
        chunk(
            b"IDAT",
            &[0x78, 0x9c, 0x03, 0x00, 0x00, 0x00, 0x00, 0x01],
        );
        chunk(b"IEND", &[]);
        png
    }

    #[test]
    fn the_decoder_limits_hold_before_any_pixel_is_read() {
        let error = Picture::decode(&png_header(12_000, 12_000))
            .err()
            .unwrap();
        assert!(
            error.contains("megapixels"),
            "144 megapixels: {error}"
        );
        let error = Picture::decode(&png_header(8000, 5001))
            .err()
            .unwrap();
        assert!(
            error.contains("megapixels"),
            "one row over 40 megapixels: {error}"
        );
        let error = Picture::decode(&png_header(8000, 5000))
            .err()
            .unwrap();
        assert!(
            !error.contains("megapixels") && !error.contains("limit"),
            "exactly 40 megapixels fails on its data: {error}"
        );
        let error = Picture::decode(&png_header(16_385, 2))
            .err()
            .unwrap();
        assert!(error.contains("limit"), "{error}");
        let error = Picture::decode(&png_header(4, 4))
            .err()
            .unwrap();
        assert!(
            !error.contains("limit"),
            "a small header fails on its data: {error}"
        );
    }

    /// A big-endian TIFF block with one orientation entry, as EXIF stores it.
    fn exif(orientation: u16) -> Vec<u8> {
        let mut tiff =
            b"MM\x00\x2a\x00\x00\x00\x08\x00\x01\x01\x12\x00\x03\x00\x00\x00\x01".to_vec();
        tiff.extend_from_slice(&orientation.to_be_bytes());
        tiff.extend_from_slice(&[0; 6]);
        tiff
    }

    fn with_png_exif(png: &[u8], tiff: &[u8]) -> Vec<u8> {
        let header_end = 8 + 4 + 4 + 13 + 4;
        let mut chunk = (tiff.len() as u32)
            .to_be_bytes()
            .to_vec();
        chunk.extend_from_slice(b"eXIf");
        chunk.extend_from_slice(tiff);
        let crc = crc32(&chunk[4..]);
        chunk.extend_from_slice(&crc.to_be_bytes());
        [&png[..header_end], &chunk, &png[header_end..]].concat()
    }

    fn with_jpeg_exif(jpeg: &[u8], tiff: &[u8]) -> Vec<u8> {
        let mut segment = vec![0xff, 0xe1];
        segment.extend_from_slice(&(2 + 6 + tiff.len() as u16).to_be_bytes());
        segment.extend_from_slice(b"Exif\0\0");
        segment.extend_from_slice(tiff);
        [&jpeg[..2], &segment, &jpeg[2..]].concat()
    }

    #[test]
    fn the_embedded_orientation_is_applied() {
        let corners = RgbImage::from_fn(3, 2, |x, y| match (x, y) {
            (0, 0) => Rgb([255, 0, 0]),
            (2, 0) => Rgb([0, 255, 0]),
            (0, 1) => Rgb([0, 0, 255]),
            _ => Rgb([255, 255, 255]),
        });
        let png = encode(
            &DynamicImage::ImageRgb8(corners.clone()),
            ImageFormat::Png,
        );
        let picture = Picture::decode(&with_png_exif(&png, &exif(6))).unwrap();
        assert_eq!(
            picture.rgb,
            imageops::rotate90(&corners),
            "orientation 6 turns it a quarter clockwise"
        );
        assert_eq!(picture.size(), Size::new(2, 3));
        assert_eq!(
            picture.rgb.get_pixel(1, 0),
            &Rgb([255, 0, 0]),
            "the top left goes top right"
        );

        let picture = Picture::decode(&with_png_exif(&png, &exif(3))).unwrap();
        assert_eq!(picture.rgb, imageops::rotate180(&corners));
        let picture = Picture::decode(&with_png_exif(&png, &exif(1))).unwrap();
        assert_eq!(picture.rgb, corners, "orientation 1 leaves it");
        let picture = Picture::decode(&with_png_exif(&png, &exif(42))).unwrap();
        assert_eq!(picture.rgb, corners, "a bad value is ignored");

        let jpeg = encode(
            &DynamicImage::ImageRgb8(gradient(64, 32)),
            ImageFormat::Jpeg,
        );
        let upright = Picture::decode(&jpeg).unwrap();
        let picture = Picture::decode(&with_jpeg_exif(&jpeg, &exif(8))).unwrap();
        assert_eq!(
            picture.rgb,
            imageops::rotate270(&upright.rgb),
            "a JPEG with orientation 8 turns a quarter counterclockwise"
        );
    }

    #[test]
    fn transparent_pixels_sit_on_the_background() {
        let rgba = RgbaImage::from_raw(
            4,
            1,
            vec![
                200, 100, 50, 255, //
                200, 100, 50, 0, //
                255, 255, 255, 128, //
                0, 0, 0, 128,
            ],
        )
        .unwrap();
        let picture = Picture::decode(&encode(
            &DynamicImage::ImageRgba8(rgba),
            ImageFormat::Png,
        ))
        .unwrap();
        assert_eq!(
            picture.rgb.as_raw(),
            &[200, 100, 50, 17, 17, 17, 136, 136, 136, 8, 8, 8],
            "opaque, clear and half covered pixels"
        );

        let mut row = [0; 16];
        pack_row(picture.rgb.as_raw(), &mut row);
        assert_eq!(
            row,
            [50, 100, 200, 255, 17, 17, 17, 255, 136, 136, 136, 255, 8, 8, 8, 255],
            "RGBA sources pack as B, G, R, X"
        );
    }

    #[test]
    fn rgb_and_other_layouts_pack_as_xrgb() {
        let mut row = [0; 8];
        pack_row(&[1, 2, 3, 4, 5, 6], &mut row);
        assert_eq!(row, [3, 2, 1, 255, 6, 5, 4, 255]);

        let gray = DynamicImage::ImageLumaA8(
            image::GrayAlphaImage::from_raw(2, 1, vec![90, 255, 90, 0]).unwrap(),
        );
        let picture = Picture::decode(&encode(&gray, ImageFormat::Png)).unwrap();
        assert_eq!(picture.rgb.as_raw(), &[90, 90, 90, 17, 17, 17]);

        let deep = DynamicImage::ImageRgb16(image::ImageBuffer::from_pixel(
            1,
            1,
            Rgb([65535u16, 0, 32896]),
        ));
        let picture = Picture::decode(&encode(&deep, ImageFormat::Png)).unwrap();
        assert_eq!(
            picture.rgb.as_raw(),
            &[255, 0, 128],
            "16-bit channels"
        );
    }

    #[test]
    fn render_fills_the_target_from_the_centered_crop() {
        let source = RgbImage::from_fn(400, 100, |x, y| {
            if (45..55).contains(&y) {
                Rgb([0, 255, 0])
            } else if x < 200 {
                Rgb([255, 0, 0])
            } else {
                Rgb([0, 0, 255])
            }
        });
        let picture = Picture { rgb: source };

        let square = picture.render(Size::new(50, 50));
        assert_eq!(square.dimensions(), (50, 50));
        assert_eq!(
            square.get_pixel(5, 5),
            &Rgb([255, 0, 0]),
            "the left of the middle square"
        );
        assert_eq!(
            square.get_pixel(45, 5),
            &Rgb([0, 0, 255]),
            "the right of the middle square"
        );
        assert_eq!(
            square.get_pixel(5, 25),
            &Rgb([0, 255, 0]),
            "the band stays centered"
        );

        let wide = picture.render(Size::new(800, 100));
        assert_eq!(wide.dimensions(), (800, 100));
        assert_eq!(wide.get_pixel(0, 0), &Rgb([255, 0, 0]));
        assert_eq!(wide.get_pixel(799, 99), &Rgb([0, 0, 255]));
        assert_eq!(wide.get_pixel(400, 50), &Rgb([0, 255, 0]));

        let same = picture.render(Size::new(400, 100));
        assert_eq!(same, picture.rgb, "the same size is a copy");

        let tall = Picture { rgb: gradient(1, 4096) }.render(Size::new(344, 144));
        assert_eq!(
            tall.dimensions(),
            (344, 144),
            "an extreme ratio still fills"
        );
        let first = *tall.get_pixel(0, 0);
        assert!(
            tall.pixels()
                .all(|pixel| *pixel == first),
            "one source pixel"
        );
    }

    #[test]
    fn a_large_crop_is_box_averaged_first() {
        let source = RgbImage::from_fn(1203, 601, |x, y| {
            if y < 300 {
                Rgb([((x / 3) % 256) as u8, 0, 0])
            } else if x < 601 {
                Rgb([0, 200, 0])
            } else {
                Rgb([0, 0, 200])
            }
        });
        let picture = Picture { rgb: source };
        let target = Size::new(100, 50);
        let step = box_step(crop(picture.size(), target), target).unwrap();
        assert_eq!((step.factor_x, step.factor_y), (7, 7));
        let shrunk = picture.shrink(step);
        assert_eq!(shrunk.dimensions(), (171, 85));
        assert_eq!(
            shrunk.get_pixel(0, 0),
            &Rgb([1, 0, 0]),
            "the mean of the 7 columns from x = 2, which hold 0, 1, 1, 1, 2, 2 and 2"
        );
        assert_eq!(shrunk.get_pixel(0, 84), &Rgb([0, 200, 0]));
        assert_eq!(shrunk.get_pixel(170, 84), &Rgb([0, 0, 200]));

        let filled = picture.render(target);
        assert_eq!(filled.dimensions(), (100, 50));
        assert_eq!(filled.get_pixel(2, 45), &Rgb([0, 200, 0]));
        assert_eq!(filled.get_pixel(97, 45), &Rgb([0, 0, 200]));

        let smooth = Picture { rgb: gradient(2000, 1000) };
        let direct = imageops::resize(&smooth.rgb, 100, 50, FilterType::Triangle);
        let stepped = smooth.render(Size::new(100, 50));
        let worst = direct
            .as_raw()
            .iter()
            .zip(stepped.as_raw())
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap();
        assert!(
            worst <= 2,
            "the box step barely changes a smooth picture: {worst}"
        );
    }

    #[test]
    fn decoded_alpha_is_never_shown_through() {
        let rgba = RgbaImage::from_pixel(8, 8, Rgba([255, 0, 0, 0]));
        let picture = Picture::decode(&encode(
            &DynamicImage::ImageRgba8(rgba),
            ImageFormat::Png,
        ))
        .unwrap();
        let filled = picture.render(Size::new(16, 16));
        assert!(
            filled
                .pixels()
                .all(|pixel| pixel.0 == BACKGROUND)
        );
    }

    #[test]
    #[ignore = "a timing, meaningful only in a release build"]
    fn measure_the_maintainer_size() {
        let (width, height) = (4334, 2438);
        let target = Size::new(3440, 1440);
        let mut row = vec![0; target.width as usize * 4];
        for (layout, grain_mask) in [("RGBA", 0x07), ("RGBA", 0x1f), ("RGB", 0x07)] {
            let mut noise = 0x2545_f491_4f6c_dd1d_u64;
            let source = RgbaImage::from_fn(width, height, |x, y| {
                noise ^= noise << 13;
                noise ^= noise >> 7;
                noise ^= noise << 17;
                let grain = (noise & grain_mask) as u32;
                Rgba([
                    (x * 200 / width + grain) as u8,
                    (y * 200 / height + grain) as u8,
                    ((x + y) * 100 / (width + height) + grain) as u8,
                    255,
                ])
            });
            let image = match layout {
                "RGB" => DynamicImage::ImageRgb8(DynamicImage::ImageRgba8(source).into_rgb8()),
                _ => DynamicImage::ImageRgba8(source),
            };
            let bytes = encode(&image, ImageFormat::Png);
            for _ in 0..3 {
                let start = Instant::now();
                let picture = Picture::decode(&bytes).unwrap();
                let decoded = start.elapsed();
                let filled = picture.render(target);
                let rendered = start.elapsed();
                for rgb in filled
                    .as_raw()
                    .chunks_exact(target.width as usize * 3)
                {
                    pack_row(rgb, &mut row);
                    std::hint::black_box(&row);
                }
                let packed = start.elapsed();
                println!(
                    "{layout} {:.1} MB PNG: decode and flatten {} ms, crop and scale {} ms, pack {} ms, total {} ms",
                    bytes.len() as f64 / 1e6,
                    decoded.as_millis(),
                    (rendered - decoded).as_millis(),
                    (packed - rendered).as_millis(),
                    packed.as_millis()
                );
            }
        }
    }
}
