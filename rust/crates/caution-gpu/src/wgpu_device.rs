//! The wgpu implementation of [`crate::Device`]: one backend for Metal, Vulkan, DX12 and WebGL2,
//! replacing Go's metal/vulkan/d3d11/glgpu packages.
//!
//! It follows the Go Metal backend (metal_darwin.go) closely:
//! - Draws are recorded per target and become one render pass when the target changes, a
//!   texture is written or read, or the frame is presented. `clear` turns into the next pass's
//!   load op, so like Metal it ignores the scissor.
//! - Instances, per-draw uniforms and texture uploads go into CPU arenas that are written into
//!   reused, growing GPU buffers once per submit (Metal's per-frame arena). Texture uploads are
//!   buffer→texture copies recorded in the command stream, so they stay ordered with draws the way
//!   Metal's blit encoders are (the atlas can be reset and rewritten mid-frame).
//! - The window target is acquired lazily and the scene is copied onto it with a nearest blit
//!   (`copy`), then presented.
//!
//! wgpu's clip space is y-up with texture row 0 at the top, so `flip_y` is -1 for every target,
//! exactly like Metal.

use std::borrow::Cow;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use crate::device::{self, Error, Filter, PipelineSpec, Result, INSTANCE_FLOATS};
use crate::shaders::{self, UniformLayout};

const TEX_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
/// Bytes reserved per draw in the uniform arena; also the dynamic binding size. 47 custom
/// floats fit after the 68-byte fixed prefix.
const UBO_SLOT: u64 = 256;
const COPY_ALIGN: u64 = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as u64;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// A device texture. Cloning shares it; equality is identity.
#[derive(Clone)]
pub struct GpuTexture(Arc<TexInner>);

struct TexInner {
    id: u64,
    tex: wgpu::Texture,
    view: wgpu::TextureView,
    bind: wgpu::BindGroup,
    w: i32,
    h: i32,
}

impl PartialEq for GpuTexture {
    fn eq(&self, o: &Self) -> bool {
        self.0.id == o.0.id
    }
}

impl std::fmt::Debug for GpuTexture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "GpuTexture#{}({}x{})", self.0.id, self.0.w, self.0.h)
    }
}

impl GpuTexture {
    pub fn size(&self) -> (i32, i32) {
        (self.0.w, self.0.h)
    }
    pub fn raw(&self) -> &wgpu::Texture {
        &self.0.tex
    }
}

pub struct GpuPipeline {
    id: u64,
    pipe: wgpu::RenderPipeline,
    layout: Arc<UniformLayout>,
    ubo: Vec<u8>,
    instanced: bool,
}

impl device::Pipeline for GpuPipeline {
    #[inline]
    fn set(&mut self, name: &str, v: &[f32]) {
        self.layout.put(&mut self.ubo, name, v);
    }
}

#[inline]
fn align_up(v: u64, align: u64) -> u64 {
    debug_assert!(align.is_power_of_two());
    (v + align - 1) & !(align - 1)
}

/// A CPU staging vector backed by one reusable GPU buffer that only ever grows.
struct Arena {
    cpu: Vec<u8>,
    buf: wgpu::Buffer,
    cap: u64,
    usage: wgpu::BufferUsages,
    label: &'static str,
    /// Bumped whenever `buf` is replaced, so dependent bind groups can be rebuilt.
    generation: u64,
}

impl Arena {
    fn new(dev: &wgpu::Device, label: &'static str, cap: u64, usage: wgpu::BufferUsages) -> Self {
        let usage = usage | wgpu::BufferUsages::COPY_DST;
        let buf = dev.create_buffer(&wgpu::BufferDescriptor { label: Some(label), size: cap, usage, mapped_at_creation: false });
        Arena { cpu: Vec::with_capacity(cap as usize), buf, cap, usage, label, generation: 0 }
    }

    fn reserve_at(&mut self, dev: &wgpu::Device, queue: &wgpu::Queue, reserve: u64, align: u64) -> u64 {
        let mut off = align_up(self.cpu.len() as u64, align);
        if off + reserve > self.cap {
            // work already recorded keeps the old buffer alive and gets its bytes now
            self.flush(queue);
            let mut cap = self.cap * 2;
            while cap < reserve {
                cap *= 2;
            }
            self.buf = dev.create_buffer(&wgpu::BufferDescriptor { label: Some(self.label), size: cap, usage: self.usage, mapped_at_creation: false });
            self.cap = cap;
            self.generation += 1;
            off = 0;
        }
        off
    }

    /// Reserves `n` zeroed bytes at an `align`ed offset and returns the offset; the caller fills
    /// `self.cpu[off..off + n]`.
    fn alloc(&mut self, dev: &wgpu::Device, queue: &wgpu::Queue, n: u64, align: u64) -> u64 {
        let off = self.reserve_at(dev, queue, n, align);
        self.cpu.resize((off + n) as usize, 0);
        off
    }

    /// Appends `bytes` at an `align`ed offset without zero-filling the overwritten range.
    /// `reserve` is the minimum GPU buffer range needed starting at the returned offset
    /// (at least `bytes.len()`).
    #[inline]
    fn push_bytes(&mut self, dev: &wgpu::Device, queue: &wgpu::Queue, bytes: &[u8], reserve: u64, align: u64) -> u64 {
        let off = self.reserve_at(dev, queue, reserve.max(bytes.len() as u64), align);
        self.cpu.resize(off as usize, 0);
        self.cpu.extend_from_slice(bytes);
        off
    }

