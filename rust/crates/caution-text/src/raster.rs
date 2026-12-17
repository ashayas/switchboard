//! Signed-area coverage rasteriser: a bit-exact port of golang.org/x/image/vector
//! as Go caution drives it (Alpha mask, opaque uniform source, draw.Src, the
//! portable non-SIMD accumulators Go uses on arm64).
//!
//! No hinting, no gamma: coverage goes straight into the atlas, exactly as Go.

use crate::shaper::fmadd;

const FLOATING_POINT_MATH_THRESHOLD: usize = 512;

const PHI: i32 = 9;
const FX_ONE: i32 = 1 << PHI;
const FX_ONE_AND_A_HALF: i32 = (1 << PHI) + (1 << (PHI - 1));
const FX_ONE_MINUS_IOTA: i32 = (1 << PHI) - 1;

#[inline]
fn fixed_floor(x: i32) -> i32 {
    x >> PHI
}
#[inline]
fn fixed_ceil(x: i32) -> i32 {
    (x + FX_ONE_MINUS_IOTA) >> PHI
}

#[inline]
fn clamp(i: i32, width: i32) -> usize {
    if i < 0 {
        0
    } else if i < width {
        i as usize
    } else {
        width as usize
    }
}

#[inline]
fn lerp(t: f32, px: f32, py: f32, qx: f32, qy: f32) -> (f32, f32) {
    (fmadd(t, qx - px, px), fmadd(t, qy - py, py))
}

#[inline]
fn dev_squared(ax: f32, ay: f32, bx: f32, by: f32, cx: f32, cy: f32) -> f32 {
    let devx = ax - 2.0 * bx + cx;
    let devy = ay - 2.0 * by + cy;
    fmadd(devx, devx, devy * devy)
}

/// Reusable rasteriser. `reset` reuses the accumulation buffers.
#[derive(Default)]
pub struct Rasterizer {
    buf_f32: Vec<f32>,
    buf_u32: Vec<u32>,
    floating: bool,
    w: usize,
    h: usize,
    first_x: f32,
    first_y: f32,
    pen_x: f32,
    pen_y: f32,
}

impl Rasterizer {
    pub fn new(w: usize, h: usize) -> Rasterizer {
        let mut z = Rasterizer::default();
        z.reset(w, h);
        z
    }

    pub fn reset(&mut self, w: usize, h: usize) {
        self.w = w;
        self.h = h;
        self.first_x = 0.0;
        self.first_y = 0.0;
        self.pen_x = 0.0;
        self.pen_y = 0.0;
        self.floating = w > FLOATING_POINT_MATH_THRESHOLD || h > FLOATING_POINT_MATH_THRESHOLD;
        let n = w * h;
        if self.floating {
            self.buf_f32.clear();
            self.buf_f32.resize(n, 0.0);
        } else {
            self.buf_u32.clear();
            self.buf_u32.resize(n, 0);
        }
    }

    pub fn close_path(&mut self) {
        self.line_to(self.first_x, self.first_y);
    }

    pub fn move_to(&mut self, ax: f32, ay: f32) {
        self.first_x = ax;
        self.first_y = ay;
        self.pen_x = ax;
        self.pen_y = ay;
    }

    pub fn line_to(&mut self, bx: f32, by: f32) {
        if self.floating {
            self.floating_line_to(bx, by)
        } else {
            self.fixed_line_to(bx, by)
        }
    }

