//! The home screen's wallpaper (`home.wallpaper`): uploaded by the admin interface into
//! `store::wallpapers_dir()`, decoded here in a thread, cut to cover the screen and blurred
//! by `home.wallpaper_blur`, plus a more blurred copy for the frosted-glass tiles
//! (`theme::fill_box`): twice the wallpaper's blur, at least `MIN_GLASS_BLUR`.
//!
//! JPEG, PNG and WebP are decoded by the `image` crate. AVIF would need a native AV1
//! decoder library in our build, so mpv (installed anyway, with dav1d) turns it into a PNG
//! once, in our cache (`$XDG_CACHE_HOME/curator/wallpapers/`).

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use image::{DynamicImage, ImageDecoder, ImageReader, Limits, RgbaImage, imageops};

/// The glass copy is made at this fraction of the screen size (much faster, and blurred
/// it looks the same once scaled up).
const GLASS_DOWNSCALE: u32 = 4;
/// The least blur behind the tiles (pixels of a 1080p screen).
pub const MIN_GLASS_BLUR: u32 = 24;
/// Pictures bigger than this aren't decoded (a 10 MB file can claim huge dimensions).
const MAX_SIDE: u32 = 16_384;
const MAX_ALLOC: u64 = 768 * 1024 * 1024;
const MPV_TIMEOUT: Duration = Duration::from_secs(20);

pub struct Wallpaper {
    /// The background: cut to cover the screen; blurred (then at half the size, the GPU
    /// scales it up), or sharp at exactly the screen size.
    pub background: RgbaImage,
    /// Behind the glass tiles (a quarter of the screen size).
    pub glass: RgbaImage,
}

/// The blur behind the tiles for a wallpaper blur (both in pixels of a 1080p screen).
pub fn glass_blur(blur: u32) -> u32 {
    (blur * 2).max(MIN_GLASS_BLUR)
}

/// `img` at `1 / downscale` of its size, blurred by `blur` pixels of a 1080p screen (like
/// CSS `blur()`: the standard deviation) of a screen `height` pixels high.
fn blurred(img: &RgbaImage, downscale: u32, blur: u32, height: u32) -> RgbaImage {
    let small = imageops::resize(
        img,
        (img.width() / downscale).max(1),
        (img.height() / downscale).max(1),
        imageops::FilterType::Triangle,
    );
    let sigma = blur as f32 * (height as f32 / 1080.0) / downscale as f32;
    imageops::fast_blur(&small, sigma.max(0.5))
}

/// Load `path` for a screen of `width` × `height` pixels; `blur` (the wallpaper's) in
/// pixels of a 1080p screen. Slow: call it in a thread.
pub fn load(
    path: &Path,
    cache: Option<&Path>,
    width: u32,
    height: u32,
    blur: u32,
) -> Result<Wallpaper, String> {
    let (width, height) = (width.max(1), height.max(1));
    let bytes = if extension(path) == "avif" {
        let cache = cache.ok_or("no cache directory")?;
        avif_to_png(path, cache).and_then(std::fs::read)
    } else {
        std::fs::read(path)
    }
    .map_err(|e| e.to_string())?;
    let img = decode(&bytes)?;
    let sharp = cover(&img, width, height);
    let glass = blurred(&sharp, GLASS_DOWNSCALE, glass_blur(blur), height);
    let background = if blur == 0 {
        sharp
    } else {
        blurred(&sharp, 2, blur, height)
    };
    Ok(Wallpaper { background, glass })
}

pub fn extension(path: &Path) -> String {
    path.extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

fn decode(bytes: &[u8]) -> Result<DynamicImage, String> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_ALLOC);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(|e| e.to_string())?;
    let orientation = decoder.orientation().map_err(|e| e.to_string())?;
    let mut img = DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
    img.apply_orientation(orientation);
    Ok(img)
}

/// Scale `img` so it covers `width` × `height` and cut off what sticks out (centered).
pub fn cover(img: &DynamicImage, width: u32, height: u32) -> RgbaImage {
    let (iw, ih) = (img.width().max(1) as f64, img.height().max(1) as f64);
    let scale = (width as f64 / iw).max(height as f64 / ih);
    let (cw, ch) = (
        ((width as f64 / scale).round() as u32).clamp(1, img.width().max(1)),
        ((height as f64 / scale).round() as u32).clamp(1, img.height().max(1)),
    );
    let (x, y) = ((img.width() - cw) / 2, (img.height() - ch) / 2);
    let cropped = img.crop_imm(x, y, cw, ch);
    imageops::resize(&cropped, width, height, imageops::FilterType::Triangle)
}

