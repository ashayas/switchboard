//! Port of image_widget.go (and image_widget_test.go): inline and lightbox image widgets,
//! GIF frame decoding and animation playback, HTTP asset serving, disk persistence and
//! folder sandboxing. Uses canonical `sb_widget::Image` / `sb_widget::Widget`.

use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use caution::{button, dialog, glass, hstack, image as caution_image, panel, rich_text, vstack, Node, Session, Span, A};
use parking_lot::Mutex;
use sb_core::paste::megabytes;
use sb_core::{Agent, EntryKind, Hub, Meta};
use sb_widget::{Image as WidgetImage, Widget, MAX_IMAGES_BYTES};
use sha2::{Digest, Sha256};

use crate::view::View;

/// HTTP route serving widget images and decoded GIF/WebP frames.
pub const IMAGE_ROUTE: &str = "/widget-image/";
/// Maximum total decoded pixels kept across all frames of a single GIF (Go `gifPixels`).
pub const GIF_PIXELS: usize = 16 << 20;
/// Maximum number of GIFs whose decoded PNG frames remain in memory (Go `gifsKept`).
pub const GIFS_KEPT: usize = 12;
/// Horizontal inset subtracted from inline width for image cards (Go `imageCardInset`).
pub const IMAGE_CARD_INSET: f64 = 40.0;
/// Poll interval while the window is hidden (Go `busyHidden`).
pub const BUSY_HIDDEN: Duration = Duration::from_secs(1);
/// Default max height when `max_height` is unset (Go `imageH`).
pub const DEFAULT_IMAGE_H: f64 = 480.0;

/// Sniffs PNG / JPEG / GIF / WebP MIME types the same way Go's `http.DetectContentType` does.
pub fn detect_image_mime(data: &[u8]) -> Option<&'static str> {
    if data.len() >= 8 && &data[..8] == b"\x89PNG\r\n\x1a\n" {
        return Some("image/png");
    }
    if data.len() >= 3 && data[0] == 0xff && data[1] == 0xd8 && data[2] == 0xff {
        return Some("image/jpeg");
    }
    if data.len() >= 6 && (&data[..6] == b"GIF87a" || &data[..6] == b"GIF89a") {
        return Some("image/gif");
    }
    if data.len() >= 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    None
}

/// Decoded animation frames (PNG-encoded) and per-frame display durations.
#[derive(Clone, Debug)]
pub struct Animation {
    pub frames: Vec<Vec<u8>>,
    pub delays: Vec<Duration>,
}

struct ImageAsset {
    im: WidgetImage,
    decoded: OnceLock<Result<Arc<Animation>, String>>,
}

impl ImageAsset {
    fn new(im: WidgetImage) -> Self {
        Self { im, decoded: OnceLock::new() }
    }

    fn decode(&self) -> Result<Arc<Animation>, String> {
        self.decoded
            .get_or_init(|| {
                if self.im.typ == "image/gif" {
                    decode_gif(&self.im.data).map(Arc::new)
                } else {
                    let img = image::load_from_memory(&self.im.data).map_err(|e| e.to_string())?;
                    let mut out = Vec::new();
                    img.write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
                        .map_err(|e| e.to_string())?;
                    Ok(Arc::new(Animation { frames: vec![out], delays: vec![Duration::ZERO] }))
                }
            })
            .clone()
    }
}

#[derive(Default)]
struct AssetCache {
    by_key: HashMap<String, Arc<ImageAsset>>,
    frames: Vec<String>,
}

static IMAGE_ASSETS: OnceLock<Mutex<AssetCache>> = OnceLock::new();
static ROUTE_REGISTERED: OnceLock<()> = OnceLock::new();

fn assets() -> &'static Mutex<AssetCache> {
    IMAGE_ASSETS.get_or_init(|| Mutex::new(AssetCache::default()))
}

/// Registers `/widget-image/` on `caution::http`'s global mux once (Go `init()`).
pub fn register_image_route() {
    ROUTE_REGISTERED.get_or_init(|| {
        caution::http::handle_func(IMAGE_ROUTE, serve_widget_image);
    });
}

/// Go `imageKey`: first 16 bytes of SHA-256 hex-encoded.
pub fn image_key(im: &WidgetImage) -> String {
    let sum = Sha256::digest(&im.data);
    hex::encode(&sum[..16])
}