    fn flush(&mut self, queue: &wgpu::Queue) {
        if !self.cpu.is_empty() {
            let n = align_up(self.cpu.len() as u64, 4);
            self.cpu.resize(n as usize, 0);
            queue.write_buffer(&self.buf, 0, &self.cpu);
            self.cpu.clear();
        }
    }
}

enum Op {
    Scissor([u32; 4]),
    Draw {
        pipe_id: u64,
        pipe: wgpu::RenderPipeline,
        ubo_gen: u64,
        ubo: wgpu::BindGroup,
        ubo_off: u32,
        tex_id: u64,
        tex: wgpu::BindGroup,
        inst: Option<(wgpu::Buffer, u64, u64)>,
        count: u32,
    },
    Blit {
        pipe_id: u64,
        pipe: wgpu::RenderPipeline,
        tex: wgpu::BindGroup,
    },
}

struct SurfaceState {
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    configured: bool,
    current: Option<(wgpu::SurfaceTexture, wgpu::TextureView)>,
}

/// Options for opening a device.
#[derive(Clone, Debug)]
pub struct DeviceOptions {
    /// Backends to try; defaults to the platform's preferred one (Metal on macOS, DX12 on
    /// Windows, Vulkan then GL on Linux, WebGL2 in the browser).
    pub backends: Option<wgpu::Backends>,
    /// Use a software adapter (WARP on Windows) even when hardware is available.
    pub force_fallback: bool,
    /// Vsync the window (`displaySyncEnabled` in Go).
    pub vsync: bool,
}

impl Default for DeviceOptions {
    fn default() -> Self {
        DeviceOptions { backends: None, force_fallback: false, vsync: true }
    }
}

fn default_backends() -> wgpu::Backends {
    if cfg!(target_arch = "wasm32") {
        wgpu::Backends::GL
    } else if cfg!(target_os = "macos") || cfg!(target_os = "ios") {
        wgpu::Backends::METAL
    } else if cfg!(windows) {
        // the DX11-only gap: Go's d3d11 backend ran on feature level 10/11 hardware without
        // DX12 drivers; wgpu has no D3D11 backend, so such machines fall back to WARP (DX12
        // software) or GL
        wgpu::Backends::DX12 | wgpu::Backends::GL
    } else {
        wgpu::Backends::VULKAN | wgpu::Backends::GL
    }
}

pub struct WgpuDevice {
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    surface: Option<SurfaceState>,
    lost: Arc<AtomicBool>,
    max_tex: i32,
    vsync: bool,

    quad: wgpu::Buffer,
    linear: wgpu::Sampler,
    nearest: wgpu::Sampler,
    ubo_layout: wgpu::BindGroupLayout,
    tex_layout: wgpu::BindGroupLayout,
    pipe_layout: wgpu::PipelineLayout,
    blit_layout: wgpu::PipelineLayout,
    uber_module: wgpu::ShaderModule,
    quad_vert: wgpu::ShaderModule,
    blit_module: wgpu::ShaderModule,
    blits: Vec<(wgpu::TextureFormat, u64, wgpu::RenderPipeline)>,
    dummy: GpuTexture,

    inst: Arena,
    ubo: Arena,
    ubo_bind: wgpu::BindGroup,
    ubo_bind_gen: u64,
    last_ubo: Option<(u64, u64, usize)>,
    uploaded_ubo: Vec<u8>,
    uploaded_ubo_gen: u64,
    upload: Arena,

    encoder: Option<wgpu::CommandEncoder>,
    target: Option<GpuTexture>,
    tw: i32,
    th: i32,
    ops: Vec<Op>,
    open: bool,
    pending_clear: Option<[f32; 4]>,
    scissor: Option<[i32; 4]>,
}

impl WgpuDevice {
    /// Opens a device with no window, for offscreen rendering and tests.
    pub async fn headless(opts: DeviceOptions) -> Result<Self> {
        Self::open(None, opts).await
    }

    /// Opens a device presenting to `window` (a winit `Arc<Window>`, a canvas, or anything that
    /// implements raw-window-handle's traits).
    pub async fn with_window(window: impl Into<wgpu::SurfaceTarget<'static>>, opts: DeviceOptions) -> Result<Self> {
        Self::open(Some(window.into()), opts).await
    }