    pub fn quad_to(&mut self, bx: f32, by: f32, cx: f32, cy: f32) {
        let (ax, ay) = (self.pen_x, self.pen_y);
        let devsq = dev_squared(ax, ay, bx, by, cx, cy);
        if devsq >= 0.333 {
            const TOL: f64 = 3.0;
            let n = 1 + (TOL * devsq as f64).sqrt().sqrt() as i32;
            let mut t = 0f32;
            let n_inv = 1.0 / n as f32;
            for _ in 0..n - 1 {
                t += n_inv;
                let (abx, aby) = lerp(t, ax, ay, bx, by);
                let (bcx, bcy) = lerp(t, bx, by, cx, cy);
                let (x, y) = lerp(t, abx, aby, bcx, bcy);
                self.line_to(x, y);
            }
        }
        self.line_to(cx, cy);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn cube_to(&mut self, bx: f32, by: f32, cx: f32, cy: f32, dx: f32, dy: f32) {
        let (ax, ay) = (self.pen_x, self.pen_y);
        let mut devsq = dev_squared(ax, ay, bx, by, dx, dy);
        let alt = dev_squared(ax, ay, cx, cy, dx, dy);
        if devsq < alt {
            devsq = alt;
        }
        if devsq >= 0.333 {
            const TOL: f64 = 3.0;
            let n = 1 + (TOL * devsq as f64).sqrt().sqrt() as i32;
            let mut t = 0f32;
            let n_inv = 1.0 / n as f32;
            for _ in 0..n - 1 {
                t += n_inv;
                let (abx, aby) = lerp(t, ax, ay, bx, by);
                let (bcx, bcy) = lerp(t, bx, by, cx, cy);
                let (cdx, cdy) = lerp(t, cx, cy, dx, dy);
                let (abcx, abcy) = lerp(t, abx, aby, bcx, bcy);
                let (bcdx, bcdy) = lerp(t, bcx, bcy, cdx, cdy);
                let (x, y) = lerp(t, abcx, abcy, bcdx, bcdy);
                self.line_to(x, y);
            }
        }
        self.line_to(dx, dy);
    }

    fn fixed_line_to(&mut self, bx: f32, by: f32) {
        let (mut ax, mut ay) = (self.pen_x, self.pen_y);
        let (mut bx, mut by) = (bx, by);
        self.pen_x = bx;
        self.pen_y = by;
        let mut dir: i32 = 1;
        if ay > by {
            dir = -1;
            std::mem::swap(&mut ax, &mut bx);
            std::mem::swap(&mut ay, &mut by);
        }
        if by - ay <= 0.000001 {
            return;
        }
        let dxdy = (bx - ax) / (by - ay);
        let ay_phi = (ay * FX_ONE as f32) as i32;
        let by_phi = (by * FX_ONE as f32) as i32;
        let mut x = (ax * FX_ONE as f32) as i32;
        let mut y = fixed_floor(ay_phi);
        let y_max = fixed_ceil(by_phi).min(self.h as i32);
        let width = self.w as i32;
        let total = self.buf_u32.len();
        while y < y_max {
            let dy = ((y + 1) << PHI).min(by_phi) - (y << PHI).max(ay_phi);
            let x_next = x.wrapping_add((dy as f32 * dxdy) as i32);
            if y < 0 {
                x = x_next;
                y += 1;
                continue;
            }
            let row = (y * width) as usize;
            let buf = &mut self.buf_u32[row.min(total)..];
            let len = buf.len();
            let mut add = |i: usize, v: i32| {
                if i < len {
                    buf[i] = buf[i].wrapping_add(v as u32);
                }
            };
            let d = dy * dir;
            let (x0, x1) = if x > x_next { (x_next, x) } else { (x, x_next) };
            let x0i = fixed_floor(x0);
            let x0_floor = x0i << PHI;
            let x1i = fixed_ceil(x1);
            let x1_ceil = x1i << PHI;
            if x1i <= x0i + 1 {
                let xmf = ((x.wrapping_add(x_next)) >> 1) - x0_floor;
                add(clamp(x0i, width), d.wrapping_mul(FX_ONE - xmf));
                add(clamp(x0i + 1, width), d.wrapping_mul(xmf));
            } else {
                let one_over_s = x1 - x0;
                let two_over_s = 2 * one_over_s;
                let x0f = x0 - x0_floor;
                let one_minus_x0f = FX_ONE - x0f;
                let one_minus_x0f_sq = one_minus_x0f.wrapping_mul(one_minus_x0f);
                let x1f = x1 - x1_ceil + FX_ONE;
                let x1f_sq = x1f.wrapping_mul(x1f);
                add(clamp(x0i, width), one_minus_x0f_sq.wrapping_mul(d) / two_over_s);
                if x1i == x0i + 2 {
                    let dd = (two_over_s << PHI) - one_minus_x0f_sq - x1f_sq;
                    add(clamp(x0i + 1, width), dd.wrapping_mul(d) / two_over_s);
                } else {
                    let dd = ((FX_ONE_AND_A_HALF - x0f) << (PHI + 1)) - one_minus_x0f_sq;
                    add(clamp(x0i + 1, width), dd.wrapping_mul(d) / two_over_s);
                    let d_times_s = ((d << (2 * PHI)) / one_over_s) as u32;
                    let mut xi = x0i + 2;
                    while xi < x1i - 1 {
                        add(clamp(xi, width), d_times_s as i32);
                        xi += 1;
                    }
                    const C: i32 = (1 << (PHI + 2)) - (FX_ONE_AND_A_HALF << 1);
                    let mut dd = (x1f << 1) + C;
                    dd <<= PHI;
                    dd -= x1f_sq;
                    add(clamp(x1i - 1, width), dd.wrapping_mul(d) / two_over_s);
                }
                add(clamp(x1i, width), x1f_sq.wrapping_mul(d) / two_over_s);
            }
            x = x_next;
            y += 1;
        }
    }

    fn floating_line_to(&mut self, bx: f32, by: f32) {
        let (mut ax, mut ay) = (self.pen_x, self.pen_y);
        let (mut bx, mut by) = (bx, by);
        self.pen_x = bx;
        self.pen_y = by;
        let mut dir = 1f32;
        if ay > by {
            dir = -1.0;
            std::mem::swap(&mut ax, &mut bx);
            std::mem::swap(&mut ay, &mut by);
        }
        if by - ay <= 0.000001 {
            return;
        }
        let dxdy = (bx - ax) / (by - ay);
        let mut x = ax;
        let mut y = ay.floor() as i32;
        let y_max = (by.ceil() as i32).min(self.h as i32);
        let width = self.w as i32;
        let total = self.buf_f32.len();
        while y < y_max {
            let dy = ((y + 1) as f32).min(by) - (y as f32).max(ay);
            let x_next = x + dy * dxdy;
            if y < 0 {
                x = x_next;
                y += 1;
                continue;
            }
            let row = (y * width) as usize;
            let buf = &mut self.buf_f32[row.min(total)..];
            let len = buf.len();
            let mut add = |i: usize, v: f32| {
                if i < len {
                    buf[i] += v;
                }
            };
            let d = dy * dir;
            let (x0, x1) = if x > x_next { (x_next, x) } else { (x, x_next) };
            let x0i = x0.floor() as i32;
            let x0_floor = x0i as f32;
            let x1i = x1.ceil() as i32;
            let x1_ceil = x1i as f32;
            if x1i <= x0i + 1 {
                let xmf = 0.5 * (x + x_next) - x0_floor;
                add(clamp(x0i, width), d - d * xmf);
                add(clamp(x0i + 1, width), d * xmf);
            } else {
                let s = 1.0 / (x1 - x0);
                let x0f = x0 - x0_floor;
                let one_minus_x0f = 1.0 - x0f;
                let a0 = 0.5 * s * one_minus_x0f * one_minus_x0f;
                let x1f = x1 - x1_ceil + 1.0;
                let am = 0.5 * s * x1f * x1f;
                add(clamp(x0i, width), d * a0);
                if x1i == x0i + 2 {
                    add(clamp(x0i + 1, width), d * (1.0 - a0 - am));
                } else {
                    let a1 = s * (1.5 - x0f);
                    add(clamp(x0i + 1, width), d * (a1 - a0));
                    let d_times_s = d * s;
                    let mut xi = x0i + 2;
                    while xi < x1i - 1 {
                        add(clamp(xi, width), d_times_s);
                        xi += 1;
                    }
                    let a2 = a1 + s * (x1i - x0i - 3) as f32;
                    add(clamp(x1i - 1, width), d * (1.0 - a2 - am));
                }
                add(clamp(x1i, width), d * am);
            }
            x = x_next;
            y += 1;
        }
    }

    /// Accumulates coverage into `dst` (len ≥ w*h, row stride w), like
    /// `Draw(alphaMask, bounds, image.Opaque, ...)` with `DrawOp = draw.Src`.
    pub fn accumulate_src(&self, dst: &mut [u8]) {
        if self.floating {
            const ALMOST_256: f32 = 255.99998;
            let mut acc = 0f32;
            for (o, &v) in dst.iter_mut().zip(&self.buf_f32) {
                acc += v;
                let a = acc.abs().min(1.0);
                *o = (ALMOST_256 * a) as u8;
            }
        } else {
            let mut acc: i32 = 0;
            for (o, &v) in dst.iter_mut().zip(&self.buf_u32) {
                acc = acc.wrapping_add(v as i32);
                let mut a = acc.wrapping_abs();
                a >>= 2 * PHI - 8;
                if a > 0xff {
                    a = 0xff;
                }
                *o = a as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn square_full_coverage() {
        let mut z = Rasterizer::new(4, 4);
        z.move_to(1.0, 1.0);
        z.line_to(3.0, 1.0);
        z.line_to(3.0, 3.0);
        z.line_to(1.0, 3.0);
        z.close_path();
        let mut out = [0u8; 16];
        z.accumulate_src(&mut out);
        #[rustfmt::skip]
        let want = [0,0,0,0, 0,255,255,0, 0,255,255,0, 0,0,0,0];
        assert_eq!(out, want);
    }

    #[test]
    fn half_pixel_edge() {
        let mut z = Rasterizer::new(2, 1);
        z.move_to(0.5, 0.0);
        z.line_to(2.0, 0.0);
        z.line_to(2.0, 1.0);
        z.line_to(0.5, 1.0);
        z.close_path();
        let mut out = [0u8; 2];
        z.accumulate_src(&mut out);
        assert_eq!(out, [128, 255]);
    }

    #[test]
    fn floating_matches_fixed_roughly() {
        for (w, h) in [(10usize, 10usize), (600, 10)] {
            let mut z = Rasterizer::new(w, h);
            z.move_to(1.0, 1.0);
            z.quad_to(8.0, 0.0, 8.0, 8.0);
            z.line_to(1.0, 8.0);
            z.close_path();
            let mut out = vec![0u8; w * h];
            z.accumulate_src(&mut out);
            assert_eq!(out[5 * w + 4], 255, "{w}x{h}");
            assert_eq!(out[0], 0);
        }
    }
}
