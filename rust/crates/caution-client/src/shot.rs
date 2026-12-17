//! Port of screenshot capture & input replay from `terminal/run.go`, `terminal/frameloop.go`,
//! and `terminal/shot_test.go`.

use crate::{
    audio,
    cookies::CookieJar,
    frameloop::DisplayListPool,
    session::{build_ui_session, install_wake, invalidate_table_views, WakeSlot},
    Error, Options,
};
use caution_gfx::{Color, DisplayList};
use caution_gpu::{Device, Filter, Frame, FrameResult, Offscreen, Renderer};
use caution_proto::{
    transport::{Transport as ProtoTransport, WakeFn},
    FetchFn, UiSession,
};
use caution_ui::{theme, Key, Ui, T};
use std::{
    fs::File,
    io::BufWriter,
    path::{Path, PathBuf},
    sync::{
        atomic::AtomicU32,
        Arc, Condvar, Mutex,
    },
    time::{Duration, Instant},
};

pub const SHOT_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Debug, PartialEq)]
pub enum ShotAction {
    Click { x: f32, y: f32 },
    Move { x: f32, y: f32 },
    RightClick { x: f32, y: f32 },
    Drag { x1: f32, y1: f32, x2: f32, y2: f32 },
    RightDrag { x1: f32, y1: f32, x2: f32, y2: f32 },
    Wheel { x: f32, y: f32, dx: f32, dy: f32 },
    Menu { id: i32 },
    Aux { button: i32 },
    Type { text: String },
    Key { spec: String },
}

#[derive(Clone, Debug, PartialEq)]
pub struct ShotInput {
    pub at_ms: f64,
    pub action: ShotAction,
}

/// Parses semicolon-separated screenshot replay commands matching Go's `parseShotInputs`.
///
/// Supported forms:
/// - `x,y@ms`
/// - `move:x,y@ms`
/// - `rclick:x,y@ms`
/// - `drag:x1,y1,x2,y2@ms`
/// - `rdrag:x1,y1,x2,y2@ms`
/// - `wheel:x,y,dx,dy@ms`
/// - `menu:id@ms`
/// - `aux:4@ms` or `aux:5@ms`
/// - `type:text@ms`
/// - `key:chord@ms`
pub fn parse_shot_inputs(s: &str) -> Result<Vec<ShotInput>, String> {
    let mut out = Vec::new();
    for raw in s.split(';') {
        let part = raw.trim();
        if part.is_empty() {
            continue;
        }
        let Some(at) = part.rfind('@') else {
            return Err(format!("bad clicks entry {part:?} (missing @ms)"));
        };
        let at_ms: f64 = part[at + 1..]
            .trim()
            .parse()
            .map_err(|_| format!("bad clicks entry {part:?} (bad ms)"))?;
        let body = &part[..at];
        let action = if let Some(rest) = body.strip_prefix("menu:") {
            let id: i32 = rest
                .trim()
                .parse()
                .map_err(|_| format!("bad clicks entry {part:?} (want menu:id@ms)"))?;
            ShotAction::Menu { id }
        } else if let Some(rest) = body.strip_prefix("aux:") {
            let button: i32 = rest
                .trim()
                .parse()
                .map_err(|_| format!("bad clicks entry {part:?} (want aux:4@ms or aux:5@ms)"))?;
            if !(4..=5).contains(&button) {
                return Err(format!(
                    "bad clicks entry {part:?} (want aux:4@ms or aux:5@ms)"
                ));
            }
            ShotAction::Aux { button }
        } else if let Some(rest) = body.strip_prefix("type:") {
            ShotAction::Type {
                text: rest.to_string(),
            }
        } else if let Some(rest) = body.strip_prefix("key:") {
            ShotAction::Key {
                spec: rest.to_string(),
            }
        } else if let Some(rest) = body.strip_prefix("move:") {
            let (x, y) = parse_f32_pair(rest, part, "move:x,y@ms")?;
            ShotAction::Move { x, y }
        } else if let Some(rest) = body.strip_prefix("rclick:") {
            let (x, y) = parse_f32_pair(rest, part, "rclick:x,y@ms")?;
            ShotAction::RightClick { x, y }
        } else if let Some(rest) = body.strip_prefix("drag:") {
            let (x1, y1, x2, y2) = parse_f32_quad(rest, part, "drag:x1,y1,x2,y2@ms")?;
            ShotAction::Drag { x1, y1, x2, y2 }
        } else if let Some(rest) = body.strip_prefix("rdrag:") {
            let (x1, y1, x2, y2) = parse_f32_quad(rest, part, "rdrag:x1,y1,x2,y2@ms")?;
            ShotAction::RightDrag { x1, y1, x2, y2 }
        } else if let Some(rest) = body.strip_prefix("wheel:") {
            let (x, y, dx, dy) = parse_f32_quad(rest, part, "wheel:x,y,dx,dy@ms")?;
            ShotAction::Wheel { x, y, dx, dy }
        } else {
            let (x, y) = parse_f32_pair(body, part, "x,y@ms")?;
            ShotAction::Click { x, y }
        };
        out.push(ShotInput { at_ms, action });
    }
    Ok(out)
}

