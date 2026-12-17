//! Port of attach_view.go (and the image-attachment thumbnailer from attach.go):
//! drag-and-drop image tray above the composer and dispatcher bar, thumbnail strips,
//! and drop-target routing.

use std::cell::RefCell;
use std::io::Cursor;
use std::rc::Rc;
use std::time::Duration;

use base64::Engine as _;
use caution::{glass, hstack, image as caution_image, label, panel, vstack, Align, Dock, File, Node, Session, A};
use image::imageops::FilterType;
use image::{DynamicImage, GenericImageView, Rgba, RgbaImage};
use sb_core::paste::megabytes;
use sb_core::Image;
use sha2::{Digest, Sha256};

use crate::focus::FocusView;
use crate::image_widget::detect_image_mime;
use crate::rail::sidebar_width;
use crate::view::View;

pub const MAX_IMAGE_BYTES: usize = 20 << 20;
pub const SEND_IMAGE_BYTES: usize = (3 << 20) + (3 << 18);
pub const MAX_IMAGE_SIDE: u32 = 2000;
pub const MAX_IMAGES: usize = 10;
pub const THUMB_H: f64 = 48.0;

/// Go `newImage` (attach.go): validates, shrinks if needed, and creates a 2x PNG thumbnail.
pub fn new_image(name: &str, mut data: Vec<u8>) -> Result<Image, String> {
    let name = if name.is_empty() { "The image" } else { name };
    let Some(mut typ) = detect_image_mime(&data).map(str::to_string) else {
        return Err(format!("{name} is not an image. Only PNG, JPEG, GIF and WebP images can be attached."));
    };
    if data.len() > MAX_IMAGE_BYTES {
        return Err(format!(
            "{name} is {}. Images up to {} can be attached.",
            megabytes(data.len()),
            megabytes(MAX_IMAGE_BYTES)
        ));
    }
    let img = image::load_from_memory(&data).map_err(|_| format!("{name} could not be read as an image."))?;
    let (w, h) = img.dimensions();
    if data.len() > SEND_IMAGE_BYTES || w > MAX_IMAGE_SIDE || h > MAX_IMAGE_SIDE {
        match shrink(&img) {
            Ok((d, t)) => {
                data = d;
                typ = t;
            }
            Err(_) => return Err(format!("{name} is too large to send, even scaled down.")),
        }
    }
    let thumb = scale_to(&img, (2.0 * THUMB_H * 4.0) as u32, (2.0 * THUMB_H) as u32);
    let mut buf = Vec::new();
    thumb
        .write_to(&mut Cursor::new(&mut buf), image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    let sum = Sha256::digest(&data);
    let (tw, th) = thumb.dimensions();
    Ok(Image {
        id: hex::encode(&sum[..8]),
        kind: typ,
        data,
        thumb: format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(buf)),
        w: tw as f64 / 2.0,
        h: th as f64 / 2.0,
    })
}

fn scale_to(img: &DynamicImage, max_w: u32, max_h: u32) -> DynamicImage {
    let (w, h) = img.dimensions();
    if w <= max_w && h <= max_h {
        return img.clone();
    }
    let k = (max_w as f64 / w as f64).min(max_h as f64 / h as f64);
    let nw = ((w as f64 * k) as u32).max(1);
    let nh = ((h as f64 * k) as u32).max(1);
    img.resize_exact(nw, nh, FilterType::CatmullRom)
}

fn shrink(img: &DynamicImage) -> Result<(Vec<u8>, String), String> {
    let small = scale_to(img, MAX_IMAGE_SIDE, MAX_IMAGE_SIDE);
    let mut buf = Vec::new();
    if small.write_to(&mut Cursor::new(&mut buf), image::ImageFormat::Png).is_ok() && buf.len() <= SEND_IMAGE_BYTES {
        return Ok((buf, "image/png".into()));
    }
    let rgba = small.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut flat = RgbaImage::from_pixel(w, h, Rgba([255, 255, 255, 255]));
    for (x, y, p) in rgba.enumerate_pixels() {
        let a = p[3] as u32;
        let inv = 255 - a;
        let dst = flat.get_pixel_mut(x, y);
        for c in 0..3 {
            dst[c] = ((p[c] as u32 * a + 255 * inv + 127) / 255) as u8;
        }
        dst[3] = 255;
    }
    buf.clear();
    let rgb = DynamicImage::ImageRgba8(flat).to_rgb8();
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, 85);
    enc.encode_image(&rgb).map_err(|e| e.to_string())?;
    if buf.len() > SEND_IMAGE_BYTES {
        return Err(format!("image is {} after scaling", megabytes(buf.len())));
    }
    Ok((buf, "image/jpeg".into()))
}