    /// Like [`Self::with_window`] from raw handles.
    ///
    /// # Safety
    /// The window and display handles must stay valid for the life of the device.
    #[cfg(not(target_arch = "wasm32"))]
    pub async unsafe fn with_raw_window(
        window: &(impl raw_window_handle::HasWindowHandle + raw_window_handle::HasDisplayHandle),
        opts: DeviceOptions,
    ) -> Result<Self> {
        let backends = opts.backends.unwrap_or_else(default_backends);
        let instance = new_instance(backends);
        let target = unsafe { wgpu::SurfaceTargetUnsafe::from_window(window) }.map_err(|e| Error(format!("wgpu: window handle: {e}")))?;
        let surface = unsafe { instance.create_surface_unsafe(target) }.map_err(|e| Error(format!("wgpu: surface: {e}")))?;
        Self::finish(instance, Some(surface), opts).await
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn headless_blocking(opts: DeviceOptions) -> Result<Self> {
        pollster::block_on(Self::headless(opts))
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn with_window_blocking(window: impl Into<wgpu::SurfaceTarget<'static>>, opts: DeviceOptions) -> Result<Self> {
        pollster::block_on(Self::with_window(window, opts))
    }

    /// Blocking version of [`Self::with_raw_window`].
    ///
    /// # Safety
    /// The window and display handles must stay valid for the life of the device.
    #[cfg(not(target_arch = "wasm32"))]
    pub unsafe fn with_raw_window_blocking(
        window: &(impl raw_window_handle::HasWindowHandle + raw_window_handle::HasDisplayHandle),
        opts: DeviceOptions,
    ) -> Result<Self> {
        pollster::block_on(unsafe { Self::with_raw_window(window, opts) })
    }

    async fn open(window: Option<wgpu::SurfaceTarget<'static>>, opts: DeviceOptions) -> Result<Self> {
        let backends = opts.backends.unwrap_or_else(default_backends);
        let instance = new_instance(backends);
        let surface = match window {
            Some(w) => Some(instance.create_surface(w).map_err(|e| Error(format!("wgpu: surface: {e}")))?),
            None => None,
        };
        Self::finish(instance, surface, opts).await
    }

    async fn finish(instance: wgpu::Instance, surface: Option<wgpu::Surface<'static>>, opts: DeviceOptions) -> Result<Self> {
        let mut req = wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::default(),
            force_fallback_adapter: opts.force_fallback,
            compatible_surface: surface.as_ref(),
            apply_limit_buckets: false,
        };
        let adapter = match instance.request_adapter(&req).await {
            Ok(a) => a,
            Err(_) if !opts.force_fallback => {
                // no hardware adapter: WARP on Windows, llvmpipe/SwiftShader elsewhere
                req.force_fallback_adapter = true;
                instance.request_adapter(&req).await.map_err(|e| Error(format!("wgpu: no adapter: {e}")))?
            }
            Err(e) => return Err(Error(format!("wgpu: no adapter: {e}"))),
        };
        let limits = if adapter.get_info().backend == wgpu::Backend::Gl {
            wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits())
        } else {
            wgpu::Limits::default().using_resolution(adapter.limits())
        };
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor { label: Some("caution"), required_limits: limits, ..Default::default() })
            .await
            .map_err(|e| Error(format!("wgpu: device: {e}")))?;
        let max_tex = device.limits().max_texture_dimension_2d.min(i32::MAX as u32) as i32;

        let lost = Arc::new(AtomicBool::new(false));
        {
            let lost = lost.clone();
            device.set_device_lost_callback(move |reason, msg| {
                if !lost.swap(true, Ordering::SeqCst) {
                    log::error!("caution: GPU device lost ({reason:?}: {msg}), drawing stopped");
                }
            });
        }
        {
            let lost = lost.clone();
            device.on_uncaptured_error(Arc::new(move |e: wgpu::Error| {
                if !lost.swap(true, Ordering::SeqCst) {
                    log::error!("caution: GPU error, drawing stopped: {e}");
                }
            }));
        }

