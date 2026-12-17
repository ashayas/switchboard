//! Headless rendering to RGBA images: Go's `RenderPNG`/`withShot`/`capturePNG` (terminal/run.go)
//! on a windowless wgpu device. Used for golden and parity screenshots and for tests.

use std::path::Path;
use std::sync::Arc;

use caution_gfx::{Color, DisplayList};
use caution_text::Registry;

use crate::device::{Device, Error, Filter};
use crate::renderer::{Frame, FrameResult, Renderer};
use crate::wgpu_device::{DeviceOptions, WgpuDevice};

/// An RGBA8 image, rows top to bottom. Pixels are premultiplied, as the scene stores them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub pix: Vec<u8>,
}

impl RgbaImage {
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let o = ((y * self.width + x) * 4) as usize;
        [self.pix[o], self.pix[o + 1], self.pix[o + 2], self.pix[o + 3]]
    }

    /// Encodes as PNG with alpha forced opaque, like Go's `capturePNG`.
    pub fn to_png(&self) -> Result<Vec<u8>, Error> {
        let mut pix = self.pix.clone();
        for a in pix.iter_mut().skip(3).step_by(4) {
            *a = 0xff;
        }
        let img = image::RgbaImage::from_raw(self.width, self.height, pix).ok_or("offscreen: bad image size")?;
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).map_err(|e| Error(e.to_string()))?;
        Ok(out.into_inner())
    }

    pub fn save_png(&self, path: impl AsRef<Path>) -> Result<(), Error> {
        std::fs::write(path, self.to_png()?).map_err(|e| Error(e.to_string()))
    }
}

/// Go `shotFailed`.
pub fn shot_failed(res: FrameResult) -> Result<(), Error> {
    if res.stopped {
        return Err("shot: drawing stopped after a GPU error".into());
    }
    if res.oversized {
        return Err("shot: the frame is past the GPU's texture limit".into());
    }
    if res.empty {
        return Err("shot: the frame has no area".into());
    }
    Ok(())
}

/// Renders display lists into a device texture and reads them back. Works with any
/// [`Device`]; [`Offscreen::new`] opens a headless wgpu device.
pub struct Offscreen<D: Device = WgpuDevice> {
    pub renderer: Renderer<D>,
    target: Option<(D::Texture, (i32, i32))>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Offscreen<WgpuDevice> {
    /// A headless wgpu renderer with a fresh font registry.
    pub fn new() -> Result<Self, Error> {
        Self::with_fonts(Registry::new())
    }

    pub fn with_fonts(fonts: Registry) -> Result<Self, Error> {
        let dev = WgpuDevice::headless_blocking(DeviceOptions::default())?;
        Self::from_device(dev, fonts)
    }
}

impl<D: Device> Drop for Offscreen<D> {
    fn drop(&mut self) {
        if let Some((t, _)) = self.target.take() {
            self.renderer.device_mut().delete_texture(t);
        }
    }
}

impl<D: Device> Offscreen<D> {
    pub fn from_device(dev: D, fonts: Registry) -> Result<Self, Error> {
        let renderer = Renderer::with_fonts(dev, fonts).map_err(|(e, _)| e)?;
        Ok(Offscreen { renderer, target: None })
    }

    /// Renders `dl` at `view_w`×`view_h` logical pixels and `dpr` device pixels per point,
    /// with `time` driving animated shaders. Go's `RenderPNG` is `dpr = 2, time = 1`.
    pub fn render(&mut self, dl: &Arc<DisplayList>, bg: Color, view_w: f32, view_h: f32, dpr: f32, time: f32) -> Result<RgbaImage, Error> {
        let max = self.renderer.device().max_texture_size();
        if !(view_w > 0.0 && view_h > 0.0 && dpr > 0.0) {
            return Err(Error(format!("shot: {view_w}x{view_h} at {dpr}x is outside the GPU's {max} px texture limit")));
        }
        let dw_f = (view_w as f64 * dpr as f64).round();
        let dh_f = (view_h as f64 * dpr as f64).round();
        if !dw_f.is_finite() || !dh_f.is_finite() || dw_f < 1.0 || dh_f < 1.0 || dw_f > max as f64 || dh_f > max as f64 {
            return Err(Error(format!("shot: {view_w}x{view_h} at {dpr}x is outside the GPU's {max} px texture limit")));
        }
        let (dw, dh) = (dw_f as i32, dh_f as i32);
        let target = match self.target.take() {
            Some((t, size)) if size == (dw, dh) => t,
            other => {
                if let Some((t, _)) = other {
                    self.renderer.device_mut().delete_texture(t);
                }
                self.renderer.device_mut().new_texture(dw, dh, Filter::Nearest)?
            }
        };
        let fr = Frame { view_w, view_h, dev_w: dw, dev_h: dh, target: Some(target.clone()), time, skip_unpainted: false };
        let res = self.renderer.render(dl, bg, &fr);
        let out = shot_failed(res).and_then(|_| self.renderer.device_mut().read_pixels(&target));
        match out {
            Ok(pix) => {
                self.target = Some((target, (dw, dh)));
                Ok(RgbaImage { width: dw as u32, height: dh as u32, pix })
            }
            Err(e) => {
                self.renderer.device_mut().delete_texture(target);
                Err(e)
            }
        }
    }

