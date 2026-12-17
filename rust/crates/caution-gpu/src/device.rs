//! Port of terminal/gpu/gpu.go: the small device interface the renderer draws through.
//!
//! [`crate::WgpuDevice`] implements it for every real backend; [`crate::gputest::Device`] is the
//! CPU fake the renderer tests run against, like Go's gputest.

use std::fmt;

pub use crate::shaders::INSTANCE_FLOATS;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Filter {
    #[default]
    Linear,
    Nearest,
}

/// What a pipeline runs. Go passes GLSL vertex/fragment strings; here the built-in programs are
/// WGSL constants, so the spec names them and carries only the user fragment.
#[derive(Clone, Copy, Debug)]
pub enum PipelineSpec<'a> {
    /// The instanced SDF uber-shader (`vertSrc` + `fragSrc`).
    Uber,
    /// `quadVertSrc` + `wrapUserFrag(frag, names, with_content)`.
    User { frag: &'a str, names: &'a [&'a str], with_content: bool },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error(pub String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

impl From<String> for Error {
    fn from(s: String) -> Self {
        Error(s)
    }
}

impl From<&str> for Error {
    fn from(s: &str) -> Self {
        Error(s.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// `gpu.Pipeline`: uniforms are set by name and captured by the next draw.
pub trait Pipeline {
    fn set(&mut self, name: &str, v: &[f32]);
}

/// `gpu.Device`.
pub trait Device {
    /// Cheap handle; equality is identity.
    type Texture: Clone + PartialEq;
    type Pipeline: Pipeline;

    fn max_texture_size(&self) -> i32;
    fn new_texture(&mut self, w: i32, h: i32, f: Filter) -> Result<Self::Texture>;
    /// Writes whole rows starting at `y0`. `rows.len()` must be a multiple of the row size.
    fn write_texture(&mut self, t: &Self::Texture, y0: i32, rows: &[u8]) -> Result<()>;
    fn delete_texture(&mut self, t: Self::Texture);

    fn new_pipeline(&mut self, spec: PipelineSpec<'_>) -> Result<Self::Pipeline>;
    fn delete_pipeline(&mut self, p: Self::Pipeline);

    /// `None` targets the window surface, sized `dev_w`×`dev_h`.
    fn set_target(&mut self, t: Option<&Self::Texture>, dev_w: i32, dev_h: i32);
    /// Clears the whole target; scissor does not apply.
    fn clear(&mut self, r: f32, g: f32, b: f32, a: f32);
    fn set_scissor(&mut self, r: Option<[i32; 4]>);
    fn draw(&mut self, p: &Self::Pipeline, tex: Option<&Self::Texture>, inst: &[f32], count: usize);
    /// Copies `src` over the whole target (nearest, no blending, ignores the scissor).
    fn copy(&mut self, src: &Self::Texture);

    fn flip_y(&self, layer: bool) -> f32;

    fn read_pixels(&mut self, t: &Self::Texture) -> Result<Vec<u8>>;
    fn present(&mut self) -> bool;
    fn lost(&self) -> bool;
    /// Recreates the context after a loss. Only devices that can do so return true.
    fn restore(&mut self) -> bool {
        false
    }
}