        let unit: [f32; 8] = [0., 0., 1., 0., 0., 1., 1., 1.];
        let quad = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("caution unit quad"),
            size: 32,
            usage: wgpu::BufferUsages::VERTEX,
            mapped_at_creation: true,
        });
        quad.slice(..).get_mapped_range_mut().expect("mapped at creation").copy_from_slice(&f32s_to_bytes(&unit));
        quad.unmap();

        let sampler = |f: wgpu::FilterMode| {
            device.create_sampler(&wgpu::SamplerDescriptor {
                address_mode_u: wgpu::AddressMode::ClampToEdge,
                address_mode_v: wgpu::AddressMode::ClampToEdge,
                mag_filter: f,
                min_filter: f,
                ..Default::default()
            })
        };
        let linear = sampler(wgpu::FilterMode::Linear);
        let nearest = sampler(wgpu::FilterMode::Nearest);

        let ubo_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("caution ubo"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: wgpu::BufferSize::new(UBO_SLOT),
                },
                count: None,
            }],
        });
        let tex_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("caution tex"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let pipe_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("caution"),
            bind_group_layouts: &[Some(&ubo_layout), Some(&tex_layout)],
            immediate_size: 0,
        });
        let blit_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("caution blit"),
            bind_group_layouts: &[Some(&tex_layout)],
            immediate_size: 0,
        });
        let wgsl = |label: &'static str, src: &'static str| {
            device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some(label), source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(src)) })
        };
        let uber_module = wgsl("caution uber", shaders::UBER_WGSL);
        let quad_vert = wgsl("caution quad vert", shaders::QUAD_VERT_WGSL);
        let blit_module = wgsl("caution blit", shaders::BLIT_WGSL);

        let inst = Arena::new(&device, "caution instances", 1 << 20, wgpu::BufferUsages::VERTEX);
        let ubo = Arena::new(&device, "caution uniforms", 64 << 10, wgpu::BufferUsages::UNIFORM);
        let upload = Arena::new(&device, "caution uploads", 1 << 20, wgpu::BufferUsages::COPY_SRC);
        let ubo_bind = make_ubo_bind(&device, &ubo_layout, &ubo.buf);

        let surface = surface.map(|surface| {
            let caps = surface.get_capabilities(&adapter);
            // Go draws to a BGRA8Unorm drawable; prefer a unorm format so blending and the blit
            // write the same bytes, and decode in the blit when only sRGB is offered
            let format = caps
                .formats
                .iter()
                .copied()
                .find(|f| matches!(f, wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Rgba8Unorm))
                .or_else(|| caps.formats.first().copied())
                .unwrap_or(wgpu::TextureFormat::Bgra8Unorm);
            let alpha_mode = if caps.alpha_modes.contains(&wgpu::CompositeAlphaMode::Opaque) {
                wgpu::CompositeAlphaMode::Opaque
            } else {
                caps.alpha_modes.first().copied().unwrap_or(wgpu::CompositeAlphaMode::Auto)
            };
            SurfaceState {
                surface,
                config: wgpu::SurfaceConfiguration {
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                    format,
                    width: 1,
                    height: 1,
                    present_mode: if opts.vsync { wgpu::PresentMode::AutoVsync } else { wgpu::PresentMode::AutoNoVsync },
                    desired_maximum_frame_latency: 2,
                    alpha_mode,
                    view_formats: vec![],
                    ..surface_config_defaults()
                },
                configured: false,
                current: None,
            }
        });

        let dummy_tex = device.create_texture(&tex_desc(1, 1));
        let dummy_view = dummy_tex.create_view(&Default::default());
        let dummy_bind = make_tex_bind(&device, &tex_layout, &dummy_view, &linear);
        let dummy = GpuTexture(Arc::new(TexInner { id: NEXT_ID.fetch_add(1, Ordering::Relaxed), tex: dummy_tex, view: dummy_view, bind: dummy_bind, w: 1, h: 1 }));

        Ok(WgpuDevice {
            instance,
            adapter,
            device,
            queue,
            surface,
            lost,
            max_tex,
            vsync: opts.vsync,
            quad,
            linear,
            nearest,
            ubo_layout,
            tex_layout,
            pipe_layout,
            blit_layout,
            uber_module,
            quad_vert,
            blit_module,
            blits: Vec::new(),
            dummy,
            inst,
            ubo,
            ubo_bind,
            ubo_bind_gen: 0,
            last_ubo: None,
            uploaded_ubo: Vec::new(),
            uploaded_ubo_gen: u64::MAX,
            upload,
            encoder: None,
            target: None,
            tw: 0,
            th: 0,
            ops: Vec::new(),
            open: false,
            pending_clear: None,
            scissor: None,
        })
    }

    pub fn backend(&self) -> wgpu::Backend {
        self.adapter.get_info().backend
    }

    pub fn surface_format(&self) -> Option<wgpu::TextureFormat> {
        self.surface.as_ref().map(|s| s.config.format)
    }

    pub fn vsync(&self) -> bool {
        self.vsync
    }

    fn encoder(&mut self) -> &mut wgpu::CommandEncoder {
        self.encoder.get_or_insert_with(|| self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("caution frame") }))
    }

    fn blit_pipeline(&mut self, format: wgpu::TextureFormat) -> (u64, wgpu::RenderPipeline) {
        if let Some((_, id, p)) = self.blits.iter().find(|(f, _, _)| *f == format) {
            return (*id, p.clone());
        }
        let srgb = [("SRGB_TARGET", if format.remove_srgb_suffix() != format { 1.0 } else { 0.0 })];
        let p = self.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("caution blit"),
            layout: Some(&self.blit_layout),
            vertex: wgpu::VertexState { module: &self.blit_module, entry_point: Some("vs_main"), compilation_options: Default::default(), buffers: &[] },
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &self.blit_module,
                entry_point: Some("fs_main"),
                compilation_options: wgpu::PipelineCompilationOptions { constants: &srgb, ..Default::default() },
                targets: &[Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        self.blits.push((format, id, p.clone()));
        (id, p)
    }

    fn sync_ubo_bind(&mut self) {
        if self.ubo_bind_gen != self.ubo.generation {
            self.ubo_bind = make_ubo_bind(&self.device, &self.ubo_layout, &self.ubo.buf);
            self.ubo_bind_gen = self.ubo.generation;
        }
    }

    /// Acquires the window's next texture, (re)configuring the surface for `w`×`h`.
    fn acquire(&mut self) -> bool {
        let (w, h) = (self.tw.max(1) as u32, self.th.max(1) as u32);
        let Some(s) = self.surface.as_mut() else { return false };
        if s.current.is_some() && s.config.width == w && s.config.height == h {
            return true;
        }
        s.current = None;
        if !s.configured || s.config.width != w || s.config.height != h {
            s.config.width = w;
            s.config.height = h;
            s.surface.configure(&self.device, &s.config);
            s.configured = true;
        }
        for attempt in 0..2 {
            match s.surface.get_current_texture() {
                wgpu::CurrentSurfaceTexture::Success(t) | wgpu::CurrentSurfaceTexture::Suboptimal(t) => {
                    let view = t.texture.create_view(&Default::default());
                    s.current = Some((t, view));
                    return true;
                }
                wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                    if attempt == 0 {
                        s.surface.configure(&self.device, &s.config);
                    } else {
                        log::warn!("caution: window surface lost after reconfigure");
                        return false;
                    }
                }
                _ => return false,
            }
        }
        false
    }

    fn ensure_open(&mut self) -> bool {
        if self.open {
            return true;
        }
        if self.target.is_none() && !self.acquire() {
            return false;
        }
        self.open = true;
        self.apply_scissor();
        true
    }

    fn target_size(&self) -> (i32, i32) {
        match &self.target {
            Some(t) => (t.0.w, t.0.h),
            None => match self.surface.as_ref() {
                Some(s) => (s.config.width as i32, s.config.height as i32),
                None => (self.tw, self.th),
            },
        }
    }

    /// `mtl_scissor`: clamps to the target; `None` is the whole target.
    fn scissor_rect(&self, r: Option<[i32; 4]>) -> [u32; 4] {
        let (tw, th) = self.target_size();
        let [mut x, mut y, w, h] = r.unwrap_or([0, 0, tw, th]);
        let (mut x1, mut y1) = (x + w, y + h);
        x = x.clamp(0, tw);
        y = y.clamp(0, th);
        x1 = x1.clamp(x, tw);
        y1 = y1.clamp(y, th);
        [x as u32, y as u32, (x1 - x) as u32, (y1 - y) as u32]
    }

    fn apply_scissor(&mut self) {
        let r = self.scissor_rect(self.scissor);
        self.ops.push(Op::Scissor(r));
    }

    /// Ends the pass being recorded (Metal's `mtl_end`), encoding its ops.
    fn end_pass(&mut self) {
        if !self.open && self.pending_clear.is_none() {
            return;
        }
        if !self.open {
            // a clear with no draws still has to happen (flushPending)
            if !self.ensure_open() {
                self.pending_clear = None;
                return;
            }
        }
        self.open = false;
        let clear = self.pending_clear.take();
        let (tw, th) = self.target_size();
        let view = match &self.target {
            Some(t) => &t.0.view,
            None => match self.surface.as_ref().and_then(|s| s.current.as_ref()) {
                Some((_, v)) => v,
                None => {
                    self.ops.clear();
                    return;
                }
            },
        };
        let enc = self.encoder.get_or_insert_with(|| {
            self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("caution frame") })
        });
        {
            let load = match clear {
                Some([r, g, b, a]) => wgpu::LoadOp::Clear(wgpu::Color { r: r as f64, g: g as f64, b: b as f64, a: a as f64 }),
                None => wgpu::LoadOp::Load,
            };
            let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("caution pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load, store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            let full_scissor = [0u32, 0u32, tw.max(0) as u32, th.max(0) as u32];
            let mut cur_scissor = full_scissor;
            let mut want_scissor = full_scissor;
            let mut quad_bound = false;
            let mut cur_pipe_id = 0u64;
            let mut cur_ubo: Option<(u64, u32)> = None;
            let mut cur_tex_id = 0u64;
            for op in &self.ops {
                match op {
                    Op::Scissor(r) => {
                        want_scissor = *r;
                    }
                    Op::Draw { pipe_id, pipe, ubo_gen, ubo, ubo_off, tex_id, tex, inst, count } => {
                        if want_scissor != cur_scissor {
                            rp.set_scissor_rect(want_scissor[0], want_scissor[1], want_scissor[2], want_scissor[3]);
                            cur_scissor = want_scissor;
                        }
                        if !quad_bound {
                            rp.set_vertex_buffer(0, self.quad.slice(..));
                            quad_bound = true;
                        }
                        if *pipe_id != cur_pipe_id {
                            rp.set_pipeline(pipe);
                            cur_pipe_id = *pipe_id;
                        }
                        let ubo_key = (*ubo_gen, *ubo_off);
                        if cur_ubo != Some(ubo_key) {
                            rp.set_bind_group(0, ubo, &[*ubo_off]);
                            cur_ubo = Some(ubo_key);
                        }
                        if *tex_id != cur_tex_id {
                            rp.set_bind_group(1, tex, &[]);
                            cur_tex_id = *tex_id;
                        }
                        match inst {
                            Some((buf, off, len)) => {
                                rp.set_vertex_buffer(1, buf.slice(*off..*off + *len));
                                rp.draw(0..4, 0..*count);
                            }
                            None => rp.draw(0..4, 0..1),
                        }
                    }
                    Op::Blit { pipe_id, pipe, tex } => {
                        if want_scissor != cur_scissor {
                            rp.set_scissor_rect(want_scissor[0], want_scissor[1], want_scissor[2], want_scissor[3]);
                            cur_scissor = want_scissor;
                        }
                        if *pipe_id != cur_pipe_id {
                            rp.set_pipeline(pipe);
                            cur_pipe_id = *pipe_id;
                        }
                        rp.set_bind_group(0, tex, &[]);
                        cur_ubo = None;
                        cur_tex_id = 0;
                        rp.draw(0..4, 0..1);
                    }
                }
            }
        }
        self.ops.clear();
    }

    /// Writes the arenas and submits everything recorded so far.
    fn submit(&mut self) -> Option<wgpu::SubmissionIndex> {
        self.end_pass();
        let enc = self.encoder.take()?;
        self.inst.flush(&self.queue);
        if !self.ubo.cpu.is_empty() {
            let same = self.ubo.generation == self.uploaded_ubo_gen
                && self.uploaded_ubo.len() >= self.ubo.cpu.len()
                && self.uploaded_ubo[..self.ubo.cpu.len()] == self.ubo.cpu[..];
            if same {
                self.ubo.cpu.clear();
            } else {
                self.uploaded_ubo.clear();
                self.uploaded_ubo.extend_from_slice(&self.ubo.cpu);
                self.uploaded_ubo_gen = self.ubo.generation;
                self.ubo.flush(&self.queue);
            }
        }
        self.last_ubo = None;
        self.upload.flush(&self.queue);
        self.queue.submit(Some(enc.finish()))
    }

    fn new_tex(&mut self, w: i32, h: i32, f: Filter) -> GpuTexture {
        let tex = self.device.create_texture(&tex_desc(w as u32, h as u32));
        let view = tex.create_view(&Default::default());
        let smp = if f == Filter::Nearest { &self.nearest } else { &self.linear };
        let bind = make_tex_bind(&self.device, &self.tex_layout, &view, smp);
        GpuTexture(Arc::new(TexInner { id: NEXT_ID.fetch_add(1, Ordering::Relaxed), tex, view, bind, w, h }))
    }
}

