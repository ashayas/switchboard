//! Port of terminal/ui/termglyph.go: box-drawing and block-element glyphs
//! painted as crisp rects so adjacent cells tile without seams.

use caution_gfx::{Color, DisplayList, Rect};

/// Reports whether `r` is drawn geometrically rather than from a font.
pub(crate) fn cell_glyph(r: char) -> bool {
    let c = r as u32;
    (0x2580..=0x259f).contains(&c) || box_arms(r).is_some()
}

pub(crate) fn paint_cell_glyph(dl: &mut DisplayList, r: char, cell: Rect, fg: Color) {
    let c = r as u32;
    if (0x2580..=0x259f).contains(&c) {
        paint_block(dl, c, cell, fg);
        return;
    }
    if let Some(a) = box_arms(r) {
        paint_box(dl, a, cell, fg);
    }
}

#[inline]
fn snap(v: f32) -> f32 {
    // Go's math.Round rounds half away from zero, as does f32::round.
    v.round()
}

fn paint_block(dl: &mut DisplayList, r: u32, c: Rect, fg: Color) {
    let mut fill = |x0: f32, y0: f32, x1: f32, y1: f32| {
        let (x0, x1) = (snap(c.x + c.w * x0), snap(c.x + c.w * x1));
        let (y0, y1) = (snap(c.y + c.h * y0), snap(c.y + c.h * y1));
        if x1 > x0 && y1 > y0 {
            dl.fill_crisp(Rect::new(x0, y0, x1 - x0, y1 - y0), fg);
        }
    };
    const UL: u8 = 1;
    const UR: u8 = 2;
    const LL: u8 = 4;
    const LR: u8 = 8;
    match r {
        0x2580 => fill(0.0, 0.0, 1.0, 0.5),
        0x2581..=0x2588 => fill(0.0, 1.0 - (r - 0x2580) as f32 / 8.0, 1.0, 1.0),
        0x2589..=0x258f => fill(0.0, 0.0, (0x2590 - r) as f32 / 8.0, 1.0),
        0x2590 => fill(0.5, 0.0, 1.0, 1.0),
        0x2591..=0x2593 => {
            let a = match r {
                0x2591 => 0.25,
                0x2592 => 0.5,
                _ => 0.75,
            };
            let mut ink = fg;
            ink.a *= a;
            dl.fill_crisp(c, ink);
        }
        0x2594 => fill(0.0, 0.0, 1.0, 0.125),
        0x2595 => fill(0.875, 0.0, 1.0, 1.0),
        _ => {
            const Q: [u8; 10] = [
                LL,
                LR,
                UL,
                UL | LL | LR,
                UL | LR,
                UL | UR | LL,
                UL | UR | LR,
                UR,
                UR | LL,
                UR | LL | LR,
            ];
            let q = Q[(r - 0x2596) as usize];
            if q & UL != 0 {
                fill(0.0, 0.0, 0.5, 0.5);
            }
            if q & UR != 0 {
                fill(0.5, 0.0, 1.0, 0.5);
            }
            if q & LL != 0 {
                fill(0.0, 0.5, 0.5, 1.0);
            }
            if q & LR != 0 {
                fill(0.5, 0.5, 1.0, 1.0);
            }
        }
    }
}

const NONE: u8 = 0;
const LIGHT: u8 = 1;
const HEAVY: u8 = 2;
const DOUBLE: u8 = 3;

/// Arm weights in order up, right, down, left.
type Arms = [u8; 4];

fn stop_if(perp_double: bool, v: f32) -> f32 {
    if perp_double {
        v
    } else {
        0.0
    }
}

