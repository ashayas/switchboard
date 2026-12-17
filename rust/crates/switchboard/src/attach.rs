//! Port of the image handling in attach.go: checking, shrinking and thumbnailing an image
//! the user attaches. (The per-provider message shapes live in sb-drivers.)

use std::io::Cursor;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use image::{imageops::FilterType, DynamicImage, GenericImageView, ImageFormat, Rgba, RgbaImage};
use sha2::{Digest, Sha256};

pub const MAX_IMAGE_BYTES: usize = 20 << 20;
pub const SEND_IMAGE_BYTES: usize = (3 << 20) + (3 << 18);
pub const MAX_IMAGE_SIDE: u32 = 2000;
pub const MAX_IMAGES: usize = 10;
pub const THUMB_H: u32 = 48;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Image {
    pub id: String,
    /// MIME type, e.g. "image/png".
    pub typ: String,
    pub data: Vec<u8>,
    /// A PNG data URI, twice the size it is shown at.
    pub thumb: String,
    pub w: f64,
    pub h: f64,
}

pub fn image_ext(typ: &str) -> Option<&'static str> {
    match typ {
        "image/png" => Some(".png"),
        "image/jpeg" => Some(".jpg"),
        "image/gif" => Some(".gif"),
        "image/webp" => Some(".webp"),
        _ => None,
    }
}

pub fn megabytes(n: usize) -> String {
    format!("{:.1} MB", n as f64 / (1 << 20) as f64)
}

/// The image types http.DetectContentType recognises by their signature.
pub fn detect_image_type(data: &[u8]) -> &'static str {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if data.starts_with(b"\xFF\xD8\xFF") {
        "image/jpeg"
    } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        "image/gif"
    } else if data.len() >= 14 && &data[..4] == b"RIFF" && &data[8..14] == b"WEBPVP" {
        "image/webp"
    } else {
        "application/octet-stream"
    }
}

fn format_of(typ: &str) -> Option<ImageFormat> {
    match typ {
        "image/png" => Some(ImageFormat::Png),
        "image/jpeg" => Some(ImageFormat::Jpeg),
        "image/gif" => Some(ImageFormat::Gif),
        "image/webp" => Some(ImageFormat::WebP),
        _ => None,
    }
}

/// Go's newImage: refuses non-images and huge files, shrinks what is too big to send, and
/// makes a thumbnail.
pub fn new_image(name: &str, data: Vec<u8>) -> Result<Image, String> {
    let name = if name.is_empty() { "The image" } else { name };
    let mut typ = detect_image_type(&data);
    let Some(fmt) = format_of(typ) else {
        return Err(format!("{name} is not an image. Only PNG, JPEG, GIF and WebP images can be attached."));
    };
    if data.len() > MAX_IMAGE_BYTES {
        return Err(format!(
            "{name} is {}. Images up to {} can be attached.",
            megabytes(data.len()),
            megabytes(MAX_IMAGE_BYTES)
        ));
    }
    let img = image::load_from_memory_with_format(&data, fmt).map_err(|_| format!("{name} could not be read as an image."))?;
    let (w, h) = img.dimensions();
    let mut data = data;
    if data.len() > SEND_IMAGE_BYTES || w > MAX_IMAGE_SIDE || h > MAX_IMAGE_SIDE {
        let (d, t) = shrink(&img).map_err(|_| format!("{name} is too large to send, even scaled down."))?;
        data = d;
        typ = t;
    }
    let thumb = scale_to(&img, 2 * THUMB_H * 4, 2 * THUMB_H);
    let png = encode_png(&thumb).map_err(|e| e.to_string())?;
    let sum = Sha256::digest(&data);
    let (tw, th) = thumb.dimensions();
    Ok(Image {
        id: hex::encode(&sum[..8]),
        typ: typ.into(),
        data,
        thumb: format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png)),
        w: tw as f64 / 2.0,
        h: th as f64 / 2.0,
    })
}

/// Scales down (never up) to fit max_w×max_h, with Catmull-Rom like Go's draw.CatmullRom.
pub fn scale_to(img: &DynamicImage, max_w: u32, max_h: u32) -> DynamicImage {
    let (w, h) = img.dimensions();
    if w <= max_w && h <= max_h {
        return img.clone();
    }
    let k = (max_w as f64 / w as f64).min(max_h as f64 / h as f64);
    let nw = ((w as f64 * k) as u32).max(1);
    let nh = ((h as f64 * k) as u32).max(1);
    DynamicImage::ImageRgba8(image::imageops::resize(&img.to_rgba8(), nw, nh, FilterType::CatmullRom))
}

pub fn encode_png(img: &DynamicImage) -> Result<Vec<u8>, image::ImageError> {
    let mut buf = Cursor::new(Vec::new());
    img.write_to(&mut buf, ImageFormat::Png)?;
    Ok(buf.into_inner())
}