/// Go `imageSrc`: registers the asset and returns its URL (`frame < 0` = original).
pub fn image_src(im: &WidgetImage, frame: i32) -> String {
    register_image_route();
    let key = image_key(im);
    {
        let mut cache = assets().lock();
        cache.by_key.entry(key.clone()).or_insert_with(|| Arc::new(ImageAsset::new(im.clone())));
    }
    if frame < 0 {
        format!("{IMAGE_ROUTE}{key}")
    } else {
        format!("{IMAGE_ROUTE}{key}?frame={frame}")
    }
}

fn asset_for(im: &WidgetImage) -> Arc<ImageAsset> {
    let key = image_key(im);
    let _ = image_src(im, -1);
    assets().lock().by_key.get(&key).cloned().expect("inserted by image_src")
}

fn keep_decoded(key: &str) {
    let mut cache = assets().lock();
    if let Some(i) = cache.frames.iter().position(|k| k == key) {
        cache.frames.remove(i);
    }
    cache.frames.push(key.to_string());
    if cache.frames.len() > GIFS_KEPT {
        let evict = cache.frames.remove(0);
        if let Some(old) = cache.by_key.get(&evict).cloned() {
            cache.by_key.insert(evict, Arc::new(ImageAsset::new(old.im.clone())));
        }
    }
}

/// Go `imageFrames`: decodes and caches the PNG frames for `im`.
pub fn image_frames(im: &WidgetImage) -> Result<Arc<Animation>, String> {
    let a = asset_for(im);
    let anim = a.decode()?;
    keep_decoded(&image_key(im));
    Ok(anim)
}

/// Go `serveWidgetImage`: HTTP handler for `/widget-image/<key>[?frame=N]`.
pub fn serve_widget_image(r: &caution::http::Request, w: &mut caution::http::Response) {
    let key = r.path.strip_prefix(IMAGE_ROUTE).unwrap_or(&r.path);
    let a = { assets().lock().by_key.get(key).cloned() };
    let Some(a) = a else {
        w.not_found();
        return;
    };
    w.set_header("Cache-Control", "max-age=31536000, immutable");
    let frame = r.query("frame").unwrap_or_default();
    if frame.is_empty() && a.im.typ != "image/webp" {
        w.set_header("Content-Type", &a.im.typ);
        w.write(&a.im.data);
        return;
    }
    let n = frame.parse::<isize>().unwrap_or(0);
    let Ok(anim) = image_frames(&a.im) else {
        w.not_found();
        return;
    };
    if n < 0 || (n as usize) >= anim.frames.len() {
        w.not_found();
        return;
    }
    w.set_header("Content-Type", "image/png");
    w.write(&anim.frames[n as usize]);
}