/// The PNG made from an AVIF file (made once; the name is unique per upload).
fn avif_to_png(path: &Path, cache: &Path) -> std::io::Result<PathBuf> {
    let stem = path
        .file_stem()
        .ok_or_else(|| std::io::Error::other("no file name"))?
        .to_string_lossy()
        .into_owned();
    let png = cache.join(format!("{stem}.png"));
    if png.is_file() {
        return Ok(png);
    }
    let work = cache.join(format!("{stem}.part"));
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work)?;
    let result = avif_with_mpv(path, &work).and_then(|made| std::fs::rename(made, &png));
    let _ = std::fs::remove_dir_all(&work);
    result.map(|()| png)
}

/// Let mpv write the first frame of an AVIF file as a PNG into the empty folder `work`
/// (ours, in the cache); returns that file. The picture itself is only read.
pub fn avif_with_mpv(path: &Path, work: &Path) -> std::io::Result<PathBuf> {
    let mut child = Command::new("mpv")
        .arg("--no-config")
        .arg("--msg-level=all=no")
        .arg("--no-audio")
        .arg("--ao=null")
        .arg("--vo=image")
        .arg("--vo-image-format=png")
        .arg(format!("--vo-image-outdir={}", work.display()))
        .arg("--frames=1")
        .arg("--image-display-duration=0")
        .arg("--")
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let started = Instant::now();
    while child.try_wait()?.is_none() {
        if started.elapsed() > MPV_TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            return Err(std::io::Error::other("mpv took too long"));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    std::fs::read_dir(work)?
        .flatten()
        .map(|e| e.path())
        .find(|p| extension(p) == "png")
        .ok_or_else(|| std::io::Error::other("mpv could not read the picture"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("curator-wall-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn glass_is_twice_as_blurred_and_at_least_24() {
        assert_eq!(glass_blur(0), 24);
        assert_eq!(glass_blur(10), 24);
        assert_eq!(glass_blur(12), 24);
        assert_eq!(glass_blur(30), 60);
        assert_eq!(glass_blur(100), 200);
    }

    #[test]
    fn covers_the_screen_and_cuts_centered() {
        // Wide picture: left third red, middle green, right third blue.
        let img = RgbaImage::from_fn(300, 100, |x, _| match x / 100 {
            0 => image::Rgba([255, 0, 0, 255]),
            1 => image::Rgba([0, 255, 0, 255]),
            _ => image::Rgba([0, 0, 255, 255]),
        });
        // A square screen sees only the middle.
        let out = cover(&DynamicImage::ImageRgba8(img.clone()), 50, 50);
        assert_eq!(out.dimensions(), (50, 50));
        assert_eq!(out.get_pixel(25, 25).0, [0, 255, 0, 255]);
        assert_eq!(out.get_pixel(2, 25).0[1], 255);
        // A small picture is enlarged to cover.
        let out = cover(&DynamicImage::ImageRgba8(img), 1200, 400);
        assert_eq!(out.dimensions(), (1200, 400));
    }

    #[test]
    fn loads_with_and_without_blur() {
        let dir = scratch("load");
        let path = dir.join("0123456789abcdef0123456789abcdef.png");
        RgbaImage::from_fn(64, 36, |x, _| {
            if x < 32 {
                image::Rgba([0, 0, 0, 255])
            } else {
                image::Rgba([255, 255, 255, 255])
            }
        })
        .save(&path)
        .unwrap();
        // The edge in the middle of a 1280 × 720 screen.
        let soft = |img: &RgbaImage, x: u32| {
            let v = img.get_pixel(x, img.height() / 2).0[0];
            v > 20 && v < 235
        };
        // No blur: a sharp background, but the tiles' glass is still blurred.
        let w = load(&path, None, 1280, 720, 0).unwrap();
        assert_eq!(w.background.dimensions(), (1280, 720));
        assert_eq!(w.background.get_pixel(600, 360).0[0], 0);
        assert_eq!(w.glass.dimensions(), (320, 180));
        assert!(soft(&w.glass, 157));
        // Blurred background (half size).
        let w = load(&path, None, 1280, 720, 60).unwrap();
        assert_eq!(w.background.dimensions(), (640, 360));
        assert!(soft(&w.background, 305));
        std::fs::write(&path, b"not a picture").unwrap();
        assert!(load(&path, None, 10, 10, 0).is_err());
        assert!(load(&dir.join("missing.png"), None, 10, 10, 0).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn refuses_huge_dimensions() {
        // A PNG header claiming 100 000 × 100 000 pixels.
        let header = {
            let mut v = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR".to_vec();
            v.extend(100_000u32.to_be_bytes());
            v.extend(100_000u32.to_be_bytes());
            v.extend([8, 6, 0, 0, 0, 0, 0, 0, 0]);
            v
        };
        assert!(decode(&header).is_err());
    }
}
