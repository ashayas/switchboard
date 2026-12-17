//! Port of terminal/gpu/gputest: a CPU fake device with fault injection, for renderer tests.

use std::cell::RefCell;
use std::rc::Rc;

use crate::device::{self, Error, Filter, PipelineSpec};

pub fn err_lost() -> Error {
    Error("gputest: device lost".into())
}
pub fn err_alloc() -> Error {
    Error("gputest: allocation failed".into())
}

#[derive(Debug, Default)]
pub struct TextureData {
    pub w: i32,
    pub h: i32,
    pub pix: Vec<u8>,
}

/// Shared handle; equality is identity like a Go pointer.
#[derive(Clone, Debug)]
pub struct Texture(pub Rc<RefCell<TextureData>>);

impl PartialEq for Texture {
    fn eq(&self, o: &Self) -> bool {
        Rc::ptr_eq(&self.0, &o.0)
    }
}

impl Texture {
    pub fn size(&self) -> (i32, i32) {
        let t = self.0.borrow();
        (t.w, t.h)
    }
}

#[derive(Debug, Default)]
pub struct Pipeline;

impl device::Pipeline for Pipeline {
    fn set(&mut self, _: &str, _: &[f32]) {}
}

pub type DrawHook = Box<dyn FnMut(Option<&TextureData>, &[f32], usize)>;
pub type WriteHook = Box<dyn FnMut(&TextureData, i32, i32)>;
pub type SizePred = Box<dyn Fn(i32, i32) -> bool>;

pub struct Device {
    pub max_texture: i32,
    pub fail_pipelines_after: i32,
    pub lose_at_call: i32,
    pub fail_texture: Option<SizePred>,
    pub fail_write: Option<SizePred>,
    pub drop_presents: bool,
    pub on_draw: Option<DrawHook>,
    pub on_write: Option<WriteHook>,

    pub calls: i32,
    pipelines: i32,
    textures: i32,
    target: Option<Texture>,
    target_w: i32,
    target_h: i32,
}

impl Default for Device {
    fn default() -> Self {
        Self::new()
    }
}

impl Device {
    pub fn new() -> Self {
        Device {
            max_texture: 4096,
            fail_pipelines_after: 0,
            lose_at_call: 0,
            fail_texture: None,
            fail_write: None,
            drop_presents: false,
            on_draw: None,
            on_write: None,
            calls: 0,
            pipelines: 0,
            textures: 0,
            target: None,
            target_w: 0,
            target_h: 0,
        }
    }

    fn call(&mut self) -> bool {
        self.calls += 1;
        !device::Device::lost(self)
    }

    pub fn textures(&self) -> i32 {
        self.textures
    }

    pub fn pipelines(&self) -> i32 {
        self.pipelines
    }
}

impl device::Device for Device {
    type Texture = Texture;
    type Pipeline = Pipeline;

    fn lost(&self) -> bool {
        self.lose_at_call > 0 && self.calls >= self.lose_at_call
    }

    fn max_texture_size(&self) -> i32 {
        self.max_texture
    }

    fn new_texture(&mut self, w: i32, h: i32, _: Filter) -> device::Result<Texture> {
        if w <= 0 || h <= 0 || w > self.max_texture || h > self.max_texture {
            panic!("gputest: {w}x{h} texture is outside 1..{}", self.max_texture);
        }
        if !self.call() {
            return Err(err_lost());
        }
        if self.fail_texture.as_ref().is_some_and(|f| f(w, h)) {
            return Err(err_alloc());
        }
        self.textures += 1;
        Ok(Texture(Rc::new(RefCell::new(TextureData { w, h, pix: vec![0; (w * h * 4) as usize] }))))
    }

    fn write_texture(&mut self, t: &Texture, y0: i32, rows: &[u8]) -> device::Result<()> {
        let (w, h) = t.size();
        let stride = (w * 4) as usize;
        let n = (rows.len() / stride) as i32;
        if rows.len() % stride != 0 || y0 < 0 || y0 + n > h {
            panic!("gputest: {} bytes at row {y0} don't fit a {w}x{h} texture", rows.len());
        }
        if !self.call() {
            return Err(err_lost());
        }
        if self.fail_write.as_ref().is_some_and(|f| f(w, h)) {
            return Err(err_alloc());
        }
        let mut tt = t.0.borrow_mut();
        let o = y0 as usize * stride;
        tt.pix[o..o + rows.len()].copy_from_slice(rows);
        if let Some(f) = self.on_write.as_mut() {
            f(&tt, y0, n);
        }
        Ok(())
    }

    fn delete_texture(&mut self, _: Texture) {
        self.call();
        self.textures -= 1;
    }

    fn new_pipeline(&mut self, _: PipelineSpec<'_>) -> device::Result<Pipeline> {
        if !self.call() {
            return Err(err_lost());
        }
        if self.fail_pipelines_after > 0 && self.pipelines >= self.fail_pipelines_after {
            return Err("gputest: pipeline compile failed".into());
        }
        self.pipelines += 1;
        Ok(Pipeline)
    }

    fn delete_pipeline(&mut self, _: Pipeline) {
        self.call();
        self.pipelines -= 1;
    }

    fn set_target(&mut self, t: Option<&Texture>, dev_w: i32, dev_h: i32) {
        self.call();
        self.target = t.cloned();
        (self.target_w, self.target_h) = match t {
            Some(t) => t.size(),
            None => (dev_w, dev_h),
        };
    }

    fn clear(&mut self, _: f32, _: f32, _: f32, _: f32) {
        self.call();
    }

    fn set_scissor(&mut self, _: Option<[i32; 4]>) {
        self.call();
    }

    fn draw(&mut self, _: &Pipeline, tex: Option<&Texture>, inst: &[f32], count: usize) {
        if !self.call() {
            return;
        }
        if let Some(f) = self.on_draw.as_mut() {
            match tex {
                Some(t) => f(Some(&t.0.borrow()), inst, count),
                None => f(None, inst, count),
            }
        }
    }

    fn copy(&mut self, src: &Texture) {
        let (w, h) = src.size();
        if w != self.target_w || h != self.target_h {
            panic!("gputest: Copy of {w}x{h} onto a {}x{} target", self.target_w, self.target_h);
        }
        self.call();
    }

    fn flip_y(&self, _: bool) -> f32 {
        -1.0
    }

    fn read_pixels(&mut self, t: &Texture) -> device::Result<Vec<u8>> {
        if !self.call() {
            return Err(err_lost());
        }
        Ok(t.0.borrow().pix.clone())
    }

    fn present(&mut self) -> bool {
        self.call() && !self.drop_presents
    }
}