fn shrink(img: &DynamicImage) -> Result<(Vec<u8>, &'static str), String> {
    let small = scale_to(img, MAX_IMAGE_SIDE, MAX_IMAGE_SIDE);
    if let Ok(png) = encode_png(&small) {
        if png.len() <= SEND_IMAGE_BYTES {
            return Ok((png, "image/png"));
        }
    }
    // Flatten onto white for JPEG.
    let rgba = small.to_rgba8();
    let mut flat = RgbaImage::from_pixel(rgba.width(), rgba.height(), Rgba([255, 255, 255, 255]));
    image::imageops::overlay(&mut flat, &rgba, 0, 0);
    let rgb = DynamicImage::ImageRgba8(flat).to_rgb8();
    let mut buf = Cursor::new(Vec::new());
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, 85).encode_image(&rgb).map_err(|e| e.to_string())?;
    let out = buf.into_inner();
    if out.len() > SEND_IMAGE_BYTES {
        return Err(format!("image is {} after scaling", megabytes(out.len())));
    }
    Ok((out, "image/jpeg"))
}

/// Where Codex reads attached images from.
pub fn image_dir() -> PathBuf {
    std::env::temp_dir().join("switchboard-images")
}

/// Writes the image once to `dir`, named by its id, and returns the path.
pub fn image_file(dir: &Path, im: &Image) -> std::io::Result<PathBuf> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(dir)?;
    let p = dir.join(format!("{}{}", im.id, image_ext(&im.typ).unwrap_or("")));
    if p.exists() {
        return Ok(p);
    }
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    use std::io::Write;
    o.open(&p)?.write_all(&im.data)?;
    Ok(p)
}

