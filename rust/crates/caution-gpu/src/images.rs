//! Port of render/images.go + decode_native.go: async image decode, GPU upload, LRU eviction
//! of off-screen textures.
//!
//! Go guards every entry with one mutex because goroutines and the render thread share them.
//! Here only the render thread touches entries (they hold device textures, which need not be
//! `Send`); decode threads only push into the shared `done` queue.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use caution_gfx::{Fit, Rect};

use crate::device::{Device, Filter};

pub const MAX_IMAGE_PIXELS: i64 = 64 << 20;
/// Max bytes of cached textures that aren't on screen.
pub const IDLE_IMAGE_BYTES: usize = 64 << 20;

pub fn check_image_size(w: u32, h: u32) -> Result<(), String> {
    if w as i64 * h as i64 > MAX_IMAGE_PIXELS {
        return Err(format!("{w}x{h} is over the {} megapixel limit", MAX_IMAGE_PIXELS >> 20));
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ImgState {
    #[default]
    Loading,
    Ready,
    Error,
}

#[derive(Debug)]
pub struct ImageEntry<T> {
    pub state: ImgState,
    pub tex: Option<T>,
    pub w: i32,
    pub h: i32,
    pub used: u64,
    pub preload: bool,
    live: u64,
}

impl<T> Default for ImageEntry<T> {
    fn default() -> Self {
        ImageEntry { state: ImgState::Loading, tex: None, w: 0, h: 0, used: 0, preload: false, live: 0 }
    }
}

#[derive(Clone, Debug, Default)]
pub struct DecodedImage {
    pub src: Arc<str>,
    pub pix: Vec<u8>,
    pub w: i32,
    pub h: i32,
    pub err: bool,
}

pub type Fetcher = Arc<dyn Fn(&str) -> Result<Vec<u8>, String> + Send + Sync>;
pub type OnLoad = Arc<dyn Fn() + Send + Sync>;

pub struct ImageStore<T> {
    /// Loads non-`data:` sources (Go `Fetch`).
    pub fetch: Option<Fetcher>,
    /// Called from the decode thread when an image finishes (Go `OnLoad`); wake the frame loop.
    pub on_load: Option<OnLoad>,

    pub(crate) entries: HashMap<Arc<str>, ImageEntry<T>>,
    pub(crate) done: Arc<Mutex<Vec<DecodedImage>>>,
    frame: u64,
    uploaded: bool,
    spare: Vec<(u64, Arc<str>, usize)>,
    drained: Vec<DecodedImage>,
}

impl<T: Clone> Default for ImageStore<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Clone> ImageStore<T> {
    pub fn new() -> Self {
        ImageStore {
            fetch: None,
            on_load: None,
            entries: HashMap::new(),
            done: Arc::new(Mutex::new(Vec::new())),
            frame: 0,
            uploaded: false,
            spare: Vec::new(),
            drained: Vec::new(),
        }
    }

    /// Preloaded images stay until the app quits.
    pub fn preload(&mut self, src: &str) {
        self.get(src, true);
    }

    pub fn ready(&mut self, src: &str) -> bool {
        let frame = self.frame.max(1);
        let e = self.get(src, false);
        e.used = frame;
        e.state == ImgState::Ready
    }

    pub fn entry(&self, src: &str) -> Option<&ImageEntry<T>> {
        self.entries.get(src)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Sorted keys, for tests.
    pub fn keys(&self) -> Vec<String> {
        let mut k: Vec<String> = self.entries.keys().map(|s| s.to_string()).collect();
        k.sort();
        k
    }

    /// Go `Sweep(live)`: refreshes the on-screen entries and evicts the least recently shown
    /// off-screen textures past [`IDLE_IMAGE_BYTES`].
    pub fn sweep<'a, D: Device<Texture = T>>(&mut self, dev: &mut D, live: impl IntoIterator<Item = &'a str>) {
        self.frame += 1;
        if self.entries.is_empty() {
            return;
        }
        let frame = self.frame;
        for src in live {
            if let Some(e) = self.entries.get_mut(src) {
                e.used = frame;
                e.live = frame;
            }
        }
        let mut total = 0;
        for e in self.entries.values() {
            if e.live == frame || e.state != ImgState::Ready || e.preload {
                continue;
            }
            total += (e.w * e.h * 4) as usize;
        }
        if total <= IDLE_IMAGE_BYTES {
            return;
        }
        self.spare.clear();
        for (src, e) in &self.entries {
            if e.live == frame || e.state != ImgState::Ready || e.preload {
                continue;
            }
            let size = (e.w * e.h * 4) as usize;
            self.spare.push((e.used, src.clone(), size));
        }
        self.spare.sort_by_key(|x| x.0);
        for (_, src, size) in self.spare.drain(..) {
            if total <= IDLE_IMAGE_BYTES {
                break;
            }
            if let Some(e) = self.entries.remove(&src) {
                if let Some(t) = e.tex {
                    dev.delete_texture(t);
                }
            }
            total -= size;
        }
        self.spare.clear();
    }

    pub(crate) fn get(&mut self, src: &str, preload: bool) -> &mut ImageEntry<T> {
        if !self.entries.contains_key(src) {
            let key: Arc<str> = Arc::from(src);
            self.entries.insert(key.clone(), ImageEntry { preload, ..Default::default() });
            self.spawn_load(key);
        }
        let e = self.entries.get_mut(src).unwrap();
        e.preload |= preload;
        e
    }

    fn spawn_load(&self, src: Arc<str>) {
        let done = self.done.clone();
        let fetch = self.fetch.clone();
        let on_load = self.on_load.clone();
        let job = move || {
            let d = match fetch_and_decode(&src, fetch.as_deref()) {
                Ok((pix, w, h)) => DecodedImage { src, pix, w, h, err: false },
                Err(e) => {
                    log::warn!("caution: image {src:?} failed: {e}");
                    DecodedImage { src, err: true, ..Default::default() }
                }
            };
            done.lock().unwrap().push(d);
            if let Some(f) = on_load {
                f();
            }
        };
        #[cfg(not(target_arch = "wasm32"))]
        std::thread::spawn(job);
        // no threads on wasm32-unknown-unknown: decode inline (Go's js build decodes through
        // the browser's <img> asynchronously; that bridge belongs to caution-web)
        #[cfg(target_arch = "wasm32")]
        job();
    }

    /// Go `evict` after a device restore: textures died with the context.
    pub(crate) fn evict(&mut self) {
        let mut reload = Vec::new();
        self.entries.retain(|src, e| match () {
            _ if e.state == ImgState::Loading => true,
            _ if e.preload => {
                e.state = ImgState::Loading;
                e.tex = None;
                reload.push(src.clone());
                true
            }
            _ => false,
        });
        for src in reload {
            self.spawn_load(src);
        }
    }

    pub(crate) fn discard_uploads(&mut self) {
        self.done.lock().unwrap().clear();
    }

    /// Uploads finished decodes. Render thread only. Returns whether any arrived.
    pub fn upload<D: Device<Texture = T>>(&mut self, dev: &mut D) -> bool {
        if self.upload_inner(dev) {
            self.uploaded = true;
            return true;
        }
        false
    }

    pub(crate) fn drain_uploads<D: Device<Texture = T>>(&mut self, dev: &mut D) -> bool {
        let changed = self.upload_inner(dev) || self.uploaded;
        self.uploaded = false;
        changed
    }

    /// Queues a decoded image as if a load finished (tests and embedders with their own decoder).
    pub fn push_decoded(&mut self, d: DecodedImage) {
        self.entries.entry(d.src.clone()).or_default();
        self.done.lock().unwrap().push(d);
    }

    fn upload_inner<D: Device<Texture = T>>(&mut self, dev: &mut D) -> bool {
        if self.entries.is_empty() {
            return false;
        }
        {
            let mut done = self.done.lock().unwrap();
            std::mem::swap(&mut *done, &mut self.drained);
        }
        let any = !self.drained.is_empty();
        let max = dev.max_texture_size();
        for d in self.drained.drain(..) {
            let Some(e) = self.entries.get_mut(&d.src) else { continue };
            if d.err || d.w <= 0 || d.h <= 0 || d.w > max || d.h > max {
                e.state = ImgState::Error;
                continue;
            }
            let res = dev.new_texture(d.w, d.h, Filter::Linear).and_then(|tex| match dev.write_texture(&tex, 0, &d.pix) {
                Ok(()) => Ok(tex),
                Err(err) => {
                    dev.delete_texture(tex);
                    Err(err)
                }
            });
            match res {
                Ok(tex) => {
                    e.tex = Some(tex);
                    e.w = d.w;
                    e.h = d.h;
                    e.state = ImgState::Ready;
                }
                Err(err) => {
                    log::warn!("caution: image upload failed: {err} (src {:?})", d.src);
                    e.state = ImgState::Error;
                }
            }
        }
        any
    }
}

/// Go `fitImage`.
pub fn fit_image(b: Rect, iw: i32, ih: i32, fit: Fit) -> (Rect, f32, f32, f32, f32) {
    let (fw, fh) = (iw as f32, ih as f32);
    if fit == Fit::Contain && iw > 0 && ih > 0 {
        let s = (b.w / fw).min(b.h / fh);
        let (w, h) = (fw * s, fh * s);
        return (Rect::new(b.x + (b.w - w) / 2.0, b.y + (b.h - h) / 2.0, w, h), 0.0, 0.0, 1.0, 1.0);
    }
    if fit == Fit::Cover && iw > 0 && ih > 0 {
        let s = (b.w / fw).max(b.h / fh);
        let uw = b.w / (fw * s);
        let vh = b.h / (fh * s);
        let u0 = (1.0 - uw) / 2.0;
        let v0 = (1.0 - vh) / 2.0;
        return (b, u0, v0, u0 + uw, v0 + vh);
    }
    (b, 0.0, 0.0, 1.0, 1.0)
}

/// Go's `fetchAndDecode` (native): premultiplied RGBA8, computed the way Go's
/// `color.NRGBA.RGBA() >> 8` does.
pub fn fetch_and_decode(src: &str, fetch: Option<&(dyn Fn(&str) -> Result<Vec<u8>, String> + Send + Sync)>) -> Result<(Vec<u8>, i32, i32), String> {
    let raw = if src.starts_with("data:") {
        caution_wire::data_uri(src)?
    } else if let Some(f) = fetch {
        f(src)?
    } else {
        return Err("no fetcher configured".into());
    };
    decode(&raw)
}

pub fn decode(raw: &[u8]) -> Result<(Vec<u8>, i32, i32), String> {
    let reader = image::ImageReader::new(std::io::Cursor::new(raw)).with_guessed_format().map_err(|e| e.to_string())?;
    let (w, h) = reader.into_dimensions().map_err(|e| e.to_string())?;
    check_image_size(w, h)?;
    let reader = image::ImageReader::new(std::io::Cursor::new(raw)).with_guessed_format().map_err(|e| e.to_string())?;
    let img = reader.decode().map_err(|e| e.to_string())?;
    let mut pix = img.into_rgba8().into_raw();
    premultiply(&mut pix);
    Ok((pix, w as i32, h as i32))
}

/// `NRGBA.RGBA()`: 16-bit channels `c*0x101 * a*0x101 / 0xffff`, then `>> 8`.
pub fn premultiply(pix: &mut [u8]) {
    for p in pix.chunks_exact_mut(4) {
        let a = p[3] as u32 * 0x101;
        if a == 0xffff {
            continue;
        }
        for c in &mut p[..3] {
            *c = (((*c as u32 * 0x101) * a / 0xffff) >> 8) as u8;
        }
    }
}