/// Go `decodeGIF`: composites GIF frames (respecting disposal methods and pixel budget)
/// into PNG-encoded frames with per-frame durations.
pub fn decode_gif(data: &[u8]) -> Result<Animation, String> {
    let mut opts = gif::DecodeOptions::new();
    opts.set_color_output(gif::ColorOutput::RGBA);
    let mut dec = opts.read_info(Cursor::new(data)).map_err(|e| e.to_string())?;
    let mut width = dec.width() as usize;
    let mut height = dec.height() as usize;

    struct RawFrame {
        left: usize,
        top: usize,
        w: usize,
        h: usize,
        delay: u16,
        dispose: gif::DisposalMethod,
        buf: Vec<u8>,
    }
    let mut raw = Vec::new();
    while let Some(frame) = dec.read_next_frame().map_err(|e| e.to_string())? {
        raw.push(RawFrame {
            left: frame.left as usize,
            top: frame.top as usize,
            w: frame.width as usize,
            h: frame.height as usize,
            delay: frame.delay,
            dispose: frame.dispose,
            buf: frame.buffer.to_vec(),
        });
    }
    if (width == 0 || height == 0) && !raw.is_empty() {
        width = raw[0].w;
        height = raw[0].h;
    }
    if width == 0 || height == 0 {
        return Ok(Animation { frames: vec![], delays: vec![] });
    }
    let px = width.saturating_mul(height);
    let step = if px > 0 {
        1.max((raw.len().saturating_mul(px) + GIF_PIXELS - 1) / GIF_PIXELS)
    } else {
        1
    };

    let mut canvas = vec![0u8; width * height * 4];
    let mut anim = Animation { frames: Vec::new(), delays: Vec::new() };

    for (i, f) in raw.iter().enumerate() {
        let before = if f.dispose == gif::DisposalMethod::Previous {
            Some(canvas.clone())
        } else {
            None
        };

        for fy in 0..f.h {
            let cy = f.top + fy;
            if cy >= height {
                continue;
            }
            for fx in 0..f.w {
                let cx = f.left + fx;
                if cx >= width {
                    continue;
                }
                let si = (fy * f.w + fx) * 4;
                let di = (cy * width + cx) * 4;
                let sa = f.buf[si + 3] as u32;
                if sa == 255 {
                    canvas[di..di + 4].copy_from_slice(&f.buf[si..si + 4]);
                } else if sa > 0 {
                    let da = canvas[di + 3] as u32;
                    let inv = 255 - sa;
                    let out_a = sa + (da * inv + 127) / 255;
                    if out_a > 0 {
                        for c in 0..3 {
                            let s = f.buf[si + c] as u32 * sa;
                            let d = (canvas[di + c] as u32 * da * inv + 127) / 255;
                            canvas[di + c] = ((s + d + out_a / 2) / out_a).min(255) as u8;
                        }
                        canvas[di + 3] = out_a.min(255) as u8;
                    }
                }
            }
        }

        let delay = if f.delay > 1 {
            Duration::from_millis(f.delay as u64 * 10)
        } else {
            Duration::from_millis(100)
        };

        if i % step == 0 {
            let mut out = Vec::new();
            let mut enc = png::Encoder::new(&mut out, width as u32, height as u32);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut writer = enc.write_header().map_err(|e| e.to_string())?;
            writer.write_image_data(&canvas).map_err(|e| e.to_string())?;
            drop(writer);
            anim.frames.push(out);
            anim.delays.push(delay);
        } else if let Some(last) = anim.delays.last_mut() {
            *last += delay;
        }

        match f.dispose {
            gif::DisposalMethod::Background => {
                for fy in 0..f.h {
                    let cy = f.top + fy;
                    if cy >= height {
                        continue;
                    }
                    for fx in 0..f.w {
                        let cx = f.left + fx;
                        if cx >= width {
                            continue;
                        }
                        let di = (cy * width + cx) * 4;
                        canvas[di..di + 4].fill(0);
                    }
                }
            }
            gif::DisposalMethod::Previous => {
                if let Some(prev) = before {
                    canvas = prev;
                }
            }
            _ => {}
        }
    }
    Ok(anim)
}

/// Go `imageFit`: scales `(pw, ph)` to fit within `(avail, max_h)` preserving aspect ratio
/// without upscaling past `pw`.
pub fn image_fit(pw: f64, ph: f64, avail: f64, max_h: f64) -> (f64, f64) {
    let mut w = pw.min(avail);
    let mut h = w * ph / pw;
    if h > max_h {
        h = max_h;
        w = h * pw / ph;
    }
    (w, h)
}

/// Go `imageStoreDir`: `<state_dir>/widget-images/<session_id>`.
pub fn image_store_dir(hub: Option<&Hub>, id: &str) -> String {
    let Some(h) = hub else {
        return String::new();
    };
    if h.path.is_empty() || id.is_empty() {
        return String::new();
    }
    let dir = Path::new(&h.path).parent().unwrap_or_else(|| Path::new("."));
    dir.join("widget-images").join(id).to_string_lossy().into_owned()
}

/// Go `(*Agent).imageBytes`: total bytes of images currently held in `a`'s widget entries,
/// excluding widget `except`.
pub fn agent_image_bytes(a: &Agent, except: &str) -> usize {
    let inner = a.mu.lock();
    let Some(widgets) = &inner.widgets else {
        return 0;
    };
    let mut n = 0usize;
    for (id, &i) in widgets {
        if id == except || i >= inner.entries.len() {
            continue;
        }
        let e = &inner.entries[i];
        if e.kind == EntryKind::Widget {
            if let Some(val) = &e.widget {
                if let Some(b) = val.get("image").and_then(|im| im.get("_bytes")).and_then(|v| v.as_u64()) {
                    n += b as usize;
                }
            }
        }
    }
    n
}

/// Go `(*Agent).checkImageRoom`: verifies adding `im` (replacing `widget_id`) stays within 64 MB.
pub fn check_image_room(used_except: usize, im: &WidgetImage) -> Result<(), String> {
    if used_except + im.data.len() > MAX_IMAGES_BYTES {
        return Err(format!(
            "this conversation's images take {}, and this one would pass the {} MB limit; replace an earlier image by its id instead",
            megabytes(used_except),
            MAX_IMAGES_BYTES >> 20
        ));
    }
    Ok(())
}

