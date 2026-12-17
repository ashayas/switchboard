//! Pixel-aligned toolkit icons, ported from terminal/ui/icons.go.
use caution_gfx::{corner_radius, r, Color, Corners, DisplayList, Rect};

pub fn paint_icon(dl: &mut DisplayList, name: &str, bounds: Rect, color: Color) {
    if name == "trash" {
        paint_trash(dl, bounds, color);
    }
}

pub fn paint_trash(dl: &mut DisplayList, b: Rect, c: Color) {
    let x = (b.x + (b.w - 12.) / 2.).floor();
    let y = (b.y + (b.h - 14.) / 2.).floor();
    let none = Corners::default();
    dl.fill(r(x + 4., y, 4., 1.), c, none);
    dl.fill(r(x + 4., y, 1., 2.), c, none);
    dl.fill(r(x + 7., y, 1., 2.), c, none);
    dl.fill(r(x, y + 2., 12., 2.), c, corner_radius(1.));
    dl.fill(r(x + 1., y + 5., 1.5, 9.), c, none);
    dl.fill(r(x + 9.5, y + 5., 1.5, 9.), c, none);
    dl.fill(
        r(x + 1., y + 12.5, 10., 1.5),
        c,
        Corners {
            bl: 1.,
            br: 1.,
            ..none
        },
    );
    dl.fill(r(x + 4., y + 6., 1., 5.), c, none);
    dl.fill(r(x + 7., y + 6., 1., 5.), c, none);
}

#[cfg(test)]
mod tests {
    use super::*;
    use caution_gfx::{CmdKind, WHITE};
    #[test]
    fn trash_geometry_and_unknown_icon() {
        let mut dl = DisplayList::new();
        paint_icon(&mut dl, "unknown", r(0., 0., 20., 20.), WHITE);
        assert!(dl.cmds.is_empty());
        paint_icon(&mut dl, "trash", r(0.5, 0.5, 20., 20.), WHITE);
        let expected = [
            r(8., 3., 4., 1.),
            r(8., 3., 1., 2.),
            r(11., 3., 1., 2.),
            r(4., 5., 12., 2.),
            r(5., 8., 1.5, 9.),
            r(13.5, 8., 1.5, 9.),
            r(5., 15.5, 10., 1.5),
            r(8., 9., 1., 5.),
            r(11., 9., 1., 5.),
        ];
        assert_eq!(dl.cmds.len(), expected.len());
        for (cmd, bounds) in dl.cmds.iter().zip(expected) {
            assert_eq!(cmd.rect, bounds);
            assert_eq!(cmd.kind, CmdKind::Rect);
            assert_eq!(cmd.color, WHITE);
        }
        assert_eq!(dl.cmds[3].radii, corner_radius(1.));
        assert_eq!(
            dl.cmds[6].radii,
            Corners {
                bl: 1.,
                br: 1.,
                ..Corners::default()
            }
        );
    }
}