fn paint_box(dl: &mut DisplayList, a: Arms, c: Rect, fg: Color) {
    let t = snap(c.w / 8.0).max(1.0);
    let g = t;
    let cx = snap(c.x + c.w / 2.0 - t / 2.0);
    let cy = snap(c.y + c.h / 2.0 - t / 2.0);
    let thick = |w: u8| if w == HEAVY { 2.0 * t } else { t };
    let any_double = |i: usize, j: usize| a[i] == DOUBLE || a[j] == DOUBLE;
    let vert_double = any_double(0, 2);
    let horiz_double = any_double(1, 3);
    let hline = |dl: &mut DisplayList, x0: f32, x1: f32, y: f32, h: f32| {
        if x1 > x0 {
            dl.fill_crisp(Rect::new(x0, y, x1 - x0, h), fg);
        }
    };
    let vline = |dl: &mut DisplayList, y0: f32, y1: f32, x: f32, w: f32| {
        if y1 > y0 {
            dl.fill_crisp(Rect::new(x, y0, w, y1 - y0), fg);
        }
    };
    let reach = |perp_double: bool, p1: u8, p2: u8| -> f32 {
        if perp_double {
            g + t
        } else if p1 == HEAVY || p2 == HEAVY {
            t
        } else {
            t / 2.0
        }
    };
    let dstop = |near: bool, far: bool| -> f32 {
        if near {
            g
        } else if far {
            -g
        } else {
            0.0
        }
    };
    let (up, right, down, left) = (a[0] != NONE, a[1] != NONE, a[2] != NONE, a[3] != NONE);
    let x = cx + t / 2.0;
    let y = cy + t / 2.0;

    match a[1] {
        LIGHT | HEAVY => {
            let w = thick(a[1]);
            hline(dl, x - reach(vert_double, a[0], a[2]), c.x + c.w, snap(y - w / 2.0), w);
        }
        DOUBLE => {
            hline(dl, snap(x + stop_if(vert_double, dstop(up, down))), c.x + c.w, snap(y - g - t / 2.0), t);
            hline(dl, snap(x + stop_if(vert_double, dstop(down, up))), c.x + c.w, snap(y + g - t / 2.0), t);
        }
        _ => {}
    }
    match a[3] {
        LIGHT | HEAVY => {
            let w = thick(a[3]);
            hline(dl, c.x, x + reach(vert_double, a[0], a[2]), snap(y - w / 2.0), w);
        }
        DOUBLE => {
            hline(dl, c.x, snap(x - stop_if(vert_double, dstop(up, down))), snap(y - g - t / 2.0), t);
            hline(dl, c.x, snap(x - stop_if(vert_double, dstop(down, up))), snap(y + g - t / 2.0), t);
        }
        _ => {}
    }
    match a[2] {
        LIGHT | HEAVY => {
            let w = thick(a[2]);
            vline(dl, y - reach(horiz_double, a[1], a[3]), c.y + c.h, snap(x - w / 2.0), w);
        }
        DOUBLE => {
            vline(dl, snap(y + stop_if(horiz_double, dstop(left, right))), c.y + c.h, snap(x - g - t / 2.0), t);
            vline(dl, snap(y + stop_if(horiz_double, dstop(right, left))), c.y + c.h, snap(x + g - t / 2.0), t);
        }
        _ => {}
    }
    match a[0] {
        LIGHT | HEAVY => {
            let w = thick(a[0]);
            vline(dl, c.y, y + reach(horiz_double, a[1], a[3]), snap(x - w / 2.0), w);
        }
        DOUBLE => {
            vline(dl, c.y, snap(y - stop_if(horiz_double, dstop(left, right))), snap(x - g - t / 2.0), t);
            vline(dl, c.y, snap(y - stop_if(horiz_double, dstop(right, left))), snap(x + g - t / 2.0), t);
        }
        _ => {}
    }
}

/// The box-drawing table from termglyph.go, as a match (no map lookup).
fn box_arms(r: char) -> Option<Arms> {
    const L: u8 = LIGHT;
    const H: u8 = HEAVY;
    const D: u8 = DOUBLE;
    Some(match r {
        '─' => [0, L, 0, L],
        '━' => [0, H, 0, H],
        '│' => [L, 0, L, 0],
        '┃' => [H, 0, H, 0],
        '┌' => [0, L, L, 0],
        '┏' => [0, H, H, 0],
        '┐' => [0, 0, L, L],
        '┓' => [0, 0, H, H],
        '└' => [L, L, 0, 0],
        '┗' => [H, H, 0, 0],
        '┘' => [L, 0, 0, L],
        '┛' => [H, 0, 0, H],
        '├' => [L, L, L, 0],
        '┣' => [H, H, H, 0],
        '┤' => [L, 0, L, L],
        '┫' => [H, 0, H, H],
        '┬' => [0, L, L, L],
        '┳' => [0, H, H, H],
        '┴' => [L, L, 0, L],
        '┻' => [H, H, 0, H],
        '┼' => [L, L, L, L],
        '╋' => [H, H, H, H],
        '═' => [0, D, 0, D],
        '║' => [D, 0, D, 0],
        '╒' => [0, D, L, 0],
        '╓' => [0, L, D, 0],
        '╔' => [0, D, D, 0],
        '╕' => [0, 0, L, D],
        '╖' => [0, 0, D, L],
        '╗' => [0, 0, D, D],
        '╘' => [L, D, 0, 0],
        '╙' => [D, L, 0, 0],
        '╚' => [D, D, 0, 0],
        '╛' => [L, 0, 0, D],
        '╜' => [D, 0, 0, L],
        '╝' => [D, 0, 0, D],
        '╞' => [L, D, L, 0],
        '╟' => [D, L, D, 0],
        '╠' => [D, D, D, 0],
        '╡' => [L, 0, L, D],
        '╢' => [D, 0, D, L],
        '╣' => [D, 0, D, D],
        '╤' => [0, D, L, D],
        '╥' => [0, L, D, L],
        '╦' => [0, D, D, D],
        '╧' => [L, D, 0, D],
        '╨' => [D, L, 0, L],
        '╩' => [D, D, 0, D],
        '╪' => [L, D, L, D],
        '╫' => [D, L, D, L],
        '╬' => [D, D, D, D],
        '╴' => [0, 0, 0, L],
        '╵' => [L, 0, 0, 0],
        '╶' => [0, L, 0, 0],
        '╷' => [0, 0, L, 0],
        '╸' => [0, 0, 0, H],
        '╹' => [H, 0, 0, 0],
        '╺' => [0, H, 0, 0],
        '╻' => [0, 0, H, 0],
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glyph_classes() {
        assert!(cell_glyph('█'));
        assert!(cell_glyph('╬'));
        assert!(cell_glyph('▟'));
        assert!(!cell_glyph('a'));
        assert!(!cell_glyph('╭')); // rounded corners come from the font
    }
}
