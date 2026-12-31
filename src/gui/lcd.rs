//! Dot-matrix LCD numbers and dot-grid level bars.

use super::canvas::{Align, Canvas, Rgb};

/// 5x7 glyphs: columns, then rows from the top with the leftmost column in the highest bit.
fn glyph(c: char) -> Option<(usize, [u8; 7])> {
    Some(match c {
        '0' => (5, [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E]),
        '1' => (5, [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E]),
        '2' => (5, [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F]),
        '3' => (5, [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E]),
        '4' => (5, [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02]),
        '5' => (5, [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E]),
        '6' => (5, [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E]),
        '7' => (5, [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08]),
        '8' => (5, [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E]),
        '9' => (5, [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C]),
        'O' => (5, [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E]),
        'F' => (5, [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10]),
        '-' => (5, [0, 0, 0, 0x1F, 0, 0, 0]),
        '+' => (5, [0, 0x04, 0x04, 0x1F, 0x04, 0x04, 0]),
        '.' => (1, [0, 0, 0, 0, 0, 0, 1]),
        ':' => (1, [0, 0, 1, 0, 0, 1, 0]),
        _ => return None,
    })
}

/// Lit dots on a grid of faint unlit ones, vertically centred on `y`.
#[allow(clippy::too_many_arguments)]
pub fn text(c: &Canvas, x: f64, y: f64, dot: f64, align: Align, color: Rgb, alpha: f64, s: &str) {
    let s = s.to_uppercase();
    let columns: usize = s.chars().filter_map(glyph).map(|(w, _)| w + 1).sum();
    let width = columns.saturating_sub(1) as f64 * dot;
    let left = match align {
        Align::Left => x,
        Align::Center => x - width / 2.0,
        Align::Right => x - width,
    };
    let top = y - 3.5 * dot;
    let size = c.snap(dot * 0.7).max(1.0 / c.scale);
    for lit in [false, true] {
        let mut at = left;
        for (w, rows) in s.chars().filter_map(glyph) {
            for (r, bits) in rows.iter().enumerate() {
                for k in 0..w {
                    if (bits >> (w - 1 - k) & 1 == 1) == lit {
                        c.rect(c.snap(at + k as f64 * dot), c.snap(top + r as f64 * dot), size, size);
                    }
                }
            }
            at += (w + 1) as f64 * dot;
        }
        c.color_a(color, if lit { alpha } else { alpha * 0.1 });
        c.fill();
    }
}

/// A grid of cells between `lo` and `hi` (0 = bottom, 1 = top), the rest faint; `mark` lights one row.
#[allow(clippy::too_many_arguments)]
pub fn bar(c: &Canvas, x: f64, y: f64, w: f64, h: f64, lo: f64, hi: f64, mark: Option<f64>, color: impl Fn(f64) -> Rgb) {
    const PITCH: f64 = 4.0;
    let (rows, columns) = ((h / PITCH) as usize, (w / PITCH) as usize);
    let marked = mark.map(|m| ((m * rows as f64) as usize).min(rows - 1));
    for r in 0..rows {
        let t = (r as f64 + 0.5) / rows as f64;
        for k in 0..columns {
            c.rect(c.snap(x + k as f64 * PITCH + 1.0), c.snap(y + h - (r + 1) as f64 * PITCH + 1.0), 2.0, 2.0);
        }
        if marked == Some(r) {
            c.color(0xe8ebf0);
        } else {
            c.color_a(color(t), if t > lo && t <= hi { 1.0 } else { 0.11 });
        }
        c.fill();
    }
}