/// Go `tray`: attached-images strip docked above a composer.
pub struct Tray {
    pub imgs: Vec<Image>,
    pub box_node: Node,
    pub chips: Node,
    pub note: Node,
    said: u64,
    pub on_change: Option<Rc<dyn Fn()>>,
}

impl Tray {
    /// Go `newTray(v, bg)`.
    pub fn new(bg: &str) -> Rc<RefCell<Self>> {
        let chips = hstack().gap(8.0).align(Align::Center);
        let note = label("").font_size(12.0).color("$stNeed");
        let box_node = panel().dock(Dock::Bottom).h(0.0).bg(bg).clips().kids([vstack()
            .gap(6.0)
            .anchor(A::new().left(20.0).right(20.0).center_y(0.0))
            .kids([note.clone(), chips.clone()])]);
        Rc::new(RefCell::new(Self { imgs: Vec::new(), box_node, chips, note, said: 0, on_change: None }))
    }

    /// Go `(*tray).height`.
    pub fn height(&self) -> f64 {
        let mut h = 0.0;
        if !self.imgs.is_empty() {
            h += THUMB_H + 16.0;
        }
        if !value_text(&self.note).is_empty() {
            h += 26.0;
        }
        h
    }

    /// Go `(*tray).say`: shows a notice for 6 seconds (or clears it when `msg` is empty).
    pub fn say(this: &Rc<RefCell<Self>>, session: Option<&Session>, msg: &str) {
        let n = {
            let mut t = this.borrow_mut();
            t.said += 1;
            t.note.set_text(msg);
            let h = t.height();
            t.box_node.h(h);
            t.said
        };
        if msg.is_empty() {
            return;
        }
        if let Some(s) = session {
            let pinned = s.pin(this.clone());
            let timer = sb_core::signal::Timer::after(Duration::from_secs(6), move || {
                let p2 = pinned.clone();
                pinned.update(move |tray| {
                    if tray.borrow().said == n {
                        let s = tray.borrow().box_node.session();
                        Tray::say(tray, s.as_ref(), "");
                    }
                    drop(p2);
                });
            });
            std::mem::forget(timer);
        }
    }

    /// Go `(*tray).add`: decodes dropped files on a background thread and updates the tray.
    pub fn add(this: &Rc<RefCell<Self>>, session: Option<&Session>, files: Vec<File>) {
        let process = move |files: Vec<File>| -> (Vec<Image>, Vec<String>) {
            let mut got = Vec::new();
            let mut errs = Vec::new();
            for f in files {
                match new_image(&f.name, f.data) {
                    Ok(im) => got.push(im),
                    Err(e) => errs.push(e),
                }
            }
            (got, errs)
        };
        let apply = |tray: &Rc<RefCell<Self>>, session: Option<&Session>, got: Vec<Image>, mut errs: Vec<String>| {
            {
                let mut t = tray.borrow_mut();
                for im in got {
                    if t.imgs.iter().any(|x| x.id == im.id) {
                        continue;
                    }
                    if t.imgs.len() >= MAX_IMAGES {
                        errs.push(format!("A message can carry up to {MAX_IMAGES} images."));
                        break;
                    }
                    t.imgs.push(im);
                }
            }
            Tray::draw(tray);
            if let Some(first) = errs.first() {
                Tray::say(tray, session, first);
            } else {
                Tray::say(tray, session, "");
            }
        };
        if let Some(s) = session {
            let pinned = s.pin(this.clone());
            std::thread::spawn(move || {
                let (got, errs) = process(files);
                pinned.update(move |tray| {
                    let s = tray.borrow().box_node.session();
                    apply(tray, s.as_ref(), got, errs);
                });
            });
        } else {
            let (got, errs) = process(files);
            apply(this, None, got, errs);
        }
    }

    /// Go `(*tray).remove`.
    pub fn remove(this: &Rc<RefCell<Self>>, id: &str) {
        this.borrow_mut().imgs.retain(|im| im.id != id);
        Tray::draw(this);
    }

    /// Go `(*tray).take`.
    pub fn take(this: &Rc<RefCell<Self>>) -> Vec<Image> {
        let imgs = std::mem::take(&mut this.borrow_mut().imgs);
        Tray::draw(this);
        imgs
    }