fn parse_f32_pair(s: &str, part: &str, want: &str) -> Result<(f32, f32), String> {
    let mut it = s.split(',');
    let a = it.next().and_then(|v| v.trim().parse::<f32>().ok());
    let b = it.next().and_then(|v| v.trim().parse::<f32>().ok());
    if let (Some(a), Some(b), None) = (a, b, it.next()) {
        Ok((a, b))
    } else {
        Err(format!("bad clicks entry {part:?} (want {want})"))
    }
}

fn parse_f32_quad(s: &str, part: &str, want: &str) -> Result<(f32, f32, f32, f32), String> {
    let mut it = s.split(',');
    let a = it.next().and_then(|v| v.trim().parse::<f32>().ok());
    let b = it.next().and_then(|v| v.trim().parse::<f32>().ok());
    let c = it.next().and_then(|v| v.trim().parse::<f32>().ok());
    let d = it.next().and_then(|v| v.trim().parse::<f32>().ok());
    if let (Some(a), Some(b), Some(c), Some(d), None) = (a, b, c, d, it.next()) {
        Ok((a, b, c, d))
    } else {
        Err(format!("bad clicks entry {part:?} (want {want})"))
    }
}

/// Parses a key chord spec like `"cmd+shift+enter"` into `caution_ui::Key`, matching Go's
/// `parseKeyChord` (`run.go:160-189`).
pub fn parse_key_chord(spec: &str) -> Key {
    let lower = spec.to_ascii_lowercase();
    let parts: Vec<&str> = lower.split('+').collect();
    let mut k = Key::default();
    if parts.is_empty() {
        return k;
    }
    for &p in &parts[..parts.len() - 1] {
        match p {
            "cmd" | "meta" | "super" | "command" => k.meta = true,
            "ctrl" | "control" => k.ctrl = true,
            "shift" => k.shift = true,
            "opt" | "option" | "alt" => k.alt = true,
            _ => {}
        }
    }
    let name = parts[parts.len() - 1];
    k.name = match name {
        "enter" | "return" => "Enter",
        "backspace" => "Backspace",
        "delete" => "Delete",
        "left" => "Left",
        "right" => "Right",
        "up" => "Up",
        "down" => "Down",
        "home" => "Home",
        "end" => "End",
        "escape" | "esc" => "Escape",
        "pageup" => "PageUp",
        "pagedown" => "PageDown",
        "tab" => "Tab",
        "space" => " ",
        other => other,
    }
    .to_string();
    k
}

/// Replays one parsed screenshot command against `ui`, matching Go's `frameLoop.replay`.
pub fn replay_input(ui: &mut Ui, input: &ShotInput, mut native_menu_perform: impl FnMut(i32) -> bool) {
    match &input.action {
        ShotAction::Menu { id } => {
            let ok = native_menu_perform(*id)
                || ui
                    .menubar
                    .and_then(|mb| ui.with_widget(mb, |w, cx| w.menu_perform(cx, mb, *id)))
                    .unwrap_or(false);
            if !ok {
                eprintln!("menu probe: no item with id {id}");
            }
        }
        ShotAction::Aux { button } => ui.aux_down(*button),
        ShotAction::Type { text } => {
            for ch in text.chars() {
                ui.char_input(ch);
            }
        }
        ShotAction::Key { spec } => {
            if spec.eq_ignore_ascii_case("alt") {
                ui.toggle_menubar();
            } else {
                ui.key_down(&parse_key_chord(spec));
            }
        }
        ShotAction::Move { x, y } => ui.pointer_move(*x, *y),
        ShotAction::RightClick { x, y } => {
            ui.pointer_move(*x, *y);
            ui.context_click(*x, *y);
        }
        ShotAction::Drag { x1, y1, x2, y2 } => {
            ui.pointer_move(*x1, *y1);
            ui.pointer_down(*x1, *y1);
            ui.pointer_move((*x1 + *x2) / 2.0, (*y1 + *y2) / 2.0);
            ui.pointer_move(*x2, *y2);
            ui.pointer_up(*x2, *y2);
        }
        ShotAction::RightDrag { x1, y1, x2, y2 } => {
            ui.pointer_move(*x1, *y1);
            if !ui.right_down(*x1, *y1) {
                ui.context_click(*x1, *y1);
            }
            ui.pointer_move((*x1 + *x2) / 2.0, (*y1 + *y2) / 2.0);
            ui.pointer_move(*x2, *y2);
            ui.right_up(*x2, *y2);
        }
        ShotAction::Wheel { x, y, dx, dy } => ui.wheel(*x, *y, *dx, *dy),
        ShotAction::Click { x, y } => {
            ui.pointer_move(*x, *y);
            ui.pointer_down(*x, *y);
            ui.pointer_up(*x, *y);
        }
    }
}

