# caution-gpu needs

All the original requests have landed: caution-gfx (`Cmd`, `DisplayList`, `plan_damage`,
`diff_damage`, `painted_bounds`, `Clock`), caution-wire (`U_RATE`, `U_RATE_EASE`, `data_uri`)
and caution-text (`Atlas::try_get` / `NeedsReset` / `reset`, `Shaper::shape -> Arc<Run>`).

Open items (none blocking):

- caution-web: the Go js build decodes `<img>` through the browser (decode_js.go, unpremultiplied
  canvas pixels premultiplied on the way in). caution-gpu decodes inline with the `image` crate on
  wasm32 because there are no threads. If the web worker wants browser decoding, push results
  through `ImageStore::push_decoded(DecodedImage { src, pix /* premultiplied RGBA8 */, w, h, err })`.

# For integrators (caution-client, caution-demo, caution-web)

```rust
use caution_gpu::{DeviceOptions, Frame, Renderer, WgpuDevice, Offscreen};

// window: anything Into<wgpu::SurfaceTarget<'static>>, e.g. a winit Arc<Window>
let dev = WgpuDevice::with_window_blocking(window.clone(), DeviceOptions::default())?;
// or: unsafe { WgpuDevice::with_raw_window(&window, opts).await } from raw-window-handle
let mut r = Renderer::with_fonts(dev, registry.clone()).map_err(|(e, _)| e)?;
r.images.fetch = Some(Arc::new(|src| fetch(src)));      // non-data: URLs
r.images.on_load = Some(Arc::new(move || wake()));       // decode finished, schedule a frame

// each frame (Go frameloop.go)
let fr = Frame { view_w, view_h, dev_w, dev_h, target: None, time, skip_unpainted: true };
let res = r.render(&display_list_arc, bg, &fr);          // FrameResult {painted, rects, full, oversized, stopped, empty}
if res.painted { r.present(); }                          // Go: presenter.frame -> dev.Present()
// animation-only ticks: r.render_partial(bg, &fr) then present
// pacing: r.animation_is_invisible(), r.animation_every()
// stats: r.frames (full/damage/partial counts), r.stats (draw calls, instances, rects per frame)
// device loss: r.lost(); r.restore() (wgpu devices can't be restored in place: reopen instead)
```

Resizing needs no call: the surface reconfigures to `dev_w`×`dev_h` on the next frame.

Headless: `Offscreen::new()?.render(&dl, bg, w, h, dpr, time) -> RgbaImage` (`.save_png`,
`render_png` = Go `RenderPNG`).

Backends: Metal on macOS, DX12 on Windows with an automatic fallback adapter (WARP) when no
hardware adapter exists, Vulkan then GL on Linux, WebGL2 on wasm32. Gap: Go's D3D11 backend ran
on DX11-only hardware without DX12 drivers; wgpu has no D3D11 backend, so those machines get
WARP or GL.