fn surface_config_defaults() -> wgpu::SurfaceConfiguration {
    wgpu::SurfaceConfiguration {
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        format: wgpu::TextureFormat::Bgra8Unorm,
        width: 1,
        height: 1,
        present_mode: wgpu::PresentMode::AutoVsync,
        desired_maximum_frame_latency: 2,
        alpha_mode: wgpu::CompositeAlphaMode::Auto,
        view_formats: vec![],
        color_space: Default::default(),
    }
}

fn new_instance(backends: wgpu::Backends) -> wgpu::Instance {
    wgpu::Instance::new(wgpu::InstanceDescriptor { backends, ..wgpu::InstanceDescriptor::new_without_display_handle() })
}

fn tex_desc(w: u32, h: u32) -> wgpu::TextureDescriptor<'static> {
    wgpu::TextureDescriptor {
        label: Some("caution texture"),
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: TEX_FORMAT,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    }
}

fn make_ubo_bind(dev: &wgpu::Device, layout: &wgpu::BindGroupLayout, buf: &wgpu::Buffer) -> wgpu::BindGroup {
    dev.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("caution ubo"),
        layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: buf, offset: 0, size: wgpu::BufferSize::new(UBO_SLOT) }),
        }],
    })
}

fn make_tex_bind(dev: &wgpu::Device, layout: &wgpu::BindGroupLayout, view: &wgpu::TextureView, smp: &wgpu::Sampler) -> wgpu::BindGroup {
    dev.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("caution tex"),
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(view) },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(smp) },
        ],
    })
}