/// Go `storeWidgetImage`: writes `im.data` to `<dir>/<id>` (or removes it when `im` is None).
pub fn store_widget_image(dir: &str, id: &str, im: Option<&WidgetImage>) {
    if dir.is_empty() {
        return;
    }
    let p = Path::new(dir).join(id);
    let Some(im) = im else {
        let _ = std::fs::remove_file(&p);
        return;
    };
    if let Err(e) = std::fs::create_dir_all(dir) {
        log::warn!("save widget image: {e}");
        return;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    if let Err(e) = std::fs::write(&p, &im.data) {
        log::warn!("save widget image: {e}");
        return;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
    }
}

/// Go `loadWidgetImage`: tries the persisted copy in `dir` first, then reads from `roots`.
pub fn load_widget_image(dir: &str, roots: &[String], id: &str, im: &mut WidgetImage) -> Result<(), String> {
    if !dir.is_empty() {
        if let Ok(data) = std::fs::read(Path::new(dir).join(id)) {
            if im.load(data).is_ok() {
                return Ok(());
            }
        }
    }
    read_image_within(im, roots)
}

/// Go `imageRoots`: folders a local session may read widget images from.
pub fn image_roots(m: &Meta, store: &str) -> Vec<String> {
    let mut roots = vec![
        m.cwd.clone(),
        m.worktree.clone(),
        std::env::temp_dir().to_string_lossy().into_owned(),
        store.to_string(),
    ];
    #[cfg(not(windows))]
    roots.push("/tmp".to_string());
    roots.retain(|r| !r.is_empty());
    roots
}

/// Resolves symlinks like Go `realPath` (falling back to lexical clean when a path doesn't exist).
pub fn real_path(p: &str) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| clean_path_buf(Path::new(p)))
}