    /// Go's `RenderPNG` (2x, time 1).
    pub fn render_png(&mut self, dl: &Arc<DisplayList>, bg: Color, w: u32, h: u32, path: impl AsRef<Path>) -> Result<(), Error> {
        self.render(dl, bg, w as f32, h as f32, 2.0, 1.0)?.save_png(path)
    }

    /// Waits for pending image decodes (up to `timeout`) so a shot shows them, not placeholders.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn wait_images(&mut self, dl: &DisplayList, timeout: std::time::Duration) {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let mut pending = false;
            for c in dl.cmds.iter().filter(|c| c.kind == caution_gfx::CmdKind::Image) {
                pending |= !self.renderer.image_ready(&c.src)
                    && self.renderer.images.entry(&c.src).is_some_and(|e| e.state == crate::images::ImgState::Loading);
            }
            self.renderer.upload_images();
            if !pending || std::time::Instant::now() > deadline {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gputest;

    #[test]
    fn shot_too_large_makes_no_device_calls() {
        let mut o = Offscreen::from_device(gputest::Device::new(), Registry::new()).unwrap();
        let before = o.renderer.device().calls;
        let max = o.renderer.device().max_texture_size() as u32;
        let dir = std::env::temp_dir().join(format!("caution-gpu-shot-large-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("shot.png");
        let err = o.render_png(&Arc::new(DisplayList::new()), caution_gfx::BLACK, max, 10, &path);
        assert!(err.is_err(), "2x shot past the texture limit was accepted");
        assert_eq!(o.renderer.device().calls, before, "refused shot made device calls");
        assert!(!path.exists(), "failed shot wrote {}", path.display());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shot_lost_device_writes_no_file() {
        let mut o = Offscreen::from_device(gputest::Device::new(), Registry::new()).unwrap();
        let dl = Arc::new(DisplayList::new());
        // warm scene + target, then lose the device before readback
        let img = o.render(&dl, caution_gfx::BLACK, 40.0, 30.0, 2.0, 1.0).unwrap();
        assert_eq!((img.width, img.height), (80, 60));
        let calls = o.renderer.device().calls;
        o.renderer.device_mut().lose_at_call = calls + 1;
        let dir = std::env::temp_dir().join(format!("caution-gpu-shot-lost-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("shot.png");
        assert!(o.render_png(&dl, caution_gfx::BLACK, 40, 30, &path).is_err());
        assert!(!path.exists(), "capture from lost device wrote {}", path.display());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shot_renderer_stops_cleans_up_target() {
        let mut dev = gputest::Device::new();
        let seen = std::sync::atomic::AtomicUsize::new(0);
        dev.fail_texture = Some(Box::new(move |w, h| {
            w == 80 && h == 60 && seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1
        }));
        let mut o = Offscreen::from_device(dev, Registry::new()).unwrap();
        let live_before = o.renderer.device().textures();
        let dir = std::env::temp_dir().join(format!("caution-gpu-shot-stop-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("shot.png");
        let res = o.render_png(&Arc::new(DisplayList::new()), caution_gfx::BLACK, 40, 30, &path);
        assert!(res.is_err(), "shot succeeded after scene texture failed");
        assert!(!path.exists(), "failed shot wrote {}", path.display());
        assert_eq!(o.renderer.device().textures(), live_before, "target leaked after failed shot");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shot_reuses_target_and_forces_alpha_opaque() {
        let mut o = Offscreen::from_device(gputest::Device::new(), Registry::new()).unwrap();
        let dl = Arc::new(DisplayList::new());
        let img = o.render(&dl, caution_gfx::BLACK, 40.0, 30.0, 2.0, 1.0).unwrap();
        assert_eq!((img.width, img.height), (80, 60));
        let live = o.renderer.device().textures();
        for _ in 0..3 {
            o.render(&dl, caution_gfx::BLACK, 40.0, 30.0, 2.0, 1.0).unwrap();
        }
        assert_eq!(o.renderer.device().textures(), live, "repeated shots leaked textures");

        // gputest leaves pixels zeroed (alpha=0); to_png must force alpha=0xff like Go capturePNG
        let png = img.to_png().unwrap();
        let decoded = image::load_from_memory(&png).unwrap().to_rgba8();
        assert_eq!((decoded.width(), decoded.height()), (80, 60));
        assert!(decoded.pixels().all(|p| p.0[3] == 0xff), "PNG alpha must be forced to 0xff");
    }
}