fn f32s_to_bytes(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

#[cfg(not(target_endian = "little"))]
fn put_f32s(dst: &mut [u8], v: &[f32]) {
    for (d, x) in dst.chunks_exact_mut(4).zip(v) {
        d.copy_from_slice(&x.to_le_bytes());
    }
}

#[cfg(target_endian = "little")]
#[inline]
fn f32s_as_le_bytes(v: &[f32]) -> &[u8] {
    // SAFETY: f32 has no uninit padding bytes, alignment 4 >= 1, and target is little-endian.
    unsafe { std::slice::from_raw_parts(v.as_ptr().cast::<u8>(), std::mem::size_of_val(v)) }
}

fn err_lost() -> Error {
    Error("wgpu: drawing stopped after a device error".into())
}

impl device::Device for WgpuDevice {
    type Texture = GpuTexture;
    type Pipeline = GpuPipeline;

    fn max_texture_size(&self) -> i32 {
        self.max_tex
    }

    fn new_texture(&mut self, w: i32, h: i32, f: Filter) -> Result<GpuTexture> {
        if self.lost() {
            return Err(err_lost());
        }
        if w <= 0 || h <= 0 || w > self.max_tex || h > self.max_tex {
            return Err(Error(format!("wgpu: allocating a {w}x{h} texture failed")));
        }
        Ok(self.new_tex(w, h, f))
    }

    fn write_texture(&mut self, t: &GpuTexture, y0: i32, rows: &[u8]) -> Result<()> {
        if self.lost() {
            return Err(err_lost());
        }
        let (w, h) = t.size();
        let stride = (w * 4) as usize;
        let n = rows.len() / stride;
        if n == 0 {
            return Ok(());
        }
        if y0 < 0 || y0 as usize + n > h as usize {
            panic!("wgpu: WriteTexture rows outside the texture");
        }
        self.end_pass();
        let padded = align_up(stride as u64, COPY_ALIGN);
        let off = if padded as usize == stride {
            self.upload.push_bytes(&self.device, &self.queue, &rows[..stride * n], padded * n as u64, COPY_ALIGN)
        } else {
            let off = self.upload.alloc(&self.device, &self.queue, padded * n as u64, COPY_ALIGN);
            for (i, row) in rows.chunks_exact(stride).take(n).enumerate() {
                let o = off as usize + i * padded as usize;
                self.upload.cpu[o..o + stride].copy_from_slice(row);
            }
            off
        };
        let buf = self.upload.buf.clone();
        self.encoder().copy_buffer_to_texture(
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout { offset: off, bytes_per_row: Some(padded as u32), rows_per_image: Some(n as u32) },
            },
            wgpu::TexelCopyTextureInfo { texture: &t.0.tex, mip_level: 0, origin: wgpu::Origin3d { x: 0, y: y0 as u32, z: 0 }, aspect: wgpu::TextureAspect::All },
            wgpu::Extent3d { width: w as u32, height: n as u32, depth_or_array_layers: 1 },
        );
        Ok(())
    }

    fn delete_texture(&mut self, _: GpuTexture) {
        // dropping the handle frees it once no recorded command uses it
    }

    fn new_pipeline(&mut self, spec: PipelineSpec<'_>) -> Result<GpuPipeline> {
        if self.lost() {
            return Err(err_lost());
        }
        let blend = wgpu::BlendState {
            color: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha, operation: wgpu::BlendOperation::Add },
            alpha: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha, operation: wgpu::BlendOperation::Add },
        };
        let targets = [Some(wgpu::ColorTargetState { format: TEX_FORMAT, blend: Some(blend), write_mask: wgpu::ColorWrites::ALL })];
        let unit_attr = [wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x2, offset: 0, shader_location: 0 }];
        let unit = wgpu::VertexBufferLayout { array_stride: 8, step_mode: wgpu::VertexStepMode::Vertex, attributes: &unit_attr };
        let inst_attr: [wgpu::VertexAttribute; 7] =
            std::array::from_fn(|i| wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32x4, offset: i as u64 * 16, shader_location: 1 + i as u32 });
        let inst = wgpu::VertexBufferLayout { array_stride: (INSTANCE_FLOATS * 4) as u64, step_mode: wgpu::VertexStepMode::Instance, attributes: &inst_attr };
        let primitive = wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() };

        #[cfg(not(target_arch = "wasm32"))]
        let scope = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let (pipe, layout, instanced) = match spec {
            PipelineSpec::Uber => {
                let pipe = self.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("caution uber"),
                    layout: Some(&self.pipe_layout),
                    vertex: wgpu::VertexState { module: &self.uber_module, entry_point: Some("vs_main"), compilation_options: Default::default(), buffers: &[Some(unit), Some(inst)] },
                    primitive,
                    depth_stencil: None,
                    multisample: Default::default(),
                    fragment: Some(wgpu::FragmentState { module: &self.uber_module, entry_point: Some("fs_main"), compilation_options: Default::default(), targets: &targets }),
                    multiview_mask: None,
                    cache: None,
                });
                (pipe, UniformLayout::uber(), true)
            }
            PipelineSpec::User { frag, names, with_content } => {
                let m = shaders::compile_user_frag(frag, names, with_content)?;
                let fmod = self.device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("caution user frag"), source: wgpu::ShaderSource::Naga(Cow::Owned(m.module)) });
                let pipe = self.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("caution user"),
                    layout: Some(&self.pipe_layout),
                    vertex: wgpu::VertexState { module: &self.quad_vert, entry_point: Some("vs_main"), compilation_options: Default::default(), buffers: &[Some(unit)] },
                    primitive,
                    depth_stencil: None,
                    multisample: Default::default(),
                    fragment: Some(wgpu::FragmentState { module: &fmod, entry_point: Some("main"), compilation_options: Default::default(), targets: &targets }),
                    multiview_mask: None,
                    cache: None,
                });
                (pipe, m.layout, false)
            }
        };
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(e) = pollster::block_on(scope.pop()) {
            return Err(Error(format!("wgpu pipeline: {e}")));
        }
        if layout.size as u64 > UBO_SLOT {
            return Err(Error(format!("wgpu pipeline: {} bytes of uniforms is over the {UBO_SLOT} byte limit", layout.size)));
        }
        let ubo = vec![0; layout.size];
        Ok(GpuPipeline { id: NEXT_ID.fetch_add(1, Ordering::Relaxed), pipe, layout: Arc::new(layout), ubo, instanced })
    }

    fn delete_pipeline(&mut self, _: GpuPipeline) {}

    fn set_target(&mut self, t: Option<&GpuTexture>, dev_w: i32, dev_h: i32) {
        if self.lost() {
            return;
        }
        let same = match (&self.target, t) {
            (Some(cur), Some(next)) => cur == next,
            (None, None) => self.tw == dev_w && self.th == dev_h,
            _ => false,
        };
        if same {
            return;
        }
        self.end_pass();
        self.target = t.cloned();
        (self.tw, self.th) = match t {
            Some(t) => t.size(),
            None => (dev_w, dev_h),
        };
    }

    fn clear(&mut self, r: f32, g: f32, b: f32, a: f32) {
        if self.lost() {
            return;
        }
        if self.open {
            // drop the clear into a fresh pass, as Metal ends its encoder
            self.end_pass();
        }
        self.ops.clear();
        self.pending_clear = Some([r, g, b, a]);
    }

    fn set_scissor(&mut self, r: Option<[i32; 4]>) {
        if self.lost() {
            return;
        }
        if self.scissor == r {
            return;
        }
        self.scissor = r;
        if self.open {
            self.apply_scissor();
        }
    }

    fn draw(&mut self, p: &GpuPipeline, tex: Option<&GpuTexture>, inst: &[f32], count: usize) {
        if self.lost() {
            return;
        }
        let inst_floats = if p.instanced {
            let n = (count * INSTANCE_FLOATS).min(inst.len());
            if n == 0 {
                return;
            }
            n
        } else {
            0
        };
        if !self.ensure_open() {
            return;
        }
        let ubo_off = match self.last_ubo {
            Some((gen, off, len))
                if gen == self.ubo.generation
                    && len == p.ubo.len()
                    && (off as usize + len) <= self.ubo.cpu.len()
                    && self.ubo.cpu[off as usize..off as usize + len] == p.ubo[..] =>
            {
                off
            }
            _ => {
                let off = self.ubo.push_bytes(&self.device, &self.queue, &p.ubo, UBO_SLOT, UBO_SLOT);
                self.last_ubo = Some((self.ubo.generation, off, p.ubo.len()));
                off
            }
        };
        self.sync_ubo_bind();
        let inst = if p.instanced {
            let bytes = (inst_floats * 4) as u64;
            #[cfg(target_endian = "little")]
            let off = self.inst.push_bytes(&self.device, &self.queue, f32s_as_le_bytes(&inst[..inst_floats]), bytes, 16);
            #[cfg(not(target_endian = "little"))]
            let off = {
                let off = self.inst.alloc(&self.device, &self.queue, bytes, 16);
                put_f32s(&mut self.inst.cpu[off as usize..(off + bytes) as usize], &inst[..inst_floats]);
                off
            };
            Some((self.inst.buf.clone(), off, bytes))
        } else {
            None
        };
        let tex_inner = &tex.unwrap_or(&self.dummy).0;
        self.ops.push(Op::Draw {
            pipe_id: p.id,
            pipe: p.pipe.clone(),
            ubo_gen: self.ubo_bind_gen,
            ubo: self.ubo_bind.clone(),
            ubo_off: ubo_off as u32,
            tex_id: tex_inner.id,
            tex: tex_inner.bind.clone(),
            inst,
            count: count as u32,
        });
    }

    fn copy(&mut self, src: &GpuTexture) {
        if self.lost() {
            return;
        }
        // Fast path: direct hardware texture copy for same-size offscreen RGBA8Unorm targets.
        // Overwrites the entire target with no blending and ignores the scissor.
        if let Some(dst) = self.target.as_ref() {
            if dst.size() == src.size() && dst != src {
                self.open = false;
                self.pending_clear = None;
                self.ops.clear();
                let (w, h) = src.size();
                let enc = self.encoder.get_or_insert_with(|| {
                    self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("caution frame") })
                });
                enc.copy_texture_to_texture(
                    wgpu::TexelCopyTextureInfo { texture: &src.0.tex, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                    wgpu::TexelCopyTextureInfo { texture: &dst.0.tex, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                    wgpu::Extent3d { width: w as u32, height: h as u32, depth_or_array_layers: 1 },
                );
                return;
            }
        }
        // Fullscreen blit overwrites the entire target with blend=None; discard any prior
        // unencoded ops and avoid LoadOp::Load on TBDR GPUs (e.g. Metal swapchain).
        if self.target.as_ref() != Some(src) {
            self.ops.clear();
            self.pending_clear = Some([0.0, 0.0, 0.0, 0.0]);
        }
        if !self.ensure_open() {
            return;
        }
        let format = match &self.target {
            Some(_) => TEX_FORMAT,
            None => self.surface.as_ref().map(|s| s.config.format).unwrap_or(TEX_FORMAT),
        };
        let (pipe_id, pipe) = self.blit_pipeline(format);
        if self.scissor.is_some() {
            let full = self.scissor_rect(None);
            self.ops.push(Op::Scissor(full));
        }
        self.ops.push(Op::Blit { pipe_id, pipe, tex: src.0.bind.clone() });
        if self.scissor.is_some() {
            self.apply_scissor();
        }
    }

    fn flip_y(&self, _: bool) -> f32 {
        -1.0
    }

    fn read_pixels(&mut self, t: &GpuTexture) -> Result<Vec<u8>> {
        if self.lost() {
            return Err(err_lost());
        }
        let (w, h) = t.size();
        let stride = w as u64 * 4;
        let padded = stride.div_ceil(COPY_ALIGN) * COPY_ALIGN;
        let buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("caution readback"),
            size: padded * h as u64,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.end_pass();
        self.encoder().copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture: &t.0.tex, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo { buffer: &buf, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(padded as u32), rows_per_image: Some(h as u32) } },
            wgpu::Extent3d { width: w as u32, height: h as u32, depth_or_array_layers: 1 },
        );
        let idx = self.submit();
        let (tx, rx) = std::sync::mpsc::channel();
        buf.slice(..).map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        #[cfg(not(target_arch = "wasm32"))]
        self.device
            .poll(wgpu::PollType::Wait { submission_index: idx, timeout: None })
            .map_err(|e| Error(format!("wgpu: readback: {e}")))?;
        #[cfg(target_arch = "wasm32")]
        let _ = idx;
        match rx.try_recv() {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return Err(Error(format!("wgpu: readback: {e}"))),
            Err(_) => return Err("wgpu: readback did not complete".into()),
        }
        let data = buf.slice(..).get_mapped_range().map_err(|e| Error(format!("wgpu: readback: {e:?}")))?;
        let mut out = Vec::with_capacity((stride * h as u64) as usize);
        for row in data.chunks_exact(padded as usize) {
            out.extend_from_slice(&row[..stride as usize]);
        }
        drop(data);
        buf.unmap();
        Ok(out)
    }

    fn present(&mut self) -> bool {
        if self.lost() {
            return false;
        }
        self.submit();
        match self.surface.as_mut().and_then(|s| s.current.take()) {
            Some((t, view)) => {
                drop(view);
                self.queue.present(t);
                true
            }
            None => false,
        }
    }

    fn lost(&self) -> bool {
        self.lost.load(Ordering::Relaxed)
    }
}