fn clean_path_buf(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Go `within(dir, p)`: true when `p` (after resolving symlinks) lies inside `dir`.
pub fn within(dir: &str, p: &str) -> bool {
    if dir.is_empty() || p.is_empty() {
        return false;
    }
    let rd = real_path(dir);
    let rp = real_path(p);
    rp == rd || rp.starts_with(&rd)
}

/// Go `readImageWithin`.
pub fn read_image_within(im: &mut WidgetImage, roots: &[String]) -> Result<(), String> {
    for r in roots {
        if within(r, &im.path) {
            return im.read().map_err(|e| e.to_string());
        }
    }
    Err(format!(
        "image: {} is outside the folders this session can show images from: {}",
        im.path,
        roots.join(", ")
    ))
}

/// Go `under(n, top)`: true when `n` is `top` or a descendant of `top`.
pub fn under(n: &Node, top: &Node) -> bool {
    let mut cur = Some(n.clone());
    while let Some(node) = cur {
        if &node == top {
            return true;
        }
        cur = node.parent();
    }
    false
}

/// Go `(*focusView).imageWidget`: inline image card with click-to-enlarge and optional caption.
pub fn build_image_widget(
    im: &WidgetImage,
    avail: Option<f64>,
    session: Option<&Session>,
    root: Option<&Node>,
    on_open: impl Fn() + 'static,
) -> Node {
    let avail = avail.map(|w| (w - IMAGE_CARD_INSET).max(120.0)).unwrap_or(640.0);
    let max_h = if im.max_height > 0.0 { im.max_height } else { DEFAULT_IMAGE_H };
    let (iw, ih) = image_fit(im.w.max(1) as f64, im.h.max(1) as f64, avail, max_h);
    let img = caution_image(image_src(im, -1)).w(iw).h(ih).anchor(A::fill());
    if let (Some(s), Some(r)) = (session, root) {
        play_gif(s, r.clone(), img.clone(), im.clone());
    }
    let open = glass()
        .anchor(A::fill())
        .tip("Open larger")
        .on_pick(move |_, _, _| on_open());
    let col = vstack().gap(6.0).kids([panel().w(iw).h(ih).kids([img, open])]);
    if !im.caption.is_empty() {
        col.add(
            rich_text([Span::new(&im.caption)])
                .font_size(12.0)
                .color("$inkDim")
                .selectable(),
        );
    }
    col
}

/// Go `(*View).openImage`: lightbox dialog showing the image scaled to the viewport.
pub fn build_open_image_dialog(
    title: &str,
    im: &WidgetImage,
    session: Option<&Session>,
    root: Option<&Node>,
    on_close: impl Fn() + 'static,
) -> Node {
    let (vw, vh) = session.map(|s| s.viewport()).unwrap_or((1200.0, 800.0));
    let title = if !title.is_empty() {
        title.to_string()
    } else if !im.caption.is_empty() {
        im.caption.clone()
    } else {
        Path::new(&im.path)
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    let (iw, ih) = image_fit(
        im.w.max(1) as f64,
        im.h.max(1) as f64,
        (vw - 120.0).max(120.0),
        (vh - 200.0).max(80.0),
    );
    let img = caution_image(image_src(im, -1))
        .w(iw)
        .h(ih)
        .anchor(A::new().center_x(0.0).top(16.0));
    if let (Some(s), Some(r)) = (session, root) {
        play_gif(s, r.clone(), img.clone(), im.clone());
    }
    dialog(title).card_size((iw + 40.0).max(320.0), ih + 110.0).kids([
        img,
        hstack()
            .anchor(A::new().right(20.0).bottom(20.0))
            .kids([button("Close").on_click(on_close)]),
    ])
}

impl View {
    /// Port of Go `(v *View) openImage(w *widget.Widget)`.
    pub fn open_image(&mut self, w: &Widget) {
        let Some(im) = &w.image else { return };
        let on_close = self.cb(|v| v.close_dialog());
        let dlg = build_open_image_dialog(&w.title, im, self.s.as_ref(), self.root.as_ref(), on_close);
        self.show_dialog(dlg);
    }

    /// Port of Go `(v *View) playGIF(img *caution.Node, im *widget.Image)`.
    pub fn play_gif(&self, img: &Node, im: &WidgetImage) {
        if let (Some(s), Some(r)) = (&self.s, &self.root) {
            play_gif(s, r.clone(), img.clone(), im.clone());
        }
    }
}

struct GifPlayer {
    root: Node,
    img: Node,
    srcs: Vec<String>,
    delays: Vec<Duration>,
    i: usize,
}

/// Go `(*View).playGIF`: decodes GIF frames in the background and cycles `img` on the session
/// thread until `img` is detached from `root` or the session ends.
pub fn play_gif(session: &Session, root: Node, img: Node, im: WidgetImage) {
    if im.typ != "image/gif" {
        return;
    }
    let pinned_pair = session.pin((root, img));
    std::thread::spawn(move || {
        let Ok(anim) = image_frames(&im) else {
            return;
        };
        if anim.frames.len() < 2 {
            return;
        }
        let srcs: Vec<String> = (0..anim.frames.len()).map(|i| image_src(&im, i as i32)).collect();
        let delays = anim.delays.clone();
        let handle = pinned_pair.handle();
        pinned_pair.update(move |(root, img)| {
            let Some(s) = img.session().or_else(|| root.session()) else {
                return;
            };
            s.preload(srcs.iter().map(String::as_str));
            img.set_src(&srcs[0]);
            let first = delays[0];
            let player = s.pin(std::cell::RefCell::new(GifPlayer {
                root: root.clone(),
                img: img.clone(),
                srcs,
                delays,
                i: 0,
            }));
            schedule_gif_step(handle, player, first);
        });
    });
}

fn schedule_gif_step(
    handle: caution::SessionHandle,
    player: caution::Pinned<std::cell::RefCell<GifPlayer>>,
    delay: Duration,
) {
    let timer = sb_core::signal::Timer::after(delay, move || {
        if handle.done().is_done() {
            return;
        }
        let next_player = player.clone();
        let next_handle = handle.clone();
        player.update(move |cell| {
            let mut p = cell.borrow_mut();
            if next_handle.done().is_done() || !under(&p.img, &p.root) {
                return;
            }
            if !next_handle.visible() {
                schedule_gif_step(next_handle, next_player, BUSY_HIDDEN);
                return;
            }
            p.i = (p.i + 1) % p.srcs.len();
            let src = p.srcs[p.i].clone();
            let d = p.delays[p.i];
            p.img.set_src(&src);
            schedule_gif_step(next_handle, next_player, d);
        });
    });
    std::mem::forget(timer);
}

#[cfg(test)]
mod tests {
    use super::*;
    use sb_widget::MAX_IMAGE_BYTES;

    fn png_bytes(w: u32, h: u32) -> Vec<u8> {
        let mut buf = vec![0u8; (w * h * 4) as usize];
        for (i, b) in buf.iter_mut().enumerate() {
            *b = (i.wrapping_mul(42) & 0xff) as u8;
        }
        let mut out = Vec::new();
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().unwrap();
        writer.write_image_data(&buf).unwrap();
        drop(writer);
        out
    }

    fn gif_bytes(delays: &[u16]) -> Vec<u8> {
        let pal: &[u8] = &[0, 0, 0, 255, 255, 255, 255, 0, 0];
        let mut out = Vec::new();
        {
            let mut enc = gif::Encoder::new(&mut out, 4, 2, pal).unwrap();
            for (i, &d) in delays.iter().enumerate() {
                let mut pixels = vec![0u8; 8];
                pixels[i % 4] = (i % 3) as u8;
                let mut frame = gif::Frame::from_indexed_pixels(4, 2, pixels, None);
                frame.delay = d;
                enc.write_frame(&frame).unwrap();
            }
        }
        out
    }

    fn fetch(src: &str) -> (u16, Vec<u8>) {
        let (path, query) = src.split_once('?').unwrap_or((src, ""));
        let req = caution::http::Request {
            method: "GET".into(),
            path: path.into(),
            raw_query: query.into(),
            ..Default::default()
        };
        let mut resp = caution::http::Response::new();
        serve_widget_image(&req, &mut resp);
        (resp.status(), resp.body().to_vec())
    }

    #[test]
    fn the_guide_entry_for_earth_still_shows_after_its_file_is_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let data = png_bytes(6, 4);
        let p = dir.path().join("earth.png");
        std::fs::write(&p, &data).unwrap();

        let mut im = WidgetImage {
            path: p.to_string_lossy().into_owned(),
            caption: "Mostly harmless".into(),
            ..Default::default()
        };
        read_image_within(&mut im, &[dir.path().to_string_lossy().into_owned()]).unwrap();
        std::fs::remove_file(&p).unwrap();

        assert_eq!(im.data, data);
        assert_eq!((im.w, im.h), (6, 4));
        assert_eq!(im.caption, "Mostly harmless");

        let (code, body) = fetch(&image_src(&im, -1));
        assert_eq!(code, 200);
        assert_eq!(body, data);
    }

    #[test]
    fn the_image_widget_refuses_anything_that_is_not_a_small_image() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_string_lossy().into_owned();
        let towel = dir.path().join("towel.txt");
        std::fs::write(&towel, b"Don't Panic").unwrap();
        let mut im = WidgetImage { path: towel.to_string_lossy().into_owned(), ..Default::default() };
        let err = read_image_within(&mut im, std::slice::from_ref(&root)).unwrap_err();
        assert!(err.contains("not a PNG, JPEG, GIF or WebP image"), "got: {err}");

        let missing = dir.path().join("vogon-poetry.png");
        let mut im = WidgetImage { path: missing.to_string_lossy().into_owned(), ..Default::default() };
        assert!(read_image_within(&mut im, std::slice::from_ref(&root)).is_err());

        let mut big_data = png_bytes(2, 2);
        big_data.resize(big_data.len() + MAX_IMAGE_BYTES, 0);
        let big = dir.path().join("deep-thought.png");
        std::fs::write(&big, &big_data).unwrap();
        let mut im = WidgetImage { path: big.to_string_lossy().into_owned(), ..Default::default() };
        let err = read_image_within(&mut im, &[root]).unwrap_err();
        assert!(err.contains("10.0 MB"), "got: {err}");
    }

    #[test]
    fn a_conversation_keeps_at_most_64mb_of_images() {
        let mut data = png_bytes(2, 2);
        data.resize(MAX_IMAGE_BYTES - 1024, 0);
        let mut im = WidgetImage::default();
        im.load(data).unwrap();
        let each = im.data.len();
        assert!(check_image_room(5 * each, &im).is_ok());
        let err = check_image_room(6 * each, &im).unwrap_err();
        assert!(err.contains("64 MB"), "got: {err}");
        assert!(check_image_room(5 * each, &im).is_ok());
    }

    #[test]
    fn an_image_comes_back_after_a_restart_with_its_file_gone() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("widget-images").join("s1");
        let data = gif_bytes(&[10, 20]);
        let p = dir.path().join("improbability.gif");
        std::fs::write(&p, &data).unwrap();
        let mut im = WidgetImage {
            path: p.to_string_lossy().into_owned(),
            caption: "Infinite Improbability Drive".into(),
            ..Default::default()
        };
        im.read().unwrap();
        store_widget_image(&store.to_string_lossy(), "w1", Some(&im));
        std::fs::remove_file(&p).unwrap();

        let mut back = WidgetImage {
            path: p.to_string_lossy().into_owned(),
            caption: "Infinite Improbability Drive".into(),
            ..Default::default()
        };
        load_widget_image(&store.to_string_lossy(), &[], "w1", &mut back).unwrap();
        assert_eq!(back.data, data);
        assert_eq!(back.caption, "Infinite Improbability Drive");

        store_widget_image(&store.to_string_lossy(), "w1", None);
        assert!(!store.join("w1").exists());
    }

    #[test]
    fn an_animated_gif_plays_with_its_own_frame_timings() {
        let mut im = WidgetImage::default();
        im.load(gif_bytes(&[10, 25, 0])).unwrap();
        let anim = image_frames(&im).unwrap();
        assert_eq!(
            anim.delays,
            vec![Duration::from_millis(100), Duration::from_millis(250), Duration::from_millis(100)]
        );
        let (code, body) = fetch(&image_src(&im, 2));
        assert_eq!(code, 200);
        assert!(image::load_from_memory_with_format(&body, image::ImageFormat::Png).is_ok());
        let (code, _) = fetch(&image_src(&im, 3));
        assert_eq!(code, 404);
    }

    #[test]
    fn an_image_fits_the_conversation_and_keeps_its_shape() {
        let cases = [
            (2880.0, 1800.0, 720.0, 480.0, 720.0, 450.0),
            (400.0, 300.0, 720.0, 480.0, 400.0, 300.0),
            (1000.0, 2000.0, 720.0, 480.0, 240.0, 480.0),
            (4200.0, 42.0, 420.0, 480.0, 420.0, 4.2),
        ];
        for (pw, ph, avail, max_h, want_w, want_h) in cases {
            let (w, h) = image_fit(pw, ph, avail, max_h);
            assert!((w - want_w).abs() < 1e-9 && (h - want_h).abs() < 1e-9, "{w}x{h} != {want_w}x{want_h}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_image_widget_refuses_a_file_outside_the_sessions_folders() {
        let allowed = tempfile::tempdir().unwrap();
        let outside_dir = tempfile::tempdir().unwrap();
        let outside = outside_dir.path().join("icon.png");
        std::fs::write(&outside, png_bytes(4, 4)).unwrap();

        let roots = vec![allowed.path().to_string_lossy().into_owned()];
        let mut im = WidgetImage { path: outside.to_string_lossy().into_owned(), ..Default::default() };
        let err = read_image_within(&mut im, &roots).unwrap_err();
        assert!(err.contains("outside") && err.contains(&roots[0]), "got: {err}");

        let link = allowed.path().join("heart-of-gold.png");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        let mut im_link = WidgetImage { path: link.to_string_lossy().into_owned(), ..Default::default() };
        let err = read_image_within(&mut im_link, &roots).unwrap_err();
        assert!(err.contains("outside"), "symlink was allowed: {err}");
    }

    #[test]
    fn the_image_widget_shows_a_file_in_the_sessions_folder_or_worktree() {
        let repo = tempfile::tempdir().unwrap();
        let sub = repo.path().join("platform");
        std::fs::create_dir_all(&sub).unwrap();
        let icon = repo.path().join("icon.png");
        std::fs::write(&icon, png_bytes(4, 4)).unwrap();

        let m1 = Meta { cwd: repo.path().to_string_lossy().into_owned(), ..Default::default() };
        let mut im1 = WidgetImage { path: icon.to_string_lossy().into_owned(), ..Default::default() };
        assert!(read_image_within(&mut im1, &image_roots(&m1, "")).is_ok());

        let m2 = Meta {
            cwd: sub.to_string_lossy().into_owned(),
            worktree: repo.path().to_string_lossy().into_owned(),
            ..Default::default()
        };
        let mut im2 = WidgetImage { path: icon.to_string_lossy().into_owned(), ..Default::default() };
        assert!(read_image_within(&mut im2, &image_roots(&m2, "")).is_ok());
    }
}
