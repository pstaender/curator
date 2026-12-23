//! Loading pictures for the built-in viewer (read-only).
//!
//! AVIF needs a native AV1 decoder the `image` crate doesn't have in our build, so mpv
//! (installed anyway, with dav1d) writes it as a PNG into a temporary folder in our cache
//! (`store::picture_cache_dir`), which is read and removed again (like `wallpaper.rs`).

use std::io::{BufRead, Cursor, Seek};
use std::path::Path;

use image::{DynamicImage, ImageDecoder, ImageReader, imageops::FilterType};

/// A decoded picture, ready to upload as a texture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    pub width: usize,
    pub height: usize,
    /// RGBA, 4 bytes per pixel.
    pub rgba: Vec<u8>,
}

/// Decode a picture, turn it upright (EXIF orientation of phone photos) and shrink it to fit
/// `max_width` × `max_height` (never enlarged). Slow for big photos: call from a thread.
pub fn load(path: &Path, max_width: u32, max_height: u32) -> Result<Picture, String> {
    if crate::wallpaper::extension(path) == "avif" {
        let cache = crate::store::picture_cache_dir().ok_or("no cache directory")?;
        let bytes = avif_png(path, &cache).map_err(|e| e.to_string())?;
        return load_bytes(&bytes, max_width, max_height);
    }
    let reader = ImageReader::open(path)
        .and_then(ImageReader::with_guessed_format)
        .map_err(|e| e.to_string())?;
    decode(reader, max_width, max_height)
}

/// Like [`load`], for a picture in memory (e.g. cover art embedded in a music file).
pub fn load_bytes(bytes: &[u8], max_width: u32, max_height: u32) -> Result<Picture, String> {
    let reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    decode(reader, max_width, max_height)
}

/// An AVIF picture as PNG bytes (mpv, in a temporary folder of `cache`, ours).
fn avif_png(path: &Path, cache: &Path) -> std::io::Result<Vec<u8>> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let work = cache.join(format!(
        "{}-{}.part",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work)?;
    let result = crate::wallpaper::avif_with_mpv(path, &work).and_then(std::fs::read);
    let _ = std::fs::remove_dir_all(&work);
    result
}

fn decode<R: BufRead + Seek>(
    reader: ImageReader<R>,
    max_width: u32,
    max_height: u32,
) -> Result<Picture, String> {
    let mut decoder = reader.into_decoder().map_err(|e| e.to_string())?;
    let orientation = decoder.orientation().map_err(|e| e.to_string())?;
    let mut img = DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
    img.apply_orientation(orientation);
    let (max_width, max_height) = (max_width.max(1), max_height.max(1));
    if img.width() > max_width || img.height() > max_height {
        img = img.resize(max_width, max_height, FilterType::Triangle);
    }
    let rgba = img.to_rgba8();
    Ok(Picture {
        width: rgba.width() as usize,
        height: rgba.height() as usize,
        rgba: rgba.into_raw(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_and_shrinks_but_never_enlarges() {
        let dir = std::env::temp_dir().join(format!("curator-pictures-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.png");
        image::RgbImage::from_pixel(400, 200, image::Rgb([200, 10, 10]))
            .save(&path)
            .unwrap();

        let p = load(&path, 100, 100).unwrap();
        assert_eq!((p.width, p.height), (100, 50)); // aspect ratio kept
        assert_eq!(p.rgba.len(), 100 * 50 * 4);
        assert_eq!(&p.rgba[..4], &[200, 10, 10, 255]);

        let p = load(&path, 4000, 4000).unwrap();
        assert_eq!((p.width, p.height), (400, 200));

        let p = load_bytes(&std::fs::read(&path).unwrap(), 40, 40).unwrap();
        assert_eq!((p.width, p.height), (40, 20));
        assert!(load_bytes(b"not a picture", 10, 10).is_err());

        std::fs::write(&path, b"not a picture").unwrap();
        assert!(load(&path, 100, 100).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn avif_goes_through_mpv_and_leaves_nothing_behind() {
        let mpv = std::process::Command::new("mpv")
            .arg("--version")
            .stdout(std::process::Stdio::null())
            .status();
        if !mpv.is_ok_and(|s| s.success()) {
            eprintln!("mpv not installed: skipped");
            return;
        }
        let cache = std::env::temp_dir().join(format!("curator-avif-{}", std::process::id()));
        std::fs::create_dir_all(&cache).unwrap();
        let avif = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/test.avif");
        let bytes = avif_png(&avif, &cache).unwrap();
        let p = load_bytes(&bytes, 1000, 1000).unwrap();
        assert_eq!((p.width, p.height), (320, 200));
        assert_eq!(
            std::fs::read_dir(&cache).unwrap().count(),
            0,
            "work folder removed"
        );
        let _ = std::fs::remove_dir_all(cache);
    }
}