/// Formats the output path for multi-frame captures (`foo.png` -> `foo-00.png` when `frames > 1`).
pub fn frame_path(base: &Path, frame_index: usize, frames: usize) -> PathBuf {
    if frames <= 1 {
        return base.to_path_buf();
    }
    let ext = base.extension().and_then(|e| e.to_str()).unwrap_or("");
    let stem = base
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("shot");
    let file_name = if ext.is_empty() {
        format!("{stem}-{frame_index:02}")
    } else {
        format!("{stem}-{frame_index:02}.{ext}")
    };
    match base.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(file_name),
        _ => PathBuf::from(file_name),
    }
}

pub fn shot_failed(res: FrameResult) -> Result<(), crate::Error> {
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

/// Allocates a 2x offscreen screenshot target, validating against the device's `max_texture_size`
/// before making any allocation call (matching `run.go:shotTarget`).
pub fn shot_target<D: Device>(dev: &mut D, w: i32, h: i32) -> Result<(D::Texture, i32, i32), crate::Error> {
    let max = dev.max_texture_size();
    let Some(tw) = w.checked_mul(2) else {
        return Err(format!("shot: {w}x{h} at 2x is outside the GPU's {max} px texture limit").into());
    };
    let Some(th) = h.checked_mul(2) else {
        return Err(format!("shot: {w}x{h} at 2x is outside the GPU's {max} px texture limit").into());
    };
    if w <= 0 || h <= 0 || tw > max || th > max {
        return Err(format!("shot: {w}x{h} at 2x is outside the GPU's {max} px texture limit").into());
    }
    let tex = dev.new_texture(tw, th, Filter::Nearest)?;
    Ok((tex, tw, th))
}

/// Reads pixels from `tex`, forces opaque alpha (`0xff`), and writes a PNG to `path`.
/// Never creates `path` if `read_pixels` fails (matching `TestShotLostDevice`).
pub fn capture_png<D: Device>(
    dev: &mut D,
    tex: &D::Texture,
    w: i32,
    h: i32,
    path: &Path,
) -> Result<(), crate::Error> {
    let mut pix = dev.read_pixels(tex)?;
    let expected = (w as usize) * (h as usize) * 4;
    if pix.len() < expected {
        return Err("shot: short pixel readback".into());
    }
    pix.truncate(expected);
    for a in pix.iter_mut().skip(3).step_by(4) {
        *a = 0xff;
    }
    let file = File::create(path)?;
    let writer = BufWriter::new(file);
    let encoder = image::codecs::png::PngEncoder::new(writer);
    image::ImageEncoder::write_image(
        encoder,
        &pix,
        w as u32,
        h as u32,
        image::ExtendedColorType::Rgba8,
    )?;
    Ok(())
}

/// Allocates a 2x target on `r.device_mut()`, runs `draw`, captures PNG if `draw` succeeded,
/// and ALWAYS deletes the temporary texture (matching `run.go:withShot`).
pub fn with_shot<D: Device>(
    dev: &mut D,
    w: i32,
    h: i32,
    path: &Path,
    draw: impl FnOnce(&mut D, &D::Texture) -> Result<(), crate::Error>,
) -> Result<(), crate::Error> {
    let (tex, tw, th) = shot_target(dev, w, h)?;
    let res = draw(dev, &tex).and_then(|()| capture_png(dev, &tex, tw, th, path));
    dev.delete_texture(tex);
    res
}

/// Renders a single `DisplayList` at 2x scale and saves it as a PNG (matching `run.go:RenderPNG`).
pub fn render_png<D: Device>(
    r: &mut Renderer<D>,
    dl: &Arc<DisplayList>,
    bg: Color,
    w: i32,
    h: i32,
    path: &Path,
) -> Result<(), crate::Error> {
    let (tex, tw, th) = shot_target(r.device_mut(), w, h)?;
    let fr = Frame {
        view_w: w as f32,
        view_h: h as f32,
        dev_w: tw,
        dev_h: th,
        target: Some(tex.clone()),
        time: 1.0,
        skip_unpainted: false,
    };
    let res = shot_failed(r.render(dl, bg, &fr))
        .and_then(|()| capture_png(r.device_mut(), &tex, tw, th, path));
    r.device_mut().delete_texture(tex);
    res
}

/// Runs headless 2× offscreen screenshot mode on a real headless `wgpu` device (no winit window),
/// matching Go's `terminal/run.go` + `frameloop.go:shot`.
pub fn run_shot_transport(
    connection: Box<dyn ProtoTransport>,
    wake_slot: Option<WakeSlot>,
    opts: Options,
    fetch: Option<FetchFn>,
) -> Result<(), Error> {
    let offscreen = Offscreen::new().map_err(|e| -> Error { Box::new(e) })?;
    run_shot_on_offscreen(offscreen, connection, wake_slot, opts, fetch)
}

/// Flushes UI widget callback events (e.g. `visible-range`, `grid-size`, `height` emitted during
/// `build_frame`) and returns `true` if any bound widget event was dispatched to `Session`.
fn flush_ui_events(ui_session: &mut UiSession, now: Instant) -> bool {
    let events = ui_session.inflater.builder.take_events();
    let mut sent = false;
    for ev in events {
        if let Some(ui_ev) = ui_session.inflater.event(ev.id, &ev.event, &ev.args) {
            let _ = ui_session.session.ui_event(ui_ev, now);
            sent = true;
        }
    }
    ui_session.flush_events(now);
    sent
}

/// Device-generic headless screenshot runner (works with real [`Offscreen<WgpuDevice>`] and
/// [`Offscreen<caution_gpu::gputest::Device>`]).
pub fn run_shot_on_offscreen<D: Device>(
    mut offscreen: Offscreen<D>,
    connection: Box<dyn ProtoTransport>,
    wake_slot: Option<WakeSlot>,
    mut opts: Options,
    fetch: Option<FetchFn>,
) -> Result<(), Error> {
    if opts.shot.is_empty() {
        return Err("shot: Options.shot path must not be empty".into());
    }
    if opts.w == 0 {
        opts.w = 1180;
    }
    if opts.h == 0 {
        opts.h = 780;
    }
    if opts.title.is_empty() {
        opts.title = "caution".into();
    }
    if opts.settle_ms == 0.0 {
        opts.settle_ms = 1500.0;
    }
    let fetch = fetch.or_else(|| opts.fetch.clone());
    let mut inputs = parse_shot_inputs(&opts.clicks).map_err(|e| -> Error { e.into() })?;
    let frames = opts.frames.max(1);
    let planned_ms = opts.settle_ms + ((frames - 1) as f64) * opts.frame_ms;
    let deadline = Instant::now() + Duration::from_secs_f64((planned_ms / 1000.0).max(0.0)) + SHOT_TIMEOUT;

    let wake_pair = Arc::new((Mutex::new(0u64), Condvar::new()));
    let wake_fn: WakeFn = {
        let pair = wake_pair.clone();
        Arc::new(move || {
            let (lock, cvar) = &*pair;
            let mut seq = lock.lock().unwrap();
            *seq = seq.wrapping_add(1);
            cvar.notify_all();
        })
    };
    if let Some(slot) = &wake_slot {
        install_wake(slot, wake_fn.clone());
    }

    let dpr = Arc::new(AtomicU32::new(2.0f32.to_bits()));
    offscreen.renderer.images.fetch = fetch.clone();
    offscreen.renderer.images.on_load = Some(wake_fn.clone());
    let sounds = audio::Store::with_sink_opener(None, Arc::new(|| Err("shot: silent".into())));
    let cookies = Arc::new(CookieJar::at(None));
    let (mut ui_session, queues) = build_ui_session(
        &opts,
        offscreen.renderer.fonts.clone(),
        dpr,
        Some(wake_fn),
        fetch,
        sounds,
        cookies,
        Some((opts.w as i32, opts.h as i32)),
        2.0,
    );
    ui_session.attach(connection);

    let mut pool = DisplayListPool::new();
    let start = Instant::now();
    let w = opts.w as f32;
    let h = opts.h as f32;

    let drain_queues = |sess: &mut UiSession, off: &mut Offscreen<D>| {
        for (id, ev, val) in queues.events.borrow_mut().drain(..) {
            let _ = sess.session_mut().event(id, &ev, val);
        }
        for src in queues.preload_images.borrow_mut().drain(..) {
            off.renderer.preload_image(&src);
        }
    };

    for i in 0..frames {
        let at_secs = (opts.settle_ms + (i as f64) * opts.frame_ms) / 1000.0;
        let mut cursor_idx = 0usize;
        let mut awaiting_reply = false;
        let mut last_flush_seq = 0u64;
        while start.elapsed().as_secs_f64() < at_secs
            || !ui_session.mounted()
            || ui_session.fonts_loading() > 0
        {
            if Instant::now() > deadline {
                return Err(format!(
                    "shot: timed out waiting for mount/settle ({})",
                    opts.shot
                )
                .into());
            }
            let seq_before_pump = *wake_pair.0.lock().unwrap();
            let now = Instant::now();
            let last_seq_before = ui_session.session().last_seq;
            let _ = ui_session.pump(now);
            if ui_session.session().last_seq != last_seq_before {
                awaiting_reply = false;
                invalidate_table_views(&mut ui_session);
            }
            drain_queues(&mut ui_session, &mut offscreen);

            if offscreen.renderer.upload_images() {
                ui_session.ui_mut().invalidate_all();
            }

            let mut wait_from = seq_before_pump;
            if ui_session.mounted() && ui_session.fonts_loading() == 0 {
                let built = ui_session.build_frame(w, h);
                let dl = pool.copy_from(built);
                let seq_before_flush = *wake_pair.0.lock().unwrap();
                if flush_ui_events(&mut ui_session, Instant::now()) {
                    awaiting_reply = true;
                    last_flush_seq = seq_before_flush;
                    wait_from = seq_before_flush;
                }
                drain_queues(&mut ui_session, &mut offscreen);
                let bg = theme::color(T::Bg);
                let t = start.elapsed().as_secs_f32();
                offscreen
                    .render(&dl, bg, w, h, 2.0, t)
                    .map_err(|e| -> Error { Box::new(e) })?;

                // Replay scheduled inputs only once the tree is mounted and laid out.
                let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
                while cursor_idx < inputs.len() && elapsed_ms >= inputs[cursor_idx].at_ms {
                    replay_input(ui_session.ui_mut(), &inputs[cursor_idx], |_| false);
                    let seq_before_input = *wake_pair.0.lock().unwrap();
                    if flush_ui_events(&mut ui_session, Instant::now()) {
                        awaiting_reply = true;
                        last_flush_seq = seq_before_input;
                        wait_from = seq_before_input;
                    }
                    drain_queues(&mut ui_session, &mut offscreen);
                    cursor_idx += 1;
                }
                if cursor_idx > 0 {
                    inputs.drain(..cursor_idx);
                    cursor_idx = 0;
                }
            }

            let wait_for = Duration::from_millis(20);
            let (lock, cvar) = &*wake_pair;
            let guard = lock.lock().unwrap();
            if *guard == wait_from {
                let _ = cvar.wait_timeout(guard, wait_for).unwrap();
            }
        }

        // Final settle pass: pump inbound server replies (e.g. `op: "rows"`, patches, font
        // deliveries), build/layout, flush any layout/paint events (`visible-range`, `grid-size`,
        // `height`), and wait briefly for replies/fonts before capturing the PNG.
        let mut settle_rounds = 0usize;
        let mut dl = loop {
            let seq_before_pump = *wake_pair.0.lock().unwrap();
            let last_seq_before = ui_session.session().last_seq;
            let _ = ui_session.pump(Instant::now());
            if ui_session.session().last_seq != last_seq_before {
                awaiting_reply = false;
                invalidate_table_views(&mut ui_session);
            }
            drain_queues(&mut ui_session, &mut offscreen);
            if offscreen.renderer.upload_images() {
                ui_session.ui_mut().invalidate_all();
            }
            let built = ui_session.build_frame(w, h);
            let dl = pool.copy_from(built);
            let seq_before_flush = *wake_pair.0.lock().unwrap();
            let emitted = flush_ui_events(&mut ui_session, Instant::now());
            if emitted {
                awaiting_reply = true;
                last_flush_seq = seq_before_flush;
            }
            drain_queues(&mut ui_session, &mut offscreen);

            let loading_fonts = ui_session.fonts_loading() > 0;
            let keep_waiting = loading_fonts
                || ((emitted || awaiting_reply) && settle_rounds < 8);
            if !keep_waiting || Instant::now() > deadline {
                break dl;
            }
            if !emitted && awaiting_reply {
                // Only wait once for a reply to an event sent before the settle loop.
                awaiting_reply = false;
            }
            if emitted || !loading_fonts {
                settle_rounds += 1;
            }
            let wait_from = if emitted {
                seq_before_flush
            } else if !loading_fonts {
                last_flush_seq
            } else {
                seq_before_pump
            };
            let wait_for = Duration::from_millis(50);
            let (lock, cvar) = &*wake_pair;
            let guard = lock.lock().unwrap();
            if *guard == wait_from {
                let _ = cvar.wait_timeout(guard, wait_for).unwrap();
            }
        };

        offscreen.wait_images(&dl, Duration::from_secs(2));
        if offscreen.renderer.upload_images() {
            ui_session.ui_mut().invalidate_all();
            let built = ui_session.build_frame(w, h);
            dl = pool.copy_from(built);
            let _ = flush_ui_events(&mut ui_session, Instant::now());
            drain_queues(&mut ui_session, &mut offscreen);
        }
        let bg = theme::color(T::Bg);
        let img = offscreen
            .render(&dl, bg, w, h, 2.0, at_secs as f32)
            .map_err(|e| -> Error { Box::new(e) })?;
        let out_path = frame_path(Path::new(&opts.shot), i, frames);
        img.save_png(&out_path)
            .map_err(|e| -> Error { Box::new(e) })?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use caution_gfx::hex;
    use caution_gpu::gputest;
    use std::cell::Cell;
    use std::rc::Rc;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("caution-shot-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn shot_lost_device() {
        let mut dev = gputest::Device::new();
        let (target, tw, th) = shot_target(&mut dev, 40, 30).unwrap();
        assert_eq!((tw, th), (80, 60));
        assert_eq!(target.size(), (80, 60));
        dev.lose_at_call = dev.calls + 1;
        let dir = temp_dir("lost");
        let path = dir.join("shot.png");
        assert!(capture_png(&mut dev, &target, tw, th, &path).is_err());
        assert!(!path.exists(), "capture from a lost device wrote {path:?}");
        dev.delete_texture(target);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shot_too_large() {
        let mut dev = gputest::Device::new();
        let max = dev.max_texture;
        assert!(shot_target(&mut dev, max, 10).is_err());
        assert_eq!(dev.calls, 0, "refused shot must make 0 device calls");
    }

    #[test]
    fn shot_renderer_stops() {
        let mut dev = gputest::Device::new();
        let seen = Rc::new(Cell::new(0));
        let seen_c = seen.clone();
        dev.fail_texture = Some(Box::new(move |w, h| {
            if w == 80 && h == 60 {
                let n = seen_c.get() + 1;
                seen_c.set(n);
                return n == 2;
            }
            false
        }));
        let mut r = Renderer::new(dev).map_err(|(e, _)| e).unwrap();
        let dir = temp_dir("stops");
        let path = dir.join("shot.png");
        let dl = Arc::new(DisplayList::default());
        assert!(render_png(&mut r, &dl, hex("#000000"), 40, 30, &path).is_err());
        assert!(!path.exists(), "failed shot wrote {path:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shot_frees_target() {
        let dev = gputest::Device::new();
        let mut r = Renderer::new(dev).map_err(|(e, _)| e).unwrap();
        let dir = temp_dir("frees");
        let dl = Arc::new(DisplayList::default());
        render_png(&mut r, &dl, hex("#000000"), 40, 30, &dir.join("a.png")).unwrap();
        let live = r.device().textures();
        for _ in 0..3 {
            render_png(&mut r, &dl, hex("#000000"), 40, 30, &dir.join("b.png")).unwrap();
        }
        assert_eq!(r.device().textures(), live);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shot_draw_fails() {
        let mut dev = gputest::Device::new();
        let before = dev.textures();
        let dir = temp_dir("drawfails");
        let path = dir.join("shot.png");
        let err = with_shot(&mut dev, 40, 30, &path, |_, _| Err("draw failed".into()));
        assert!(err.is_err());
        assert!(!path.exists());
        assert_eq!(dev.textures(), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_inputs_and_chords() {
        let parsed = parse_shot_inputs(
            "10,20@100; move:5,6@150; rclick:7,8@200; drag:1,2,3,4@250; rdrag:2,3,4,5@300; wheel:1,2,0,-12@350; menu:42@400; aux:4@450; type:hi@500; key:cmd+shift+enter@550",
        )
        .unwrap();
        assert_eq!(parsed.len(), 10);
        assert_eq!(
            parsed[0],
            ShotInput {
                at_ms: 100.0,
                action: ShotAction::Click { x: 10.0, y: 20.0 }
            }
        );
        assert_eq!(
            parsed[6],
            ShotInput {
                at_ms: 400.0,
                action: ShotAction::Menu { id: 42 }
            }
        );
        assert_eq!(
            parsed[8],
            ShotInput {
                at_ms: 500.0,
                action: ShotAction::Type { text: "hi".into() }
            }
        );
        assert!(parse_shot_inputs("aux:3@10").is_err());
        assert!(parse_shot_inputs("10,20").is_err());

        let chord = parse_key_chord("cmd+shift+return");
        assert!(chord.meta && chord.shift && !chord.ctrl && !chord.alt);
        assert_eq!(chord.name, "Enter");

        assert_eq!(frame_path(Path::new("out.png"), 0, 1), PathBuf::from("out.png"));
        assert_eq!(
            frame_path(Path::new("dir/out.png"), 3, 5),
            PathBuf::from("dir/out-03.png")
        );
    }

    #[test]
    fn run_conn_headless_shot_produces_opaque_2x_png_and_replays_clicks() {
        use serde_json::{json, Value};
        use std::collections::HashSet;
        use std::io;
        use std::sync::mpsc;

        let dir = temp_dir("run-conn-e2e");
        let shot_path = dir.join("golden.png");

        let (s2c_tx, s2c_rx) = mpsc::channel::<Vec<u8>>();
        let (c2s_tx, c2s_rx) = mpsc::channel::<Vec<u8>>();

        let mount = json!({
            "t": "mount",
            "seq": 1,
            "title": "Headless Shot",
            "menu": [{
                "title": "File",
                "items": [{"id": 9, "title": "Export", "key": "cmd+e"}]
            }],
            "root": {
                "id": 1,
                "type": "panel",
                "p": {
                    "frame": [0, 0, 320, 200],
                    "bg": "#1e222a"
                },
                "kids": [
                    {
                        "id": 2,
                        "type": "label",
                        "p": {
                            "frame": [16, 16, 200, 28],
                            "text": "Hello Caution",
                            "color": "#f4f6fa"
                        }
                    },
                    {
                        "id": 3,
                        "type": "button",
                        "p": {
                            "frame": [16, 60, 140, 36],
                            "label": "Run Action",
                            "on": ["click"]
                        }
                    }
                ]
            }
        });
        s2c_tx.send(serde_json::to_vec(&mount).unwrap()).unwrap();

        let click_y = caution_ui::menubar_h() + 75.0;
        let opts = Options {
            title: "Headless Shot".into(),
            w: 320,
            h: 200,
            in_window_menu: true,
            shot: shot_path.to_string_lossy().into_owned(),
            settle_ms: 40.0,
            clicks: format!("60,{click_y}@10"),
            frames: 1,
            ..Options::default()
        };

        let tx_close = s2c_tx.clone();
        crate::run_conn(
            move || {
                s2c_rx
                    .recv()
                    .map_err(|_| io::Error::from(io::ErrorKind::UnexpectedEof))
            },
            move |data| {
                c2s_tx
                    .send(data.to_vec())
                    .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))
            },
            move || {
                let _ = tx_close;
            },
            opts,
        )
        .expect("run_conn headless shot failed");

        assert!(shot_path.exists(), "PNG was not written to {shot_path:?}");
        let bytes = std::fs::read(&shot_path).unwrap();
        let img = image::load_from_memory(&bytes).unwrap().to_rgba8();
        assert_eq!((img.width(), img.height()), (640, 400));
        assert!(
            img.pixels().all(|p| p.0[3] == 0xff),
            "all PNG pixels must have opaque alpha 0xff"
        );
        let distinct_rgb: HashSet<[u8; 3]> =
            img.pixels().map(|p| [p.0[0], p.0[1], p.0[2]]).collect();
        assert!(
            distinct_rgb.len() >= 3,
            "expected non-blank rendered scene, got only {} distinct RGB colors",
            distinct_rgb.len()
        );

        let mut received = Vec::new();
        while let Ok(msg) = c2s_rx.try_recv() {
            if let Ok(v) = serde_json::from_slice::<Value>(&msg) {
                received.push(v);
            }
        }
        assert!(
            received
                .iter()
                .any(|m| m["t"] == "ev" && m["id"] == 3 && m["ev"] == "click"),
            "expected replayed button click event on server channel, got {received:?}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_conn_headless_shot_flushes_build_frame_events_and_applies_rows() {
        use serde_json::{json, Value};
        use std::io;
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            mpsc,
        };
        use std::thread;

        let dir = temp_dir("run-conn-table-rows");
        let with_rows_path = dir.join("with-rows.png");
        let empty_rows_path = dir.join("empty-rows.png");

        let mount = json!({
            "t": "mount",
            "seq": 1,
            "title": "Virtual Table",
            "root": {
                "id": 1,
                "type": "panel",
                "p": { "frame": [0, 0, 320, 200], "bg": "#1e222a" },
                "kids": [{
                    "id": 2,
                    "type": "table",
                    "p": {
                        "frame": [0, 0, 320, 200],
                        "columns": [
                            {"key": "name", "title": "Name", "width": 160},
                            {"key": "status", "title": "Status", "width": 160}
                        ],
                        "rowCount": 10,
                        "on": ["visible-range"]
                    }
                }]
            }
        });

        let run_case = |out_path: &Path, reply_rows: bool| -> bool {
            let (s2c_tx, s2c_rx) = mpsc::channel::<Vec<u8>>();
            let (c2s_tx, c2s_rx) = mpsc::channel::<Vec<u8>>();
            s2c_tx.send(serde_json::to_vec(&mount).unwrap()).unwrap();

            let saw_visible_range = Arc::new(AtomicBool::new(false));
            let saw_c = saw_visible_range.clone();
            let s2c_server = s2c_tx.clone();
            let server_thread = thread::spawn(move || {
                while let Ok(raw) = c2s_rx.recv() {
                    let Ok(msg) = serde_json::from_slice::<Value>(&raw) else {
                        continue;
                    };
                    if msg["t"] == "ev" && msg["id"] == 2 && msg["ev"] == "visible-range" {
                        let start = msg["value"]["start"].as_i64().unwrap_or(0);
                        let end = msg["value"]["end"].as_i64().unwrap_or(0);
                        if end > start {
                            saw_c.store(true, Ordering::SeqCst);
                            if reply_rows {
                                let rows: Vec<Value> = (start..end.min(10))
                                    .map(|i| json!([format!("Service-{i:02}"), "ACTIVE"]))
                                    .collect();
                                let patch = json!({
                                    "t": "patch",
                                    "seq": 2,
                                    "ops": [{
                                        "op": "rows",
                                        "id": 2,
                                        "start": start,
                                        "rows": rows,
                                        "reset": true
                                    }]
                                });
                                let _ = s2c_server.send(serde_json::to_vec(&patch).unwrap());
                            }
                        }
                    }
                }
            });

            let opts = Options {
                title: "Virtual Table".into(),
                w: 320,
                h: 200,
                shot: out_path.to_string_lossy().into_owned(),
                settle_ms: 40.0,
                frames: 1,
                ..Options::default()
            };
            let tx_close = s2c_tx;
            crate::run_conn(
                move || {
                    s2c_rx
                        .recv()
                        .map_err(|_| io::Error::from(io::ErrorKind::UnexpectedEof))
                },
                move |data| {
                    c2s_tx
                        .send(data.to_vec())
                        .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))
                },
                move || {
                    let _ = tx_close;
                },
                opts,
            )
            .expect("run_conn headless table shot failed");
            let _ = server_thread.join();
            saw_visible_range.load(Ordering::SeqCst)
        };

        assert!(
            run_case(&with_rows_path, true),
            "server never received visible-range event emitted during build_frame"
        );
        assert!(
            run_case(&empty_rows_path, false),
            "control shot also should emit visible-range"
        );

        let img_with = image::open(&with_rows_path).unwrap().to_rgba8();
        let img_empty = image::open(&empty_rows_path).unwrap().to_rgba8();
        assert_eq!(img_with.dimensions(), (640, 400));
        let diff_pixels = img_with
            .pixels()
            .zip(img_empty.pixels())
            .filter(|(a, b)| a != b)
            .count();
        assert!(
            diff_pixels > 50,
            "expected op:rows reply to visibly render table rows before capture, only {diff_pixels} pixels differed"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_conn_headless_shot_fetches_font_via_options_fetch() {
        use serde_json::json;
        use std::io;
        use std::sync::mpsc;

        let dir = temp_dir("run-conn-font-fetch");
        let custom_font_path = dir.join("custom-font.png");
        let fallback_font_path = dir.join("fallback-font.png");

        let font_src = "/fonts/0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let font_bytes: Arc<[u8]> =
            Arc::from(&include_bytes!("../../caution-text/fonts/go/Go-Mono-Bold.ttf")[..]);

        let mount = json!({
            "t": "mount",
            "seq": 1,
            "title": "Font Fetch Shot",
            "resources": {
                "fonts": [{"family": "FetchedMono", "srcs": [font_src]}]
            },
            "fonts": { "ui": "FetchedMono" },
            "root": {
                "id": 1,
                "type": "panel",
                "p": { "frame": [0, 0, 320, 120], "bg": "#1e222a" },
                "kids": [{
                    "id": 2,
                    "type": "label",
                    "p": {
                        "frame": [16, 24, 288, 40],
                        "text": "Hamburgefonstiv 0123",
                        "size": 20,
                        "color": "#f4f6fa"
                    }
                }]
            }
        });

        let fetched_urls: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let fetched_c = fetched_urls.clone();
        let bytes_c = font_bytes.clone();
        let fetch: FetchFn = Arc::new(move |src: &str| {
            fetched_c.lock().unwrap().push(src.to_string());
            // Brief sleep to verify shot waits for async font barrier before mounting/capturing.
            std::thread::sleep(Duration::from_millis(15));
            if src == font_src {
                Ok(bytes_c.to_vec())
            } else {
                Err(format!("404 {src}"))
            }
        });

        let run_case = |out_path: &Path, fetcher: Option<FetchFn>| {
            let (s2c_tx, s2c_rx) = mpsc::channel::<Vec<u8>>();
            let (c2s_tx, _c2s_rx) = mpsc::channel::<Vec<u8>>();
            s2c_tx.send(serde_json::to_vec(&mount).unwrap()).unwrap();
            let opts = Options {
                title: "Font Fetch Shot".into(),
                w: 320,
                h: 120,
                fetch: fetcher,
                shot: out_path.to_string_lossy().into_owned(),
                settle_ms: 40.0,
                frames: 1,
                ..Options::default()
            };
            let tx_close = s2c_tx;
            crate::run_conn(
                move || {
                    s2c_rx
                        .recv()
                        .map_err(|_| io::Error::from(io::ErrorKind::UnexpectedEof))
                },
                move |data| {
                    c2s_tx
                        .send(data.to_vec())
                        .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))
                },
                move || {
                    let _ = tx_close;
                },
                opts,
            )
            .expect("run_conn headless font shot failed");
        };

        run_case(&custom_font_path, Some(fetch));
        run_case(&fallback_font_path, None);

        assert_eq!(
            fetched_urls.lock().unwrap().as_slice(),
            &[font_src.to_string()],
            "expected Options.fetch to be called for /fonts/<sha256>"
        );

        let img_custom = image::open(&custom_font_path).unwrap().to_rgba8();
        let img_fallback = image::open(&fallback_font_path).unwrap().to_rgba8();
        assert_eq!(img_custom.dimensions(), (640, 240));
        let diff_pixels = img_custom
            .pixels()
            .zip(img_fallback.pixels())
            .filter(|(a, b)| a != b)
            .count();
        assert!(
            diff_pixels > 50,
            "expected fetched custom font to visibly alter rendered glyphs, only {diff_pixels} pixels differed"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