    /// Go `(*tray).draw`.
    pub fn draw(this: &Rc<RefCell<Self>>) {
        let on_change = {
            let t = this.borrow();
            t.chips.clear();
            for im in &t.imgs {
                let id = im.id.clone();
                let this2 = this.clone();
                t.chips.add(
                    panel()
                        .w(im.w.max(24.0))
                        .h(THUMB_H)
                        .radius(6.0)
                        .border("$edgeSoft", 1.0)
                        .clips()
                        .kids([
                            caution_image(&im.thumb)
                                .w(im.w)
                                .h(im.h)
                                .anchor(A::new().center_x(0.0).center_y(0.0)),
                            panel()
                                .w(18.0)
                                .h(18.0)
                                .radius(9.0)
                                .bg("$titlebar")
                                .border("$edgeSoft", 1.0)
                                .anchor(A::new().right(3.0).top(3.0))
                                .kids([
                                    label("×")
                                        .font_size(13.0)
                                        .color("$ink")
                                        .anchor(A::new().center_x(0.0).center_y(0.0)),
                                    glass()
                                        .hover_fill("$hover")
                                        .anchor(A::fill())
                                        .tip("Remove this image")
                                        .on_pick(move |_, _, _| Tray::remove(&this2, &id)),
                                ]),
                        ]),
                );
            }
            let h = t.height();
            t.box_node.h(h);
            t.on_change.clone()
        };
        if let Some(cb) = on_change {
            cb();
        }
    }
}

/// Go `valueText`: reads a label node's `text` prop.
pub fn value_text(n: &Node) -> String {
    n.prop_str("text").unwrap_or_default()
}

/// Go `thumbs`: horizontal strip of attached image thumbnails in the transcript or pending list.
pub fn thumbs(imgs: &[Image]) -> Node {
    let row = hstack().gap(8.0);
    for im in imgs {
        row.add(
            panel()
                .w(im.w)
                .h(im.h)
                .radius(6.0)
                .clips()
                .kids([caution_image(&im.thumb).w(im.w).h(im.h).anchor(A::fill())]),
        );
    }
    row
}

impl View {
    /// Port of Go `(v *View) dropFiles(files []caution.File, x, y float64)`.
    pub fn drop_files(&mut self, files: Vec<File>, x: f64, y: f64) {
        if let Some(fv) = self.focus.get::<FocusView>() {
            let tray = fv.borrow().tray.clone();
            if self.dialog.is_some() {
                Tray::say(&tray, self.s.as_ref(), "Images can only be attached to a message box.");
            } else if x < sidebar_width(self.set.sidebar_w as f64) {
                Tray::say(&tray, self.s.as_ref(), "Drop images on the conversation or its message box.");
            } else {
                Tray::add(&tray, self.s.as_ref(), files);
            }
            return;
        }
        let Some(cmd_tray) = self.cmd_tray.get::<Tray>() else {
            return;
        };
        let (_, h) = self.s.as_ref().map(|s| s.viewport()).unwrap_or((1200.0, 800.0));
        let th = cmd_tray.borrow().height();
        if self.dialog.is_none() && y >= h - self.bar_h - th - self.d_msg_h {
            Tray::add(&cmd_tray, self.s.as_ref(), files);
            return;
        }
        Tray::say(
            &cmd_tray,
            self.s.as_ref(),
            "Drop images on the dispatcher bar below, or open a session and drop them there.",
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny_png() -> Vec<u8> {
        let mut out = Vec::new();
        let mut enc = png::Encoder::new(&mut out, 10, 6);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().unwrap();
        w.write_image_data(&vec![128u8; 10 * 6 * 4]).unwrap();
        drop(w);
        out
    }

    #[test]
    fn tray_adds_dedups_removes_and_takes_images() {
        let tray = Tray::new("$panel");
        assert_eq!(tray.borrow().height(), 0.0);
        let png = tiny_png();
        Tray::add(
            &tray,
            None,
            vec![
                File { name: "a.png".into(), type_: "image/png".into(), data: png.clone() },
                File { name: "dup.png".into(), type_: "image/png".into(), data: png },
            ],
        );
        assert_eq!(tray.borrow().imgs.len(), 1);
        assert_eq!(tray.borrow().height(), THUMB_H + 16.0);
        let taken = Tray::take(&tray);
        assert_eq!(taken.len(), 1);
        assert_eq!(tray.borrow().height(), 0.0);
    }

    #[test]
    fn tray_reports_non_image_file() {
        let tray = Tray::new("$panel");
        Tray::add(&tray, None, vec![File { name: "note.txt".into(), type_: "text/plain".into(), data: b"hi".to_vec() }]);
        assert!(value_text(&tray.borrow().note).contains("not an image"));
        assert_eq!(tray.borrow().height(), 26.0);
    }
}