/// The one-line form of a user message with images (userLine).
pub fn user_line(text: &str, images: usize) -> String {
    match images {
        1 => format!("{text} [1 image]").trim().to_string(),
        n if n > 1 => format!("{text} [{n} images]").trim().to_string(),
        _ => text.to_string(),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A w×h PNG: a gradient, or noise from a fixed seed.
    pub fn png_of(w: u32, h: u32, noisy: bool) -> Vec<u8> {
        let mut seed: u64 = 42;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed & 0xff) as u8
        };
        let img = RgbaImage::from_fn(w, h, |x, y| {
            if noisy {
                Rgba([next(), next(), next(), 255])
            } else {
                Rgba([x as u8, y as u8, 42, 255])
            }
        });
        encode_png(&DynamicImage::ImageRgba8(img)).unwrap()
    }

    pub fn test_image() -> Image {
        new_image("towel.png", png_of(40, 30, false)).unwrap()
    }

    #[test]
    fn a_pasted_png_becomes_an_attachment_with_a_thumbnail() {
        let data = png_of(400, 100, false);
        let im = new_image("image.png", data.clone()).unwrap();
        assert!(im.typ == "image/png" && im.data == data, "type {:?}, {} bytes; want the PNG unchanged", im.typ, im.data.len());
        assert!(
            im.thumb.starts_with("data:image/png;base64,") && im.h == THUMB_H as f64 && im.w == 4.0 * THUMB_H as f64,
            "thumb at {}x{}, want a PNG data URI {THUMB_H}px high keeping the aspect",
            im.w,
            im.h
        );
    }

    #[test]
    fn a_non_image_drop_is_refused() {
        let err = new_image("guide.txt", b"Don't panic.".to_vec()).unwrap_err();
        assert!(err.contains("guide.txt is not an image"), "err {err}");
    }

    #[test]
    fn an_image_over_the_size_limit_is_refused() {
        let mut data = png_of(8, 8, false);
        data.extend(vec![0u8; MAX_IMAGE_BYTES]);
        let err = new_image("heart-of-gold.png", data).unwrap_err();
        assert!(err.contains("Images up to 20.0 MB"), "err {err}");
    }

    #[test]
    fn a_broken_image_is_refused() {
        let data = png_of(8, 8, false);
        let err = new_image("vogon.png", data[..40].to_vec()).unwrap_err();
        assert!(err.contains("could not be read"), "err {err}");
    }

    #[test]
    fn a_large_screenshot_is_scaled_down_before_sending() {
        let im = new_image("screenshot.png", png_of(3000, 1200, true)).unwrap();
        let got = image::load_from_memory(&im.data).unwrap();
        assert!(
            got.width() == MAX_IMAGE_SIDE && got.height() == 800 && im.data.len() <= SEND_IMAGE_BYTES,
            "sent {}x{} at {} bytes",
            got.width(),
            got.height(),
            im.data.len()
        );
    }

    /// The file half of TestCodexGetsTheImageAsALocalFile (the input shape is in sb-drivers).
    #[test]
    fn codex_gets_the_image_as_a_local_file() {
        let im = test_image();
        let dir = tempfile::tempdir().unwrap();
        let p = image_file(dir.path(), &im).unwrap();
        assert!(p.starts_with(dir.path()) && std::fs::read(&p).unwrap() == im.data);
        assert_eq!(image_file(dir.path(), &im).unwrap(), p);
    }

    #[test]
    fn user_lines() {
        assert_eq!(user_line("Look", 1), "Look [1 image]");
        assert_eq!(user_line("", 2), "[2 images]");
        assert_eq!(user_line("Look", 0), "Look");
    }

    fn to_core_image(im: &Image) -> sb_core::types::Image {
        sb_core::types::Image {
            id: im.id.clone(),
            kind: im.typ.clone(),
            data: im.data.clone(),
            thumb: im.thumb.clone(),
            w: im.w,
            h: im.h,
        }
    }

    struct StubDriver {
        sent: parking_lot::Mutex<Vec<(String, Vec<sb_core::types::Image>)>>,
    }

    impl sb_core::traits::Driver for StubDriver {
        fn launch(&self, _a: &std::sync::Arc<sb_core::Agent>) -> anyhow::Result<std::sync::Arc<sb_core::proc::Proc>> {
            Ok(std::sync::Arc::new(sb_core::proc::Proc::new("")))
        }
        fn send(&self, _a: &std::sync::Arc<sb_core::Agent>, text: &str, imgs: &[sb_core::types::Image]) -> anyhow::Result<()> {
            self.sent.lock().push((text.to_string(), imgs.to_vec()));
            Ok(())
        }
        fn interrupt(&self, _a: &std::sync::Arc<sb_core::Agent>) {}
        fn answer(&self, _a: &std::sync::Arc<sb_core::Agent>, _p: &std::sync::Arc<sb_core::Pending>, _al: bool, _alw: bool, _an: &std::collections::BTreeMap<String, String>, _r: &str) {}
        fn set_mode(&self, _a: &std::sync::Arc<sb_core::Agent>, _m: &str) {}
        fn set_effort(&self, _a: &std::sync::Arc<sb_core::Agent>, _e: &str) {}
        fn history(&self, _a: &std::sync::Arc<sb_core::Agent>) {}
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    }

    fn busy_agent() -> (std::sync::Arc<sb_core::Hub>, std::sync::Arc<sb_core::Agent>, std::sync::Arc<StubDriver>) {
        let h = sb_core::Hub::new(std::collections::BTreeMap::new(), "");
        let d = std::sync::Arc::new(StubDriver { sent: parking_lot::Mutex::new(Vec::new()) });
        let a = sb_core::Agent::new(
            std::sync::Arc::downgrade(&h),
            sb_core::Meta { id: "a1".into(), title: "arthur".into(), cwd: "/tmp".into(), ..Default::default() },
        );
        a.set_driver(d.clone());
        h.mu.lock().agents.push(a.clone());
        sb_drivers::lifecycle::send(&a, "Find the Ultimate Question");
        (h, a, d)
    }

    #[test]
    fn images_sent_mid_turn_wait_with_their_message() {
        let (_h, a, d) = busy_agent();
        let im = to_core_image(&test_image());
        sb_drivers::lifecycle::send_images(&a, "What is this?", vec![im.clone()]);
        sb_drivers::lifecycle::send_images(&a, "", vec![im.clone(), im.clone()]);

        let s = a.snapshot();
        assert!(
            s.queued.len() == 2 && s.queued[0].images.len() == 1 && s.queued[1].images.len() == 2,
            "pending {:?}, want both messages holding their images",
            s.queued
        );

        // End the first turn and flush queued messages.
        {
            let mut i = a.mu.lock();
            i.state = sb_core::State::Done;
        }
        sb_drivers::lifecycle::flush_queued(&a);

        let sent = d.sent.lock().clone();
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0].0, "Find the Ultimate Question");
        assert!(sent[1].0.contains("What is this?"), "second send was {:?}", sent[1].0);
        assert_eq!(sent[1].1.len(), 3, "delivered {} images, want all three", sent[1].1.len());

        let s = a.snapshot();
        assert!(s.queued.is_empty(), "pending not cleared");
        let shown: Vec<usize> = s
            .entries
            .iter()
            .filter(|e| e.kind == sb_core::EntryKind::User)
            .map(|e| e.images.len())
            .collect();
        assert_eq!(shown, vec![0, 1, 2], "transcript image counts {shown:?}, want each message with its own images");
    }

    #[test]
    fn editing_away_the_text_of_a_pending_image_keeps_the_image() {
        let (_h, a, _d) = busy_agent();
        let im = to_core_image(&test_image());
        sb_drivers::lifecycle::send_images(&a, "Look", vec![im]);
        let id = a.snapshot().queued[0].id;
        assert!(sb_drivers::lifecycle::begin_edit(&a, id).is_some(), "could not edit");
        sb_drivers::lifecycle::end_edit(&a, id, "", true);
        let q = a.snapshot().queued;
        assert!(
            q.len() == 1 && q[0].text.is_empty() && q[0].images.len() == 1,
            "pending {q:?}, want the image kept without text"
        );
    }
}
